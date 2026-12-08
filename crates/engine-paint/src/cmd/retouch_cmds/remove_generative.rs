//! The Remove tool with Generative AI: the hole goes to the session's image models (the image generator's
//! `remove-object-smart`, which repaints what the mask covers together with its shadow and blends the tone around
//! it) instead of patch completion.
//!
//! The models get the hole's surroundings, not just the patch-completion window: the remover looks at about three
//! times the object's size around it, so the picture sent reaches [`CONTEXT`] times the strokes' larger side past
//! them on every side, within the canvas and [`MAX_PICTURE_PIXELS`]. What comes back is the whole picture; the
//! fill takes the hole whole, and around it the model's change (a shadow it took away, the tone it evened out)
//! averaged over [`SPREAD`] pixels, added to the original pixels so a 16-bit document keeps its precision. Pixels
//! with no change near them stay untouched.

use photocraft_color::{ColorMode, SampleType};
use photocraft_engine_core::crop_layer_cmds::{decode_png, encode_png};
use photocraft_engine_core::image_models::ImageModels;

use super::super::patch::coverage;
use super::super::{Document, Rect, Region, Value, alpha_index};
use super::{Plan, hole_over, sample};

/// How far past the strokes the picture reaches, in multiples of their larger side.
const CONTEXT: f64 = 3.5;

/// The largest picture sent, in pixels (a 6000 × 6000 photo).
const MAX_PICTURE_PIXELS: u64 = 36_000_000;

/// The least margin around the strokes, so a small stroke still shows its surroundings.
const MIN_MARGIN: i32 = 64;

/// The radius, in pixels, over which the model's change is averaged before deciding how much of it a pixel takes.
///
/// Around the hole the remover corrects the tone by a level or two of 8 bits, and after rounding neighbouring
/// pixels differ from the original by 0, 1 or 2. Deciding pixel by pixel took some of them and left the rest,
/// which showed as a speckled patch around every removal; averaged, the correction comes in as one smooth area.
const SPREAD: usize = 4;

/// The average change, in 8-bit levels, from which a pixel takes the model's change whole; below it, in proportion.
const FULL_CHANGE: f32 = 1.0;

pub(super) enum Failure {
    Cancelled,
    /// Why the models could not do the removal: a sentence for the status line or the error.
    Unavailable(String),
}

/// The picture the models see: the strokes' area grown by [`CONTEXT`], shrunk while it is past
/// [`MAX_PICTURE_PIXELS`], on the canvas.
fn window(plan: &Plan, canvas: Rect) -> Rect {
    let strokes = plan.strokes.iter().map(super::stroke_bounds).reduce(|a, b| a.union(&b)).unwrap_or(plan.window).intersect(&canvas);
    let side = f64::from(strokes.width().max(strokes.height()));
    let mut margin = ((side * CONTEXT) as i32).max(MIN_MARGIN);
    loop {
        let win = strokes.inflate(margin).intersect(&canvas);
        if u64::from(win.width()) * u64::from(win.height()) <= MAX_PICTURE_PIXELS || margin <= MIN_MARGIN {
            return win;
        }
        margin /= 2;
    }
}

/// The mean of `values` (a `w` × `h` grid) over the square of `radius` around each cell, clipped at the edges and
/// leaving out the cells `skip` marks: the hole's repainted pixels differ from the original by far more than the
/// tone around them, and averaged in they would darken or lighten a ring around every removal.
fn box_average(values: &[f32], skip: &[bool], w: usize, h: usize, radius: usize) -> Vec<f32> {
    let integral = |cell: &dyn Fn(usize) -> f64| {
        let mut sums = vec![0.0f64; (w + 1) * (h + 1)];
        for y in 0..h {
            let mut row = 0.0f64;
            for x in 0..w {
                row += cell(y * w + x);
                sums[(y + 1) * (w + 1) + x + 1] = sums[y * (w + 1) + x + 1] + row;
            }
        }
        sums
    };
    let totals = integral(&|i| if skip[i] { 0.0 } else { f64::from(values[i]) });
    let counts = integral(&|i| if skip[i] { 0.0 } else { 1.0 });
    let area = |sums: &[f64], (x0, y0, x1, y1): (usize, usize, usize, usize)| {
        sums[y1 * (w + 1) + x1] - sums[y0 * (w + 1) + x1] - sums[y1 * (w + 1) + x0] + sums[y0 * (w + 1) + x0]
    };
    let mut out = Vec::with_capacity(w * h);
    for y in 0..h {
        let (y0, y1) = (y.saturating_sub(radius), (y + radius + 1).min(h));
        for x in 0..w {
            let square = (x.saturating_sub(radius), y0, (x + radius + 1).min(w), y1);
            let count = area(&counts, square);
            out.push(if count > 0.0 { (area(&totals, square) / count) as f32 } else { 0.0 });
        }
    }
    out
}

