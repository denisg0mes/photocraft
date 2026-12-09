//! Generative Expand against a generator in the test (no network): what it is asked for, how the variants come back
//! onto the grown canvas, and that Apply, Cancel and a changed frame leave the document as the user expects.

use std::sync::{Arc, Mutex};

use craft::behavior::geometry::CropBox;
use craft::behavior::kurbo::Rect;
use photocraft_doc::{Color, ColorMode, Document, SampleType, Size};
use photocraft_engine::crop_layer_cmds::{decode_png, encode_png};
use serde_json::json;

use super::{APPLY, CANCEL, ExpandJob, GENERATE, Generator, NEXT, Report, STATUS};
use crate::PhotocraftApp;
use crate::state::Tool;

/// Answers every job with `variants` pictures of the grown frame: the source pasted where the margins put it and the
/// margins painted a colour per variant, at `1 / shrink` of the asked size. It keeps the jobs it was given.
struct FakeGenerator {
    shrink: u32,
    jobs: Mutex<Vec<ExpandJob>>,
}

impl FakeGenerator {
    fn new(shrink: u32) -> Arc<Self> {
        Arc::new(FakeGenerator { shrink, jobs: Mutex::new(Vec::new()) })
    }
}

impl Generator for FakeGenerator {
    fn expand(&self, job: &ExpandJob, _report: &dyn Fn(Report), _cancelled: &dyn Fn() -> bool) -> Result<Vec<Vec<u8>>, String> {
        self.jobs.lock().unwrap().push(job.clone());
        let source = decode_png(&job.source_png, 1 << 24)?;
        let (w, h) = (source.width + job.left + job.right, source.height + job.top + job.bottom);
        (0..job.variants)
            .map(|variant| {
                let mut px = Vec::new();
                for y in 0..h {
                    for x in 0..w {
                        let inside = (job.left..job.left + source.width).contains(&x) && (job.top..job.top + source.height).contains(&y);
                        if inside {
                            let i = (((y - job.top) * source.width + x - job.left) * 4) as usize;
                            px.extend_from_slice(&source.pixels[i..i + 4]);
                        } else {
                            px.extend_from_slice(&[200, 30 * variant as u8, 10, 255]);
                        }
                    }
                }
                let (sw, sh) = (w / self.shrink, h / self.shrink);
                let small: Vec<u8> = (0..sh)
                    .flat_map(|y| (0..sw).map(move |x| (x, y)))
                    .flat_map(|(x, y)| {
                        let i = (((y * self.shrink) * w + x * self.shrink) * 4) as usize;
                        px[i..i + 4].to_vec()
                    })
                    .collect();
                encode_png(sw, sh, 4, &small)
            })
            .collect()
    }
}

fn app(generator: Arc<dyn Generator>) -> Box<PhotocraftApp> {
    app_of(Document::with_background("photo", Size::new(40, 20), ColorMode::Rgb, SampleType::U8, Color::WHITE), generator)
}

fn app_of(doc: Document, generator: Arc<dyn Generator>) -> Box<PhotocraftApp> {
    let mut s = photocraft_engine::Session::new();
    s.add_document(doc, None);
    let mut app = PhotocraftApp::new(s, crate::Services::default());
    app.ui.tool = Tool::Crop;
    app.ui.tool_options.crop.shield.classic_mode = true;
    app.generative_rt.generator = Some(generator);
    app
}

fn frame(app: &mut PhotocraftApp, x0: f64, y0: f64, x1: f64, y1: f64) {
    app.canvas_tools.crop.tool.crop_to(CropBox::new(Rect::new(x0, y0, x1, y1), 0.0));
}

fn command(app: &mut PhotocraftApp, id: &str, params: serde_json::Value) -> Result<serde_json::Value, String> {
    let ctx = app.ctx().clone();
    crate::menus::invoke(app, &ctx, id, params)
}

