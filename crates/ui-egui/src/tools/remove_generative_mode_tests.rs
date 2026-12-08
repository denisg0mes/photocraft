//! The Remove tool's Mode in our build (Photoshop's Auto / Generative AI on / Generative AI off): the options bar
//! shows it after the brushed-area pair, Auto by default and after Reset Tool, and a stroke sends it to
//! `paint.remove`, so Generative AI on fills the stroke with the image models' picture.

use std::sync::Arc;

use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use photocraft_engine::crop_layer_cmds::{MAX_PICTURE_PIXELS, decode_png, encode_png};
use photocraft_engine::image_models::ImageModels;
use serde_json::json;

use crate::PhotocraftApp;
use crate::canvas::{ToolEvent, tool_event};
use crate::state::Tool;

/// Paints what the mask covers green.
struct Green;

impl ImageModels for Green {
    fn remove_object(&self, _address: &str, picture: &[u8], mask: &[u8], _cancelled: &dyn Fn() -> bool) -> Result<Vec<u8>, String> {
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

fn app() -> Box<PhotocraftApp> {
    let mut app = PhotocraftApp::new(photocraft_engine::Session::new(), crate::Services::default());
    app.run("file.new", json!({"width": 100, "height": 60})).unwrap();
    app.run("paint.pencil", json!({"points": [[50, 30]], "size": 12, "color": "#dc1e1e"})).unwrap();
    app.session.image_models = Some(Arc::new(Green));
    app.ui.tool = Tool::Remove;
    crate::paint_mouse::sync_tool_brush(&mut app);
    app.run("tools.setBrush", json!({"brush": {"size": 16.0, "hardness": 1.0}})).unwrap();
    app
}

fn stroke(app: &mut PhotocraftApp) {
    let none = egui::Modifiers::NONE;
    tool_event(app, ToolEvent::Down { x: 40.0, y: 30.0, pressure: 1.0 }, none);
    tool_event(app, ToolEvent::Move { x: 50.0, y: 30.0, pressure: 1.0 }, none);
    tool_event(app, ToolEvent::Up { x: 60.0, y: 30.0 }, none);
}

fn centre(app: &PhotocraftApp) -> [f32; 4] {
    let st = app.session.active().unwrap();
    st.active_layer.and_then(|id| st.doc.layer(id)).unwrap().surface().unwrap().rgba(50, 30)
}

#[test]
fn auto_is_the_default_and_reset_tool_brings_it_back() {
    let mut app = app();
    assert_eq!(app.ui.tool_options.remove_mode, "auto");
    app.ui.tool_options.remove_mode = "classic".into();
    let ctx = app.ctx().clone();
    crate::menus::invoke(&mut app, &ctx, crate::tools::tool_reset::RESET, json!({})).unwrap();
    assert_eq!(app.ui.tool_options.remove_mode, "auto");
}

#[test]
fn generative_ai_on_fills_the_stroke_with_the_models_picture() {
    let mut app = app();
    app.ui.tool_options.remove_mode = "generative".into();
    stroke(&mut app);
    let c = centre(&app);
    assert!(c[1] > 0.7 && c[0] < 0.1, "the stroke holds the models' fill: {c:?}");
}

#[test]
fn generative_ai_off_fills_the_stroke_from_its_surroundings() {
    let mut app = app();
    app.ui.tool_options.remove_mode = "classic".into();
    stroke(&mut app);
    let c = centre(&app);
    assert!(c[0] > 0.9 && c[1] > 0.9, "the red dot is filled from the white around it: {c:?}");
}

#[test]
fn the_options_bar_shows_the_mode() {
    let mut app = PhotocraftApp::new(photocraft_engine::Session::new(), crate::Services::default());
    app.run("file.new", json!({"width": 100, "height": 60})).unwrap();
    app.ui.tool = Tool::Remove;
    let mut h = Harness::builder().with_context(app.ctx().clone()).with_size(vec2(1800.0, 300.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut Box<PhotocraftApp>| {
            if !ui.ctx().fonts(|f| f.families().contains(&egui::FontFamily::Name("medium".into()))) {
                return;
            }
            crate::panels::options_bar(app, ui);
        },
        app,
    );
    PhotocraftApp::setup_context(&h.ctx, crate::theme::AppTheme::pro());
    h.run_steps(4);
    assert!(h.query_all_by_label("Mode").next().is_some(), "a Mode control in the Remove options bar");
}