fn to_byte(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// The removal done by `models`: the filled window and the pixels it changes, or `None` when the layer's own
/// window is fully transparent (nothing to remove, as with patch completion).
pub(super) fn remove(
    doc: &mut Document,
    plan: &Plan,
    p: &Value,
    ctx: &crate::jobs::JobCtx,
    models: &dyn ImageModels,
    address: &str,
) -> std::result::Result<Option<(Region, Vec<bool>)>, Failure> {
    if doc.mode != ColorMode::Rgb || doc.depth == SampleType::F32 {
        return Err(Failure::Unavailable("Generative AI removes from 8- and 16-bit RGB images".into()));
    }
    let failed = |e: crate::EngineError| Failure::Unavailable(e.to_string());
    let win = window(plan, doc.bounds());
    let hole = hole_over(plan, win, doc.selection.as_ref()).map_err(failed)?;
    if !hole.iter().any(|m| *m) {
        return Err(Failure::Unavailable("the stroke doesn't cover anything that can change (check the selection)".into()));
    }
    let (img, fmt) = sample(doc, plan, p, win).map_err(failed)?;
    let alpha = alpha_index(&fmt);
    if img.ch < 3 {
        return Err(Failure::Unavailable("Generative AI removes from a layer's colour, not from a mask or a channel".into()));
    }
    if let Some(a) = alpha {
        let pixels = img.data.chunks_exact(img.ch);
        if pixels.clone().all(|px| px.get(a).is_none_or(|v| *v <= 0.0)) {
            return Ok(None);
        }
        if pixels.clone().any(|px| px.get(a).is_some_and(|v| *v < 1.0)) {
            return Err(Failure::Unavailable("Generative AI needs opaque pixels around the stroke".into()));
        }
    }
    let (w, h) = (win.width(), win.height());
    let rgb: Vec<u8> = img.data.chunks_exact(img.ch).flat_map(|px| [to_byte(px[0]), to_byte(px[1]), to_byte(px[2])]).collect();
    let picture = encode_png(w, h, 3, &rgb).map_err(Failure::Unavailable)?;
    let mask: Vec<u8> = hole.iter().flat_map(|m| if *m { [255; 3] } else { [0; 3] }).collect();
    let mask = encode_png(w, h, 3, &mask).map_err(Failure::Unavailable)?;
    if ctx.cancelled() {
        return Err(Failure::Cancelled);
    }
    ctx.progress(0.1, "Removing with the image generator");
    let answer = models.remove_object(address, &picture, &mask, &|| ctx.cancelled());
    if ctx.cancelled() {
        return Err(Failure::Cancelled);
    }
    let answer = decode_png(&answer.map_err(Failure::Unavailable)?, u64::from(w) * u64::from(h))
        .map_err(|e| Failure::Unavailable(format!("the image generator sent a picture PhotoCraft can't read: {e}")))?;
    if (answer.width, answer.height) != (w, h) {
        return Err(Failure::Unavailable(format!("the image generator sent a {} x {} picture for a {w} x {h} one", answer.width, answer.height)));
    }
    let selected = doc.selection.as_ref().map(|sel| coverage(sel, win));
    let difference: Vec<f32> = rgb
        .chunks_exact(3)
        .zip(answer.pixels.chunks_exact(4))
        .map(|(sent, got)| (0..3).map(|c| (f32::from(got[c]) - f32::from(sent[c])).abs()).fold(0.0, f32::max))
        .collect();
    let spread = box_average(&difference, &hole, w as usize, h as usize, SPREAD);
    let delta: Vec<Vec<f32>> = (0..3)
        .map(|c| {
            let signed: Vec<f32> = rgb.chunks_exact(3).zip(answer.pixels.chunks_exact(4)).map(|(sent, got)| f32::from(got[c]) - f32::from(sent[c])).collect();
            box_average(&signed, &hole, w as usize, h as usize, SPREAD)
        })
        .collect();
    let mut data = img.data.clone();
    let mut changed = hole.clone();
    for (i, (px, got)) in data.chunks_exact_mut(img.ch).zip(answer.pixels.chunks_exact(4)).enumerate() {
        let share = if hole[i] { 1.0 } else { (spread[i] / FULL_CHANGE).min(1.0) };
        let inside = selected.as_ref().is_none_or(|s| s[i] > 0.0);
        changed[i] = share > 0.0 && inside;
        if !changed[i] {
            continue;
        }
        for c in 0..3 {
            px[c] = if hole[i] { f32::from(got[c]) / 255.0 } else { (px[c] + share * delta[c][i] / 255.0).clamp(0.0, 1.0) };
        }
    }
    ctx.progress(0.95, "Removing with the image generator");
    Ok(Some((Region { rect: win, ch: img.ch, data }, changed)))
}
