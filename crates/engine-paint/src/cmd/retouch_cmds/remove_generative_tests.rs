//! The Remove tool's Mode (Auto / Generative AI on / off) against image models in the test (no network): what the
//! models are sent, how their picture lands in one history step, and what each mode does when they can't answer.

use std::sync::{Arc, Mutex};

use photocraft_engine_core::crop_layer_cmds::{MAX_PICTURE_PIXELS, decode_png, encode_png};
use photocraft_engine_core::image_models::ImageModels;

use super::*;

/// A flat grey layer with a dark square at 40..52 × 24..36.
fn square_session(depth: u64) -> Session {
    let mut s = crate::session();
    s.execute("file.new", json!({"width": 96, "height": 64, "depth": depth})).unwrap();
    s.edit("setup", |doc, active| {
        let b = doc.bounds();
        let surf = doc.layer_mut(active.unwrap()).unwrap().surface_mut().unwrap();
        let fmt = surf.format();
        let mut data = Vec::new();
        for y in b.y0..b.y1 {
            for x in b.x0..b.x1 {
                let v = if (40..52).contains(&x) && (24..36).contains(&y) { 0.05 } else { 0.5 + 0.001 * x as f32 };
                data.extend(photocraft_raster::from_rgba(&fmt, [v, v, v, 1.0]));
            }
        }
        surf.write_region(b, &data);
        Ok(())
    })
    .unwrap();
    s
}

const STROKE: [[i32; 2]; 2] = [[38, 30], [54, 30]];

/// Paints what the mask covers green, and the picture's top-left 12 × 12 pixels too (a shadow the model took away outside
/// the mask), or fails. Keeps what it was sent: (picture size, mask pixels).
struct Fake {
    fail: Option<&'static str>,
    sent: Mutex<Vec<((u32, u32), usize)>>,
}

impl Fake {
    fn new(fail: Option<&'static str>) -> Arc<Self> {
        Arc::new(Fake { fail, sent: Mutex::new(Vec::new()) })
    }
}

impl ImageModels for Fake {
    fn remove_object(&self, _address: &str, picture: &[u8], mask: &[u8], _cancelled: &dyn Fn() -> bool) -> std::result::Result<Vec<u8>, String> {
        let picture = decode_png(picture, MAX_PICTURE_PIXELS)?;
        let mask = decode_png(mask, MAX_PICTURE_PIXELS)?;
        let masked = mask.pixels.chunks_exact(4).filter(|p| p[0] > 128).count();
        self.sent.lock().unwrap().push(((picture.width, picture.height), masked));
        if let Some(fail) = self.fail {
            return Err(fail.into());
        }
        let mut rgb = Vec::new();
        for (i, (px, m)) in picture.pixels.chunks_exact(4).zip(mask.pixels.chunks_exact(4)).enumerate() {
            let shadow = (i as u32 % picture.width) < 12 && (i as u32 / picture.width) < 12;
            rgb.extend_from_slice(if m[0] > 128 || shadow { &[0, 200, 0] } else { &px[..3] });
        }
        encode_png(picture.width, picture.height, 3, &rgb)
    }
}

fn pixel(s: &Session, x: i32, y: i32) -> Vec<f32> {
    let st = s.active().unwrap();
    st.doc.layer(st.active_layer.unwrap()).unwrap().surface().unwrap().read_region(Rect::new(x, y, x + 1, y + 1))
}

fn green(px: &[f32]) -> bool {
    px[1] > 0.7 && px[0] < 0.1 && px[2] < 0.1
}

#[test]
fn generative_ai_on_fills_the_hole_with_the_models_picture_in_one_step() {
    for depth in [8, 16] {
        let mut s = square_session(depth);
        let fake = Fake::new(None);
        s.image_models = Some(fake.clone());
        let untouched = pixel(&s, 90, 60);
        let steps = s.active().unwrap().history.past_len();
        let reply = s.execute("paint.remove", json!({"points": STROKE, "size": 16, "mode": "generative"})).unwrap();
        assert_eq!(reply["method"], "generator", "{depth}: {reply}");
        assert_eq!(s.active().unwrap().history.past_len(), steps + 1, "{depth}: one step");
        assert_eq!(s.active().unwrap().history.undo_label(), Some("Remove Tool"));
        assert!(green(&pixel(&s, 46, 30)), "{depth}: the stroke's hole holds the model's fill");
        assert!(green(&pixel(&s, 5, 5)), "{depth}: an area the model changed outside the hole is taken too");
        assert_eq!(pixel(&s, 90, 60), untouched, "{depth}: a pixel the model left alone keeps its exact value");
        let sent = fake.sent.lock().unwrap().clone();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, (96, 64), "{depth}: the stroke and its surroundings go, here the whole small canvas");
        assert!(sent[0].1 > 200, "{depth}: the mask covers the stroke");
        s.execute("edit.undo", json!({})).unwrap();
        assert!(!green(&pixel(&s, 46, 30)), "{depth}: one undo takes it back");
    }
}

