//! Remove Background and the Remove tool through image models in the test (no network), run as background jobs as
//! the app runs them: the job's end tells the status line which method did the work and why the generator was
//! passed over.

use std::sync::Arc;

use photocraft_engine::crop_layer_cmds::{MAX_PICTURE_PIXELS, decode_png, encode_png};
use photocraft_engine::image_models::ImageModels;
use photocraft_geom::Rect;
use serde_json::json;

use crate::PhotocraftApp;

/// Answers the red pixels of the picture as the subject, or fails with `error`.
struct Fake {
    error: Option<&'static str>,
}

impl ImageModels for Fake {
    fn subject_mask(&self, _address: &str, picture: &[u8], _cancelled: &dyn Fn() -> bool) -> Result<Vec<u8>, String> {
        if let Some(error) = self.error {
            return Err(error.into());
        }
        let sent = decode_png(picture, MAX_PICTURE_PIXELS)?;
        let px: Vec<u8> = sent.pixels.chunks_exact(4).flat_map(|p| [0, 0, 0, if p[0] > 128 && p[2] < 128 { 255 } else { 0 }]).collect();
        encode_png(sent.width, sent.height, 4, &px)
    }
}

/// A red square on a blue background, Remove Background run as a background job until it ends.
fn remove_background(finder: Fake) -> Box<PhotocraftApp> {
    let ctx = egui::Context::default();
    let mut app = PhotocraftApp::new(photocraft_engine::Session::new(), crate::Services::default());
    app.run("file.new", json!({"width": 60, "height": 40})).unwrap();
    app.session
        .edit("paint", |doc, _| {
            let bg = doc.layers[0].surface_mut().unwrap();
            let n = bg.channels();
            let data: Vec<f32> = (0..40)
                .flat_map(|y| (0..60).map(move |x| (x, y)))
                .flat_map(|(x, y)| {
                    let c = if (20..40).contains(&x) && (10..30).contains(&y) { [0.9, 0.1, 0.1, 1.0] } else { [0.1, 0.2, 0.8, 1.0] };
                    c[..n].to_vec()
                })
                .collect();
            bg.write_region(Rect::new(0, 0, 60, 40), &data);
            Ok(())
        })
        .unwrap();
    app.session.image_models = Some(Arc::new(finder));
    app.background_jobs = true;
    app.run("layer.removeBackground", json!({})).unwrap();
    let started = std::time::Instant::now();
    while app.session.has_jobs() {
        assert!(started.elapsed() < std::time::Duration::from_secs(30), "Remove Background did not end");
        crate::jobs_ui::tick(&mut app, &ctx);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    app
}

fn masked(app: &PhotocraftApp, x: i32, y: i32) -> f32 {
    let st = app.session.active().unwrap();
    st.doc.layer(st.active_layer.unwrap()).unwrap().mask.as_ref().map_or(0.0, |m| m.value(x, y))
}

#[test]
fn the_status_line_says_the_image_generator_found_the_subject() {
    let app = remove_background(Fake { error: None });
    assert_eq!(app.ui.status, "Remove Background: the image generator found the subject");
    assert!(!app.ui.status_error);
    assert!(masked(&app, 30, 20) > 0.99 && masked(&app, 5, 5) < 0.01, "the mask is the red square");
    assert_eq!(app.session.active().unwrap().history.undo_label(), Some("Remove Background"));
}

#[test]
fn the_status_line_says_the_generator_was_unreachable_and_the_built_in_method_ran() {
    let app = remove_background(Fake { error: Some("The image generator at http://127.0.0.1:9 does not answer (connection refused).") });
    assert!(
        app.ui.status.starts_with("Remove Background used the built-in method: The image generator at http://127.0.0.1:9 does not answer"),
        "{}",
        app.ui.status
    );
    assert!(masked(&app, 30, 20) > 0.8, "Select Subject found the square");
}

#[test]
fn a_session_without_a_generator_keeps_the_usual_status() {
    assert_eq!(super::job_status("layer.removeBackground", &json!({"layer": 1, "method": "classic"})), None);
    assert_eq!(super::job_status("paint.remove", &json!({"damage": [0, 0, 1, 1], "method": "classic"})), None);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn the_installed_finder_names_the_address_it_could_not_reach() {
    let err = super::GeneratorModels.subject_mask("http://127.0.0.1:9", b"\x89PNG", &|| false).unwrap_err();
    assert!(err.contains("127.0.0.1:9") && err.contains("does not answer"), "{err}");
}

/// Paints what the mask covers green, or fails with `error`.
struct Remover {
    error: Option<&'static str>,
}

impl ImageModels for Remover {
    fn remove_object(&self, _address: &str, picture: &[u8], mask: &[u8], _cancelled: &dyn Fn() -> bool) -> Result<Vec<u8>, String> {
        if let Some(error) = self.error {
            return Err(error.into());
        }
        let picture = decode_png(picture, MAX_PICTURE_PIXELS)?;
        let mask = decode_png(mask, MAX_PICTURE_PIXELS)?;
        let rgb: Vec<u8> = picture
            .pixels
            .chunks_exact(4)
            .zip(mask.pixels.chunks_exact(4))
            .flat_map(|(p, m)| if m[0] > 128 { [0, 200, 0] } else { [p[0], p[1], p[2]] })
            .collect();
        encode_png(picture.width, picture.height, 3, &rgb)
    }
}

/// A Remove stroke over a red dot with `mode`, run as a background job until it ends.
fn remove_stroke(models: Remover, mode: &str) -> Box<PhotocraftApp> {
    let ctx = egui::Context::default();
    let mut app = PhotocraftApp::new(photocraft_engine::Session::new(), crate::Services::default());
    app.run("file.new", json!({"width": 100, "height": 60})).unwrap();
    app.run("paint.pencil", json!({"points": [[50, 30]], "size": 12, "color": "#dc1e1e"})).unwrap();
    app.session.image_models = Some(Arc::new(models));
    app.background_jobs = true;
    app.run("paint.remove", json!({"points": [[40, 30], [60, 30]], "size": 16, "mode": mode})).unwrap();
    let started = std::time::Instant::now();
    while app.session.has_jobs() {
        assert!(started.elapsed() < std::time::Duration::from_secs(30), "the removal did not end");
        crate::jobs_ui::tick(&mut app, &ctx);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    app
}

#[test]
fn the_status_line_says_which_fill_the_remove_tool_used() {
    let app = remove_stroke(Remover { error: None }, "generative");
    assert_eq!(app.ui.status, "Remove: the image generator filled the area");
    let app = remove_stroke(Remover { error: Some("The image generator at http://127.0.0.1:9 does not answer.") }, "auto");
    assert!(app.ui.status.starts_with("Remove used the built-in fill: The image generator at http://127.0.0.1:9"), "{}", app.ui.status);
    let app = remove_stroke(Remover { error: None }, "classic");
    assert_eq!(app.ui.status, "Remove", "Generative AI off keeps the usual status");
}

/// Against the image generator at the preference's address (by default the local panel): `PHOTOCRAFT_LIVE_PHOTO` is a
/// PNG. Remove Background, then a Generative AI removal across the middle of the photo, each with its time.
#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "needs a running image generator"]
fn live_generator_round_trip() {
    let Ok(photo) = std::env::var("PHOTOCRAFT_LIVE_PHOTO") else { return };
    let picture = decode_png(&std::fs::read(photo).unwrap(), MAX_PICTURE_PIXELS).unwrap();
    let (w, h) = (picture.width, picture.height);
    let mut app = PhotocraftApp::new(photocraft_engine::Session::new(), crate::Services::default());
    app.run("file.new", json!({"width": w, "height": h})).unwrap();
    app.session
        .edit("photo", |doc, _| {
            let bg = doc.layers[0].surface_mut().unwrap();
            let n = bg.channels();
            let data: Vec<f32> =
                picture.pixels.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2], 255][..n].iter().map(|v| f32::from(*v) / 255.0).collect::<Vec<_>>()).collect();
            bg.write_region(Rect::new(0, 0, w as i32, h as i32), &data);
            Ok(())
        })
        .unwrap();
    super::install(&mut app);
    let started = std::time::Instant::now();
    let reply = app.run("layer.removeBackground", json!({})).unwrap();
    eprintln!("Remove Background {w}x{h}: {:.1} s, {reply}", started.elapsed().as_secs_f64());
    assert_eq!(reply["method"], "generator", "{reply}");
    app.run("edit.undo", json!({})).unwrap();
    let (cx, cy) = (f64::from(w) / 2.0, f64::from(h) / 2.0);
    let started = std::time::Instant::now();
    let reply = app.run("paint.remove", json!({"points": [[cx - 60.0, cy], [cx + 60.0, cy]], "size": 60, "mode": "generative"})).unwrap();
    eprintln!("Remove tool, Generative AI on: {:.1} s, {reply}", started.elapsed().as_secs_f64());
    assert_eq!(reply["method"], "generator", "{reply}");
}