/// Ticks until the generation ends, as the frames of the app do.
fn settle(app: &mut PhotocraftApp) -> serde_json::Value {
    for _ in 0..500 {
        super::tick(app);
        let status = command(app, STATUS, json!({})).unwrap();
        if status["phase"] != "running" {
            return status;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("the generation did not end");
}

#[test]
fn the_margins_past_the_canvas_go_to_the_generator_and_apply_adds_the_variant_as_a_layer() {
    let fake = FakeGenerator::new(1);
    let mut app = app(fake.clone());
    frame(&mut app, -10.0, -5.0, 30.0, 25.0);
    command(&mut app, GENERATE, json!({"prompt": "a meadow"})).unwrap();
    let status = settle(&mut app);
    assert_eq!(status["phase"], "ready", "{status}");
    assert_eq!(status["variants"], 3);
    let job = fake.jobs.lock().unwrap()[0].clone();
    assert_eq!([job.left, job.top, job.right, job.bottom], [10, 5, 0, 5], "the frame reaches 10 left, 5 up and down, and crops 10 on the right");
    assert_eq!(job.prompt, "a meadow");
    let source = decode_png(&job.source_png, 1 << 24).unwrap();
    assert_eq!((source.width, source.height), (30, 20), "only the part of the image inside the frame is sent");

    command(&mut app, NEXT, json!({})).unwrap();
    command(&mut app, APPLY, json!({})).unwrap();
    let st = app.session.active().unwrap();
    assert_eq!((st.doc.size.width, st.doc.size.height), (40, 30), "the canvas is the frame");
    assert_eq!(st.doc.layers.len(), 2, "the variant is a layer over the Background");
    let layer = st.doc.layers.last().unwrap();
    assert_eq!(layer.name, "Generative Expand");
    let surface = layer.surface().unwrap();
    let grown = surface.read_region(photocraft_geom::Rect::from_xywh(0, 0, 1, 1));
    assert!(grown[3] > 0.99 && (grown[1] - 30.0 / 255.0).abs() < 0.01, "the grown corner holds the second variant: {grown:?}");
    let kept = surface.read_region(photocraft_geom::Rect::from_xywh(20, 15, 1, 1));
    assert!(kept[3] < 0.01, "pixels the generator kept stay transparent, so the original shows through: {kept:?}");
    let background = st.doc.layers[0].surface().unwrap().read_region(photocraft_geom::Rect::from_xywh(10, 5, 30, 20));
    assert!(background.iter().all(|&v| (v - 1.0).abs() < 1e-6), "the original pixels are untouched");
    assert_eq!(st.history.undo_label(), Some("Generative Expand"));
    assert_eq!(command(&mut app, STATUS, json!({})).unwrap()["phase"], "idle");

    command(&mut app, "edit.undo", json!({})).unwrap();
    let st = app.session.active().unwrap();
    assert_eq!((st.doc.size.width, st.doc.size.height, st.doc.layers.len()), (40, 20, 1), "one undo step takes it back");
}

#[test]
fn a_smaller_picture_from_the_generator_is_scaled_onto_the_whole_frame() {
    let mut app = app(FakeGenerator::new(2));
    frame(&mut app, -20.0, 0.0, 60.0, 20.0);
    command(&mut app, GENERATE, json!({})).unwrap();
    assert_eq!(settle(&mut app)["size"], json!([80, 20]));
    command(&mut app, APPLY, json!({})).unwrap();
    let st = app.session.active().unwrap();
    assert_eq!((st.doc.size.width, st.doc.size.height), (80, 20));
    let bounds = st.doc.layers.last().unwrap().surface().unwrap().content_bounds();
    assert!(bounds.x0 <= 0 && bounds.x1 >= 80, "the variant reaches both grown edges: {bounds:?}");
}

#[test]
fn cancel_and_a_moved_frame_drop_the_variants_and_keep_the_document() {
    let mut app = app(FakeGenerator::new(1));
    frame(&mut app, -10.0, 0.0, 40.0, 20.0);
    command(&mut app, GENERATE, json!({})).unwrap();
    settle(&mut app);
    command(&mut app, CANCEL, json!({})).unwrap();
    assert_eq!(command(&mut app, STATUS, json!({})).unwrap()["phase"], "idle");
    assert!(command(&mut app, APPLY, json!({})).is_err(), "nothing to apply after Cancel");

    command(&mut app, GENERATE, json!({})).unwrap();
    settle(&mut app);
    frame(&mut app, -12.0, 0.0, 40.0, 20.0);
    super::tick(&mut app);
    assert_eq!(command(&mut app, STATUS, json!({})).unwrap()["phase"], "idle", "variants made for another frame are dropped");
    let st = app.session.active().unwrap();
    assert_eq!((st.doc.size.width, st.doc.layers.len()), (40, 1), "the document is as it was");
}

#[test]
fn a_frame_inside_the_canvas_is_not_offered() {
    let mut app = app(FakeGenerator::new(1));
    frame(&mut app, 5.0, 5.0, 30.0, 15.0);
    let status = command(&mut app, STATUS, json!({})).unwrap();
    assert_eq!(status["available"], false, "{status}");
    assert!(command(&mut app, GENERATE, json!({})).is_err());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_generator_that_does_not_answer_fails_with_its_address() {
    let mut app = app(Arc::new(crate::image_generator::ImageGenerator::new("http://127.0.0.1:9")));
    frame(&mut app, -10.0, 0.0, 40.0, 20.0);
    command(&mut app, GENERATE, json!({})).unwrap();
    let status = settle(&mut app);
    assert_eq!(status["phase"], "failed");
    let error = status["error"].as_str().unwrap();
    assert!(error.contains("127.0.0.1:9") && error.contains("does not answer"), "{error}");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn the_upload_is_a_multipart_form_the_generator_reads() {
    let (content_type, body) = crate::image_generator::multipart(&[("workflow", b"expand-image", None), ("image__source", b"\x89PNG", Some("source.png"))]);
    let boundary = content_type.strip_prefix("multipart/form-data; boundary=").unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(text.starts_with(&format!("--{boundary}\r\nContent-Disposition: form-data; name=\"workflow\"\r\n\r\nexpand-image\r\n")));
    assert!(text.contains("name=\"image__source\"; filename=\"source.png\"\r\nContent-Type: image/png\r\n\r\n"));
    assert!(text.ends_with(&format!("--{boundary}--\r\n")));
}

/// The key of the variant the canvas drew over the frame in the last pass, if any.
fn drawn_preview(app: &mut PhotocraftApp) -> Option<u64> {
    crate::canvas::testing::frame(app);
    app.generative_rt.preview.as_ref().map(|(key, _)| *key)
}

#[test]
fn the_chosen_variant_shows_on_the_canvas_and_the_document_waits_for_apply() {
    let mut app = app(FakeGenerator::new(1));
    frame(&mut app, -10.0, 0.0, 40.0, 20.0);
    crate::canvas::testing::frame(&mut app);
    let before = app.session.active().unwrap().revision;
    command(&mut app, GENERATE, json!({})).unwrap();
    settle(&mut app);
    let keys: Vec<u64> = match &app.generative_rt.phase {
        super::Phase::Ready(r) => r.variants.iter().map(|v| v.key).collect(),
        _ => panic!("the variants are ready"),
    };
    assert_eq!(drawn_preview(&mut app), Some(keys[0]), "the first variant shows as soon as the variants arrive");
    command(&mut app, NEXT, json!({})).unwrap();
    assert_eq!(drawn_preview(&mut app), Some(keys[1]), "the arrow shows the next variant");
    command(&mut app, super::SELECT, json!({"index": 2})).unwrap();
    assert_eq!(drawn_preview(&mut app), Some(keys[2]), "a thumbnail shows its variant");
    let st = app.session.active().unwrap();
    assert_eq!(st.revision, before, "showing a variant does not edit the document");
    assert_eq!((st.doc.size.width, st.doc.layers.len()), (40, 1));
    assert_eq!(st.history.undo_label(), None, "and adds no history step");

    command(&mut app, CANCEL, json!({})).unwrap();
    assert_eq!(drawn_preview(&mut app), None, "Cancel takes the preview away");

    command(&mut app, GENERATE, json!({})).unwrap();
    settle(&mut app);
    assert!(drawn_preview(&mut app).is_some());
    command(&mut app, APPLY, json!({})).unwrap();
    assert_eq!(drawn_preview(&mut app), None, "after Apply the variant is a layer, not a preview");
    assert_eq!(app.session.active().unwrap().doc.layers.len(), 2);
}

/// A deterministic value in -1..1 for a pixel, so the pictures in these tests are the same every run.
fn jitter(x: u32, y: u32, salt: u32) -> f32 {
    let mut h = x.wrapping_mul(0x9e37_79b1) ^ y.wrapping_mul(0x85eb_ca6b) ^ salt.wrapping_mul(0xc2b2_ae35);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2c1b_3c6d);
    h ^= h >> 12;
    (h % 2001) as f32 / 1000.0 - 1.0
}

/// Answers as a model that redraws the whole frame does: the image it was sent, `offset` levels brighter and each
/// pixel moved by up to `inside` more, and margins of `margin` (RGB levels) plus up to `margin_noise` levels of noise.
struct RepaintingGenerator {
    offset: f32,
    inside: f32,
    margin: [f32; 3],
    margin_noise: f32,
}

impl Generator for RepaintingGenerator {
    fn expand(&self, job: &ExpandJob, _report: &dyn Fn(Report), _cancelled: &dyn Fn() -> bool) -> Result<Vec<Vec<u8>>, String> {
        let source = decode_png(&job.source_png, 1 << 24)?;
        let (w, h) = (source.width + job.left + job.right, source.height + job.top + job.bottom);
        let mut px = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let inside = (job.left..job.left + source.width).contains(&x) && (job.top..job.top + source.height).contains(&y);
                for c in 0..3 {
                    let v = if inside {
                        let i = (((y - job.top) * source.width + x - job.left) * 4) as usize + c;
                        f32::from(source.pixels[i]) + self.offset + self.inside * jitter(x, y, c as u32)
                    } else {
                        self.margin[c] + self.margin_noise * jitter(x, y, 7 + c as u32)
                    };
                    px.push(v.round().clamp(0.0, 255.0) as u8);
                }
                px.push(255);
            }
        }
        Ok(vec![encode_png(w, h, 4, &px)?])
    }
}

/// A 96 x 64 grey photo with grain of about `grain` levels, and over it a layer with a dark blob, as a lamp on its
/// own layer over a wall.
fn grainy_photo_with_blob(grain: f32) -> Document {
    let size = Size::new(96, 64);
    let mut doc = Document::with_background("photo", size, ColorMode::Rgb, SampleType::U8, Color::WHITE);
    let wall: Vec<f32> = (0..64u32)
        .flat_map(|y| (0..96u32).map(move |x| (x, y)))
        .flat_map(|(x, y)| {
            let v = (120.0 + grain * jitter(x, y, 1)) / 255.0;
            [v, v * 0.95, v * 0.9, 1.0]
        })
        .collect();
    doc.layers[0].surface_mut().unwrap().write_region(photocraft_geom::Rect::from_xywh(0, 0, 96, 64), &wall);
    let mut lamp = photocraft_doc::Layer::raster("Lamp", doc.pixel_format());
    let blob: Vec<f32> = (0..20u32).flat_map(|_| (0..20u32).flat_map(|_| [0.2, 0.12, 0.05, 1.0])).collect();
    lamp.surface_mut().unwrap().write_region(photocraft_geom::Rect::from_xywh(60, 30, 20, 20), &blob);
    doc.layers.push(lamp);
    doc
}

fn applied_variant(doc: Document, generator: RepaintingGenerator, frame_to: (f64, f64)) -> Box<PhotocraftApp> {
    let mut app = app_of(doc, Arc::new(generator));
    frame(&mut app, 0.0, 0.0, frame_to.0, frame_to.1);
    command(&mut app, GENERATE, json!({})).unwrap();
    assert_eq!(settle(&mut app)["phase"], "ready");
    command(&mut app, APPLY, json!({})).unwrap();
    app
}

#[test]
fn the_layer_is_transparent_over_the_whole_old_canvas_whatever_the_generator_did_there() {
    let generator = RepaintingGenerator { offset: 2.0, inside: 4.0, margin: [110.0, 104.0, 99.0], margin_noise: 3.0 };
    let app = applied_variant(grainy_photo_with_blob(5.0), generator, (128.0, 88.0));
    let st = app.session.active().unwrap();
    assert_eq!((st.doc.size.width, st.doc.size.height, st.doc.layers.len()), (128, 88, 3));
    let layer = st.doc.layers.last().unwrap().surface().unwrap();
    let old = layer.read_region(photocraft_geom::Rect::from_xywh(0, 0, 96, 64));
    let opaque = old.chunks_exact(4).filter(|p| p[3] > 0.0).count();
    assert_eq!(opaque, 0, "no pixel of the old canvas, the lamp's included, is on the layer");
    let right = layer.read_region(photocraft_geom::Rect::from_xywh(96, 0, 32, 88));
    let bottom = layer.read_region(photocraft_geom::Rect::from_xywh(0, 64, 128, 24));
    assert!(right.chunks_exact(4).chain(bottom.chunks_exact(4)).all(|p| p[3] > 0.99), "every new pixel is on the layer");
}

fn luma_of(px: &[f32; 4]) -> f32 {
    255.0 * (0.299 * px[0] + 0.587 * px[1] + 0.114 * px[2])
}

#[test]
fn the_margin_meets_the_image_without_a_step_and_with_its_grain() {
    let grain = 6.0;
    let generator = RepaintingGenerator { offset: 25.0, inside: 0.0, margin: [145.0, 139.0, 133.0], margin_noise: 0.0 };
    let app = applied_variant(grainy_photo_with_blob(grain), generator, (128.0, 64.0));
    let st = app.session.active().unwrap();
    let composite = photocraft_compose::render(&st.doc, photocraft_geom::Rect::from_xywh(0, 0, 128, 64));
    let at = |x: usize, y: usize| luma_of(&composite.px[y * 128 + x]);
    let column = |x: usize| (0..28).map(|y| at(x, y)).sum::<f32>() / 28.0;
    let step = (column(96) - column(95)).abs();
    let offset = 0.299 * 145.0 + 0.587 * 139.0 + 0.114 * 133.0 - column(95);
    assert!(offset > 15.0, "the generator's margin is {offset} levels off the image");
    assert!(step < offset / 10.0, "the step at the old edge is {step} levels, the margin came {offset} off");
    let roughness = |x0: usize| (x0..x0 + 6).flat_map(|x| (0..27).map(move |y| (x, y))).map(|(x, y)| (at(x, y) - at(x, y + 1)).abs()).sum::<f32>() / 162.0;
    let (image, margin) = (roughness(88), roughness(98));
    assert!(margin > image / 2.0, "the smooth margin gains the image's grain: {margin} next to {image}");
}