#[test]
fn auto_falls_back_to_the_built_in_fill_and_says_why() {
    let mut s = square_session(8);
    s.image_models = Some(Fake::new(Some("The image generator at http://127.0.0.1:9 does not answer")));
    let reply = s.execute("paint.remove", json!({"points": STROKE, "size": 16, "mode": "auto"})).unwrap();
    assert_eq!(reply["method"], "classic", "{reply}");
    assert!(reply["generatorError"].as_str().unwrap().contains("does not answer"));
    let filled = pixel(&s, 46, 30);
    assert!(filled[0] > 0.3 && !green(&filled), "the square is filled from the grey around it: {filled:?}");
}

#[test]
fn generative_ai_on_fails_when_the_models_cant_answer_and_leaves_the_document() {
    let mut s = square_session(8);
    s.image_models = Some(Fake::new(Some("The image generator at http://127.0.0.1:9 does not answer")));
    let steps = s.active().unwrap().history.past_len();
    let err = s.execute("paint.remove", json!({"points": STROKE, "size": 16, "mode": "generative"})).unwrap_err().to_string();
    assert!(err.contains("does not answer"), "{err}");
    assert_eq!(s.active().unwrap().history.past_len(), steps);
    let mut none = square_session(8);
    let err = none.execute("paint.remove", json!({"points": STROKE, "size": 16, "mode": "generative"})).unwrap_err().to_string();
    assert!(err.contains("no image generator"), "{err}");
}

#[test]
fn generative_ai_off_never_asks_the_models() {
    let mut s = square_session(8);
    let fake = Fake::new(None);
    s.image_models = Some(fake.clone());
    for mode in [json!("classic"), Value::Null] {
        let mut p = json!({"points": STROKE, "size": 16});
        if !mode.is_null() {
            p["mode"] = mode;
        }
        assert_eq!(s.execute("paint.remove", p).unwrap()["method"], "classic");
    }
    assert!(fake.sent.lock().unwrap().is_empty());
    assert!(s.execute("paint.remove", json!({"points": STROKE, "size": 16, "mode": "sometimes"})).is_err());
}

#[test]
fn waiting_strokes_go_to_the_models_as_one_mask_and_create_new_layer_holds_the_fill() {
    let mut s = square_session(8);
    let fake = Fake::new(None);
    s.image_models = Some(fake.clone());
    let target = s.active().unwrap().active_layer.unwrap();
    let before = pixel(&s, 46, 30);
    let reply = s
        .execute("paint.remove", json!({"strokes": [[[38, 30], [45, 30]], [[47, 30], [54, 30]]], "size": 16, "mode": "generative", "newLayer": true}))
        .unwrap();
    assert_eq!(reply["method"], "generator");
    assert_eq!(fake.sent.lock().unwrap().len(), 1, "both strokes in one request");
    let st = s.active().unwrap();
    let edits = st.doc.layer(st.active_layer.unwrap()).unwrap();
    assert_eq!(edits.name, "Remove tool edits");
    assert!(green(&pixel(&s, 46, 30)), "the fill is on the new layer");
    let kept = st.doc.layer(target).unwrap().surface().unwrap().read_region(Rect::new(46, 30, 47, 31));
    assert_eq!(kept, before, "the target stays as it was");
    assert_eq!(st.history.undo_label(), Some("Remove Tool"));
}

/// Evens out the tone around the hole as the remover does: a correction of 1.5 levels that rounds to +1 and +2 on
/// alternate pixels, within 20 pixels of the picture's centre.
struct ToneEvening;

impl ImageModels for ToneEvening {
    fn remove_object(&self, _address: &str, picture: &[u8], mask: &[u8], _cancelled: &dyn Fn() -> bool) -> std::result::Result<Vec<u8>, String> {
        let picture = decode_png(picture, MAX_PICTURE_PIXELS)?;
        let mask = decode_png(mask, MAX_PICTURE_PIXELS)?;
        let (w, h) = (picture.width as i32, picture.height as i32);
        let mut rgb = Vec::new();
        for (i, (px, m)) in picture.pixels.chunks_exact(4).zip(mask.pixels.chunks_exact(4)).enumerate() {
            let (x, y) = (i as i32 % w, i as i32 / w);
            let near = (x - w / 2).abs() <= 20 && (y - h / 2).abs() <= 20;
            let lift = if near { 1 + ((x + y) % 2) as u8 } else { 0 };
            if m[0] > 128 {
                rgb.extend_from_slice(&[128, 128, 128]);
            } else {
                rgb.extend(px[..3].iter().map(|v| v.saturating_add(lift)));
            }
        }
        encode_png(picture.width, picture.height, 3, &rgb)
    }
}

