//! Image models outside the engine: a subject finder for Remove Background and an object remover for the Remove
//! tool. The engine itself has no model and no network; a shell that has them installs them on the session
//! ([`Session::image_models`](crate::Session::image_models)), and the commands ask them first and fall back to
//! their own methods (Select Subject, patch completion) when the models can't answer. In our build they are the
//! image generator's `subject-mask` and `remove-object-smart` jobs.
//!
//! Pictures go out as 8-bit PNGs. A subject finder gets the area Remove Background looks at, scaled down to at most
//! [`MAX_SIDE`] pixels a side (transparent pixels over mid grey), and answers a PNG whose alpha is the subject's
//! coverage; it may come back at any size of the same shape and is mapped back onto the area's pixel grid by its
//! pixel centres ([`region_of`]).

use photocraft_algo::segment::{Region, Sampler};
use photocraft_geom::Rect;

use crate::crop_layer_cmds::{MAX_PICTURE_PIXELS, decode_png, encode_png};

/// The longest side of the picture sent to a subject finder. BiRefNet looks at 1024 × 1024 (its high-resolution
/// version at 2048), so a larger upload only costs time.
pub const MAX_SIDE: u32 = 2048;

/// How far the answer's aspect ratio may stray from the picture's before it is taken for another picture's mask.
const ASPECT_TOLERANCE: f64 = 0.02;

/// The models a shell offers the commands. They run on the commands' worker threads and may take seconds; each
/// takes the models' `address` (Preferences › Plug-ins › Image Generator Address; empty for the default) and polls
/// `cancelled` while it waits. An error is a sentence for the status line: why the model could not answer. A model
/// the shell doesn't have keeps the default, which declines.
pub trait ImageModels: Send + Sync {
    /// The subject of `picture` (a PNG) as a PNG whose alpha is the subject's coverage.
    fn subject_mask(&self, address: &str, picture: &[u8], cancelled: &dyn Fn() -> bool) -> Result<Vec<u8>, String> {
        let _ = (address, picture, cancelled);
        Err("no subject finder is installed".into())
    }

    /// `picture` (an RGB PNG) with what `mask` (a PNG of the same size, white where to remove) covers removed and
    /// filled from its surroundings, as a PNG of the same size.
    fn remove_object(&self, address: &str, picture: &[u8], mask: &[u8], cancelled: &dyn Fn() -> bool) -> Result<Vec<u8>, String> {
        let _ = (address, picture, mask, cancelled);
        Err("no object remover is installed".into())
    }
}

/// The picture a finder is sent for `area` of `smp`: an RGB PNG, box-downsampled to fit [`MAX_SIDE`].
pub fn picture(smp: &dyn Sampler, area: Rect) -> Result<Vec<u8>, String> {
    let longest = area.width().max(area.height()).max(1);
    let step = longest.div_ceil(MAX_SIDE).max(1) as usize;
    let image = smp.rgb_scaled(area, step);
    let to_byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    let rgb: Vec<u8> = image.px.iter().flat_map(|p| p.map(to_byte)).collect();
    encode_png(image.w as u32, image.h as u32, 3, &rgb)
}

/// The subject a finder answered for `area`, on the area's pixel grid; `None` when the answer covers no pixel at
/// least half. An answer that is not a PNG, or whose shape is not the area's, is an error.
pub fn region_of(answer: &[u8], area: Rect) -> Result<Option<Region>, String> {
    let picture = decode_png(answer, MAX_PICTURE_PIXELS).map_err(|e| format!("the image generator sent a mask PhotoCraft can't read: {e}"))?;
    let (aw, ah) = (area.width().max(1) as usize, area.height().max(1) as usize);
    let (mw, mh) = (picture.width as usize, picture.height as usize);
    let (wanted, got) = (aw as f64 / ah as f64, mw as f64 / mh as f64);
    if (wanted / got - 1.0).abs() > ASPECT_TOLERANCE {
        return Err(format!("the image generator sent a {mw} x {mh} mask for a {aw} x {ah} picture"));
    }
    let alpha: Vec<u8> = picture.pixels.chunks_exact(4).map(|p| p[3]).collect();
    let mask = resample(&alpha, (mw, mh), (aw, ah));
    if !mask.iter().any(|&v| v >= 128) {
        return Ok(None);
    }
    Ok(Some(Region { bbox: area, mask }))
}

