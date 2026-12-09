//! What a Generative Expand variant puts on its layer: the generator's picture in the new margins only. The old canvas
//! is left fully transparent, so every layer of the document shows through there unchanged whatever the generator did
//! inside it (it is sent the flattened image, so it repaints the other layers' pixels too).
//!
//! The margins are matched to the image along the old edge, where the layer meets it. The generator paints the old
//! canvas too, a little off in tone; its margin continues its own tone, so that offset would show as a step at the
//! edge. The offset is measured on the same pixels, the generator's picture against the image sent, a few pixels deep
//! inside the old edge (where the generator's repaint is its own: the image generator blends it back into the original
//! only further in), and taken out of the margin, fading to nothing at the margin's far side. Along the edge the
//! offset is the median over a window, then smoothed: where the generator redrew something near the edge (cut a book
//! short and painted a shadow there) the difference is the picture, not the tone, and a mean would bleach or darken
//! the margin around it. Comparing the margin with the image across the edge instead would read a content edge that
//! lies on the old edge (a window frame) as a step and wash the margin out. When the image near the edge is grainier
//! than the margin, the missing grain is added as noise (the estimate the image generator's object removal uses: the
//! lower quintile of the mean |luma − median 3 × 3| over 8 × 8 blocks, clipped blocks left out).

use std::sync::OnceLock;

use super::Source;

/// Pixels inside the old edge where the generator's tone is compared with the image's.
const EDGE_DEPTH: u32 = 4;
/// Pixels on each side of a point of the edge whose median is the tone offset there.
const EDGE_MEDIAN_RADIUS: usize = 32;
/// The Gaussian sigma, in pixels, that smooths the medians along the edge.
const EDGE_SIGMA: f32 = 16.0;
/// The depth of the strips on each side of the old edge where the grain is measured.
const GRAIN_DEPTH: u32 = 64;
const GRAIN_BLOCK: usize = 8;
const GRAIN_MIN_BLOCKS: usize = 16;
const GRAIN_QUANTILE: f32 = 0.2;
/// Blocks with a pixel darker or lighter than this (in levels) are left out of the grain: their noise is clipped.
const GRAIN_CLIP: f32 = 3.0;
const NOISE_SEED: u64 = 0x6772_6169_6e00_0001;

/// The four sides in the order of [`super::Plan::margins`].
const LEFT: usize = 0;
const TOP: usize = 1;
const RIGHT: usize = 2;
const BOTTOM: usize = 3;

/// The frame the generator painted and where the image sits in it.
#[derive(Clone, Copy)]
struct Layout {
    width: u32,
    margins: [u32; 4],
    source: (u32, u32),
}

impl Layout {
    fn inside(&self, x: u32, y: u32) -> bool {
        let [left, top, _, _] = self.margins;
        (left..left + self.source.0).contains(&x) && (top..top + self.source.1).contains(&y)
    }

    fn edge_length(&self, side: usize) -> u32 {
        if side == LEFT || side == RIGHT { self.source.1 } else { self.source.0 }
    }

    /// The frame pixel `depth` pixels past the old edge of `side` (0: the first one outside), at `along` pixels along it.
    fn outside(&self, side: usize, along: u32, depth: u32) -> (u32, u32) {
        let [left, top, _, _] = self.margins;
        let (sw, sh) = self.source;
        match side {
            LEFT => (left - 1 - depth, top + along),
            RIGHT => (left + sw + depth, top + along),
            TOP => (left + along, top - 1 - depth),
            _ => (left + along, top + sh + depth),
        }
    }

    /// The source pixel `depth` pixels before the old edge of `side` (0: the last one inside), at `along` pixels along it.
    fn before(&self, side: usize, along: u32, depth: u32) -> (u32, u32) {
        let (sw, sh) = self.source;
        match side {
            LEFT => (depth, along),
            RIGHT => (sw - 1 - depth, along),
            TOP => (along, depth),
            _ => (along, sh - 1 - depth),
        }
    }