#[test]
fn the_tone_the_model_evens_out_around_the_hole_comes_in_smoothly_not_as_speckles() {
    let mut s = square_session(8);
    s.image_models = Some(Arc::new(ToneEvening));
    let far = pixel(&s, 2, 2);
    let before: Vec<f32> = (30..42).map(|x| pixel(&s, x, 16)[0]).collect();
    s.execute("paint.remove", json!({"points": STROKE, "size": 16, "mode": "generative"})).unwrap();
    let after: Vec<f32> = (30..42).map(|x| pixel(&s, x, 16)[0]).collect();
    let lifts: Vec<f32> = after.iter().zip(&before).map(|(a, b)| (a - b) * 255.0).collect();
    assert!(lifts.iter().all(|l| *l > 0.5), "every pixel in the evened area takes the correction: {lifts:?}");
    let steps = lifts.windows(2).map(|p| (p[1] - p[0]).abs()).fold(0.0, f32::max);
    assert!(steps < 1.01, "neighbours differ by at most the 8-bit document's own rounding: {lifts:?}");
    assert_eq!(pixel(&s, 2, 2), far, "a pixel with no change near it keeps its exact value");
}

/// A grey layer crossed by a thin dark line at row 31, like the edge of a window frame's lower rail: fine enough that the
/// averaged change around the hole carries none of it.
fn rail_session() -> Session {
    let mut s = crate::session();
    s.execute("file.new", json!({"width": 120, "height": 64})).unwrap();
    s.edit("setup", |doc, active| {
        let b = doc.bounds();
        let surf = doc.layer_mut(active.unwrap()).unwrap().surface_mut().unwrap();
        let fmt = surf.format();
        let mut data = Vec::new();
        for y in b.y0..b.y1 {
            for _ in b.x0..b.x1 {
                let v = if y == 31 { 0.1 } else { 0.7 };
                data.extend(photocraft_raster::from_rgba(&fmt, [v, v, v, 1.0]));
            }
        }
        surf.write_region(b, &data);
        Ok(())
    })
    .unwrap();
    s
}

/// Repaints the hole and 8 pixels around it (as the remover's own paste does) with the picture moved down by
/// [`Self::0`] rows: the line continues, a few pixels too low.
struct Shifted(usize);

impl ImageModels for Shifted {
    fn remove_object(&self, _address: &str, picture: &[u8], mask: &[u8], _cancelled: &dyn Fn() -> bool) -> std::result::Result<Vec<u8>, String> {
        let picture = decode_png(picture, MAX_PICTURE_PIXELS)?;
        let mask = decode_png(mask, MAX_PICTURE_PIXELS)?;
        let (w, h) = (picture.width as usize, picture.height as usize);
        let masked = |x: usize, y: usize| mask.pixels[(y * w + x) * 4] > 128;
        let near = |x: usize, y: usize| (y.saturating_sub(8)..(y + 9).min(h)).any(|yy| (x.saturating_sub(8)..(x + 9).min(w)).any(|xx| masked(xx, yy)));
        let mut rgb = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let from = if near(x, y) { y.saturating_sub(self.0) } else { y };
                rgb.extend_from_slice(&picture.pixels[(from * w + x) * 4..][..3]);
            }
        }
        encode_png(picture.width, picture.height, 3, &rgb)
    }
}

/// The line's centre in column `x`: the darkness-weighted mean row over rows 20..50.
fn rail_centre(s: &Session, x: i32) -> f32 {
    let (mut sum, mut weight) = (0.0, 0.0);
    for y in 20..50 {
        let dark = (0.4 - pixel(s, x, y)[0]).max(0.0);
        sum += dark * y as f32;
        weight += dark;
    }
    sum / weight
}

#[test]
fn a_pattern_the_model_continues_a_few_pixels_off_fades_in_at_the_holes_edge_instead_of_stepping() {
    let mut s = rail_session();
    s.image_models = Some(Arc::new(Shifted(3)));
    let far = pixel(&s, 2, 2);
    s.execute("paint.remove", json!({"points": [[60, 8], [60, 56]], "size": 40, "mode": "generative"})).unwrap();
    let centres: Vec<f32> = (0..120).map(|x| rail_centre(&s, x)).collect();
    assert!((centres[60] - 34.0).abs() < 0.2, "the hole holds the model's line, 3 rows lower: {}", centres[60]);
    assert!((centres[2] - 31.0).abs() < 0.2, "far from the hole the line is the original: {}", centres[2]);
    let step = centres.windows(2).map(|p| (p[1] - p[0]).abs()).fold(0.0, f32::max);
    assert!(step < 1.2, "the 3-row offset spreads over several columns, no step at the edge: {centres:?}");
    assert_eq!(pixel(&s, 2, 2), far, "a pixel with no change near it keeps its exact value");
}
