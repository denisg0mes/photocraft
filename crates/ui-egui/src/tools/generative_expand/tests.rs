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
    let doc = Document::with_background("photo", Size::new(40, 20), ColorMode::Rgb, SampleType::U8, Color::WHITE);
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