    /// How deep the image reaches from the edge of `side`.
    fn source_depth(&self, side: usize) -> u32 {
        if side == LEFT || side == RIGHT { self.source.0 } else { self.source.1 }
    }
}

/// Makes `frame` (the generator's picture of the grown frame, RGBA, `width` x `height`) the Generative Expand layer:
/// transparent over the image, the margins matched to it along the old edge.
pub(crate) fn keep_margins(frame: &mut [u8], width: u32, height: u32, source: &Source, margins: [u32; 4]) {
    let layout = Layout { width, margins, source: (source.width, source.height) };
    let steps: [Option<Vec<[f32; 3]>>; 4] = std::array::from_fn(|side| (margins[side] > 0).then(|| edge_step(frame, source, &layout, side)));
    let grain = missing_grain(frame, source, &layout);
    let mut noise = Noise(NOISE_SEED);
    for y in 0..height {
        for x in 0..width {
            let at = ((y * width + x) * 4) as usize;
            if layout.inside(x, y) {
                frame[at..at + 4].fill(0);
                continue;
            }
            let shift = correction(&layout, &steps, x, y);
            let grain = if grain > 0.0 { noise.gaussian() * grain } else { 0.0 };
            for (c, step) in shift.iter().enumerate() {
                frame[at + c] = (f32::from(frame[at + c]) - step + grain).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
}

/// The layer drawn over the image it was made for, opaque: what the canvas shows once it is applied.
pub(crate) fn over_source(layer: &[u8], width: u32, source: &Source, margins: [u32; 4]) -> Vec<u8> {
    let mut out = layer.to_vec();
    let [left, top, _, _] = margins;
    for y in 0..source.height {
        for x in 0..source.width {
            let s = ((y * source.width + x) * 3) as usize;
            let d = (((y + top) * width + x + left) * 4) as usize;
            out[d..d + 3].copy_from_slice(&source.rgb[s..s + 3]);
            out[d + 3] = 255;
        }
    }
    out
}

/// How far the generator's tone is off the image's just inside the old edge of `side`, per position along it and per
/// channel: the median over a window along the edge, smoothed.
fn edge_step(frame: &[u8], source: &Source, layout: &Layout, side: usize) -> Vec<[f32; 3]> {
    let depth = EDGE_DEPTH.min(layout.source_depth(side));
    let [left, top, _, _] = layout.margins;
    let raw: Vec<[f32; 3]> = (0..layout.edge_length(side))
        .map(|along| {
            let mut sum = [0.0f32; 3];
            for d in 0..depth {
                let (x, y) = layout.before(side, along, d);
                let painted = (((y + top) * layout.width + x + left) * 4) as usize;
                let sent = ((y * source.width + x) * 3) as usize;
                for (c, s) in sum.iter_mut().enumerate() {
                    *s += (f32::from(frame[painted + c]) - f32::from(source.rgb[sent + c])) / depth as f32;
                }
            }
            sum
        })
        .collect();
    smoothed(&medians(&raw, EDGE_MEDIAN_RADIUS), EDGE_SIGMA)
}

fn medians(values: &[[f32; 3]], radius: usize) -> Vec<[f32; 3]> {
    let mut window = Vec::with_capacity(2 * radius + 1);
    (0..values.len())
        .map(|i| {
            let span = &values[i.saturating_sub(radius)..(i + radius + 1).min(values.len())];
            std::array::from_fn(|c| {
                window.clear();
                window.extend(span.iter().map(|v| v[c]));
                window.sort_unstable_by(f32::total_cmp);
                window[window.len() / 2]
            })
        })
        .collect()
}

fn smoothed(values: &[[f32; 3]], sigma: f32) -> Vec<[f32; 3]> {
    let radius = (3.0 * sigma).ceil() as isize;
    let weights: Vec<f32> = (-radius..=radius).map(|k| (-(k * k) as f32 / (2.0 * sigma * sigma)).exp()).collect();
    let n = values.len() as isize;
    (0..n)
        .map(|i| {
            let (mut sum, mut total) = ([0.0f32; 3], 0.0f32);
            for (k, w) in (-radius..=radius).zip(&weights) {
                let j = i + k;
                if (0..n).contains(&j) {
                    for (s, v) in sum.iter_mut().zip(values[j as usize]) {
                        *s += w * v;
                    }
                    total += w;
                }
            }
            sum.map(|s| s / total)
        })
        .collect()
}

/// What to take out of the margin pixel at `x`, `y`: the offset at the nearest point of the old edge (in a corner, the
/// two edges' offsets at the corner, weighed by how far the pixel is past each), fading from the edge to the margin's
/// far side.
fn correction(layout: &Layout, steps: &[Option<Vec<[f32; 3]>>; 4], x: u32, y: u32) -> [f32; 3] {
    let [left, top, right, bottom] = layout.margins;
    let (sw, sh) = layout.source;
    let (x_side, dx) = if x < left {
        (Some(LEFT), left - x)
    } else if x >= left + sw {
        (Some(RIGHT), x - (left + sw) + 1)
    } else {
        (None, 0)
    };
    let (y_side, dy) = if y < top {
        (Some(TOP), top - y)
    } else if y >= top + sh {
        (Some(BOTTOM), y - (top + sh) + 1)
    } else {
        (None, 0)
    };
    let step = |side: usize, along: u32| steps[side].as_ref().map_or([0.0; 3], |s| s[along as usize]);
    let (shift, reach_x, reach_y) = match (x_side, y_side) {
        (Some(xs), None) => (step(xs, y - top), if xs == LEFT { left } else { right }, 1),
        (None, Some(ys)) => (step(ys, x - left), 1, if ys == TOP { top } else { bottom }),
        (Some(xs), Some(ys)) => {
            let across = step(xs, if ys == TOP { 0 } else { sh - 1 });
            let down = step(ys, if xs == LEFT { 0 } else { sw - 1 });
            let (wx, wy) = (dx as f32, dy as f32);
            let shift = std::array::from_fn(|c| (across[c] * wx + down[c] * wy) / (wx + wy));
            (shift, if xs == LEFT { left } else { right }, if ys == TOP { top } else { bottom })
        }
        (None, None) => return [0.0; 3],
    };
    let past = |d: u32, reach: u32| if d == 0 { 0.0 } else { (d as f32 - 0.5) / reach.max(1) as f32 };
    let u = past(dx, reach_x).hypot(past(dy, reach_y)).min(1.0);
    let fade = 1.0 - u * u * (3.0 - 2.0 * u);
    shift.map(|s| s * fade)
}

fn luma(r: u8, g: u8, b: u8) -> f32 {
    0.299 * f32::from(r) + 0.587 * f32::from(g) + 0.114 * f32::from(b)
}

/// The noise sigma, in levels, that gives the margin the grain of the image near the edge; 0 when the margin is as
/// grainy already or either has too few unclipped blocks to tell.
fn missing_grain(frame: &[u8], source: &Source, layout: &Layout) -> f32 {
    let (mut image, mut margin) = (Vec::new(), Vec::new());
    for side in [LEFT, TOP, RIGHT, BOTTOM] {
        if layout.margins[side] == 0 {
            continue;
        }
        let length = layout.edge_length(side);
        let inner = GRAIN_DEPTH.min(layout.source_depth(side));
        let inner_strip = strip(length, inner, |along, depth| {
            let (x, y) = layout.before(side, along, depth);
            let at = ((y * source.width + x) * 3) as usize;
            luma(source.rgb[at], source.rgb[at + 1], source.rgb[at + 2])
        });
        block_ripples(&inner_strip, length as usize, inner as usize, &mut image);
        let outer = GRAIN_DEPTH.min(layout.margins[side]);
        let outer_strip = strip(length, outer, |along, depth| {
            let (x, y) = layout.outside(side, along, depth);
            let at = ((y * layout.width + x) * 4) as usize;
            luma(frame[at], frame[at + 1], frame[at + 2])
        });
        block_ripples(&outer_strip, length as usize, outer as usize, &mut margin);
    }
    let (Some(target), Some(have)) = (lower_quintile(image), lower_quintile(margin)) else { return 0.0 };
    if target <= have {
        return 0.0;
    }
    (target * target - have * have).sqrt() / unit_ripple()
}

/// A strip `length` along an edge and `depth` deep, as rows of `length` values (depth 0 first).
fn strip(length: u32, depth: u32, value: impl Fn(u32, u32) -> f32) -> Vec<f32> {
    (0..depth).flat_map(|d| (0..length).map(move |a| (a, d))).map(|(a, d)| value(a, d)).collect()
}

/// The mean |value − median of its 3 × 3 neighbourhood| of each whole 8 × 8 block of `luma` (`width` x `height`) with
/// no clipped pixel.
fn block_ripples(luma: &[f32], width: usize, height: usize, out: &mut Vec<f32>) {
    let at = |x: isize, y: isize| luma[(y.clamp(0, height as isize - 1) as usize) * width + x.clamp(0, width as isize - 1) as usize];
    for by in 0..height / GRAIN_BLOCK {
        for bx in 0..width / GRAIN_BLOCK {
            let (x0, y0) = (bx * GRAIN_BLOCK, by * GRAIN_BLOCK);
            let mut sum = 0.0f32;
            let mut clipped = false;
            for y in y0..y0 + GRAIN_BLOCK {
                for x in x0..x0 + GRAIN_BLOCK {
                    let v = luma[y * width + x];
                    if !(GRAIN_CLIP..=255.0 - GRAIN_CLIP).contains(&v) {
                        clipped = true;
                    }
                    let mut around = [0.0f32; 9];
                    for (i, slot) in around.iter_mut().enumerate() {
                        *slot = at(x as isize + (i % 3) as isize - 1, y as isize + (i / 3) as isize - 1);
                    }
                    around.sort_unstable_by(f32::total_cmp);
                    sum += (v - around[4]).abs();
                }
            }
            if !clipped {
                out.push(sum / (GRAIN_BLOCK * GRAIN_BLOCK) as f32);
            }
        }
    }
}

fn lower_quintile(mut values: Vec<f32>) -> Option<f32> {
    if values.len() < GRAIN_MIN_BLOCKS {
        return None;
    }
    values.sort_unstable_by(f32::total_cmp);
    Some(values[((values.len() - 1) as f32 * GRAIN_QUANTILE) as usize])
}

/// What the grain estimate reads on Gaussian noise of sigma 1 level, so the noise added gives the grain intended.
fn unit_ripple() -> f32 {
    static RIPPLE: OnceLock<f32> = OnceLock::new();
    *RIPPLE.get_or_init(|| {
        const SIDE: usize = 128;
        let mut noise = Noise(NOISE_SEED ^ 1);
        let field: Vec<f32> = (0..SIDE * SIDE).map(|_| 128.0 + noise.gaussian()).collect();
        let mut ripples = Vec::new();
        block_ripples(&field, SIDE, SIDE, &mut ripples);
        lower_quintile(ripples).unwrap_or(1.0).max(1e-3)
    })
}

/// A small seeded Gaussian source (splitmix64 and Box-Muller), so a variant gets the same grain every time.
struct Noise(u64);

impl Noise {
    fn uniform(&mut self) -> f32 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^= z >> 31;
        ((z >> 40) as f32 + 0.5) / (1u64 << 24) as f32
    }

    fn gaussian(&mut self) -> f32 {
        let (u, v) = (self.uniform(), self.uniform());
        (-2.0 * u.ln()).sqrt() * (std::f32::consts::TAU * v).cos()
    }
}