/// Bilinear resampling of a one-channel picture by pixel centres: the centre of target pixel `x` samples the source
/// at `(x + 0.5) * from / to - 0.5`, clamped to the edge pixels.
fn resample(src: &[u8], from: (usize, usize), to: (usize, usize)) -> Vec<u8> {
    let ((fw, fh), (tw, th)) = (from, to);
    if from == to {
        return src.to_vec();
    }
    let axis = |f: usize, t: usize| -> Vec<(usize, usize, f32)> {
        (0..t)
            .map(|i| {
                let s = ((i as f64 + 0.5) * f as f64 / t as f64 - 0.5).clamp(0.0, (f - 1) as f64);
                let i0 = s.floor() as usize;
                (i0, (i0 + 1).min(f - 1), (s - i0 as f64) as f32)
            })
            .collect()
    };
    let xs = axis(fw, tw);
    let ys = axis(fh, th);
    let mut out = Vec::with_capacity(tw * th);
    for &(y0, y1, ty) in &ys {
        let (r0, r1) = (&src[y0 * fw..(y0 + 1) * fw], &src[y1 * fw..(y1 + 1) * fw]);
        for &(x0, x1, tx) in &xs {
            let top = f32::from(r0[x0]) * (1.0 - tx) + f32::from(r0[x1]) * tx;
            let bottom = f32::from(r1[x0]) * (1.0 - tx) + f32::from(r1[x1]) * tx;
            out.push((top * (1.0 - ty) + bottom * ty).round() as u8);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mask_png(w: u32, h: u32, alpha: impl Fn(u32, u32) -> u8) -> Vec<u8> {
        let px: Vec<u8> = (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).flat_map(|(x, y)| [10, 20, 30, alpha(x, y)]).collect();
        encode_png(w, h, 4, &px).unwrap()
    }

    #[test]
    fn an_answer_of_the_areas_size_is_taken_pixel_for_pixel() {
        let area = Rect::new(5, 7, 9, 10);
        let region = region_of(&mask_png(4, 3, |x, y| if x == 1 && y == 2 { 255 } else { (x * 10) as u8 }), area).unwrap().unwrap();
        assert_eq!(region.bbox, area);
        assert_eq!(region.mask.len(), 12);
        assert_eq!(region.mask[2 * 4 + 1], 255);
        assert_eq!(region.mask[3], 30);
    }

    #[test]
    fn a_smaller_answer_is_mapped_back_by_pixel_centres() {
        let area = Rect::new(0, 0, 8, 4);
        let region = region_of(&mask_png(4, 2, |x, _| if x < 2 { 255 } else { 0 }), area).unwrap().unwrap();
        let row: Vec<u8> = region.mask[..8].to_vec();
        assert_eq!(&row[..3], &[255, 255, 255], "the subject's half stays covered");
        assert_eq!(&row[5..], &[0, 0, 0], "the background's half stays clear");
        assert!(row[3] > row[4] && row[3] < 255 && row[4] > 0, "the edge between them is soft: {row:?}");
        assert_eq!(region.mask[8..16], region.mask[..8], "every row alike");
    }

    #[test]
    fn an_answer_of_another_shape_or_with_no_subject_is_refused() {
        let area = Rect::new(0, 0, 100, 50);
        let swapped = region_of(&mask_png(50, 100, |_, _| 255), area).err().unwrap();
        assert!(swapped.contains("50 x 100 mask for a 100 x 50 picture"), "{swapped}");
        assert!(region_of(&mask_png(200, 100, |_, _| 100), area).unwrap().is_none(), "nothing covered at least half");
        assert!(region_of(b"not a png", area).is_err());
    }

    struct Flat;

    impl Sampler for Flat {
        fn rgba(&self, r: Rect) -> Vec<[f32; 4]> {
            vec![[1.0, 0.0, 0.0, 1.0]; r.width() as usize * r.height() as usize]
        }
    }

    #[test]
    fn the_picture_sent_fits_the_largest_side() {
        let png = picture(&Flat, Rect::new(0, 0, 5000, 1000)).unwrap();
        let sent = decode_png(&png, MAX_PICTURE_PIXELS).unwrap();
        assert!(sent.width <= MAX_SIDE && sent.width >= MAX_SIDE - 400, "{}", sent.width);
        assert_eq!(sent.height, 1000u32.div_ceil(3));
        assert_eq!(&sent.pixels[..4], &[255, 0, 0, 255]);
        let small = decode_png(&picture(&Flat, Rect::new(3, 4, 13, 9)).unwrap(), MAX_PICTURE_PIXELS).unwrap();
        assert_eq!((small.width, small.height), (10, 5), "a small area goes at its own size");
    }
}
