//! The Remove tool's Generative AI mode (upstream's #12558 bar) in our build, with an image generator set in
//! Preferences › Plug-ins: Auto and Generative AI on are live and reach the generator, the processing is Device (the
//! generator runs on the user's own computers) with Cloud greyed, and a Mode an older build saved moves over.

use std::sync::Arc;

use egui::accesskit::{Role, Toggled};
use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use photocraft_engine::crop_layer_cmds::{MAX_PICTURE_PIXELS, decode_png, encode_png};
use photocraft_engine::image_models::ImageModels;
use serde_json::json;

use crate::PhotocraftApp;
use crate::canvas::{ToolEvent, tool_event};
use crate::state::{GenerativeMode, GenerativeProcessing, Tool};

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

/// Answers nothing, as a generator whose computer is off.
struct Down;

impl ImageModels for Down {
    fn remove_object(&self, _address: &str, _picture: &[u8], _mask: &[u8], _cancelled: &dyn Fn() -> bool) -> Result<Vec<u8>, String> {
        Err("The image generator does not answer".into())
    }
}

fn app(models: Arc<dyn ImageModels>, mode: GenerativeMode) -> Box<PhotocraftApp> {
    let mut app = PhotocraftApp::new(photocraft_engine::Session::new(), crate::Services::default());
    app.session.edit_prefs(|p| p.plug_ins.image_generator_address = "http://127.0.0.1:3002".into());
    app.run("file.new", json!({"width": 100, "height": 60})).unwrap();
    app.run("paint.pencil", json!({"points": [[50, 30]], "size": 12, "color": "#dc1e1e"})).unwrap();
    app.session.image_models = Some(models);
    app.ui.tool = Tool::Remove;
    app.ui.tool_options.remove_generative.mode = mode;
    crate::paint_mouse::sync_tool_brush(&mut app);
    app.run("tools.setBrush", json!({"brush": {"size": 16.0, "hardness": 1.0}})).unwrap();
    app
}

fn stroke(app: &mut PhotocraftApp) -> [f32; 4] {
    let none = egui::Modifiers::NONE;
    tool_event(app, ToolEvent::Down { x: 40.0, y: 30.0, pressure: 1.0 }, none);
    tool_event(app, ToolEvent::Move { x: 50.0, y: 30.0, pressure: 1.0 }, none);
    tool_event(app, ToolEvent::Up { x: 60.0, y: 30.0 }, none);
    let st = app.session.active().unwrap();
    st.active_layer.and_then(|id| st.doc.layer(id)).unwrap().surface().unwrap().rgba(50, 30)
}

fn green(c: [f32; 4]) -> bool {
    c[1] > 0.7 && c[0] < 0.1
}

#[test]
fn auto_and_on_fill_the_stroke_with_the_generators_picture_and_off_does_not_ask() {
    for mode in [GenerativeMode::Auto, GenerativeMode::On] {
        let c = stroke(&mut app(Arc::new(Green), mode));
        assert!(green(c), "{mode:?}: the stroke holds the generator's fill: {c:?}");
    }
    let c = stroke(&mut app(Arc::new(Green), GenerativeMode::Off));
    assert!(c[0] > 0.9 && c[1] > 0.9, "Off fills the red dot from the white around it: {c:?}");
}

#[test]
fn auto_falls_back_and_on_fails_when_the_generator_does_not_answer() {
    let mut auto = app(Arc::new(Down), GenerativeMode::Auto);
    let c = stroke(&mut auto);
    assert!(c[0] > 0.9 && c[1] > 0.9, "Auto filled with the built-in fill: {c:?}");
    let mut on = app(Arc::new(Down), GenerativeMode::On);
    let c = stroke(&mut on);
    assert!(c[0] > 0.8 && c[1] < 0.3, "On left the red dot as it was: {c:?}");
    assert!(on.ui.status_error, "On reports the failure: {}", on.ui.status);
}

#[test]
fn without_an_address_auto_and_on_fill_as_off_does() {
    let mut app = app(Arc::new(Green), GenerativeMode::On);
    app.session.edit_prefs(|p| p.plug_ins.image_generator_address.clear());
    let c = stroke(&mut app);
    assert!(c[0] > 0.9 && c[1] > 0.9, "no generator asked: {c:?}");
}

fn popup(app: Box<PhotocraftApp>, button: &str) -> Harness<'static, Box<PhotocraftApp>> {
    let mut h = Harness::builder().with_context(app.ctx().clone()).with_size(vec2(1600.0, 400.0)).with_step_dt(1.0 / 60.0).build_ui_state(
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
    h.query_all_by_label(button).find(|n| n.accesskit_node().role() == Role::Button).unwrap().click();
    h.run_steps(4);
    h
}

fn radio<'a>(h: &'a Harness<'static, Box<PhotocraftApp>>, label: &'a str) -> egui_kittest::Node<'a> {
    h.query_all_by_label(label).find(|n| n.accesskit_node().role() == Role::RadioButton).unwrap_or_else(|| panic!("no radio {label:?}"))
}

#[test]
fn with_a_generator_auto_and_on_can_be_picked_and_the_processing_is_device() {
    let mut h = popup(app(Arc::new(Green), GenerativeMode::Off), "Generative AI off");
    for label in ["Auto", "Generative AI on"] {
        assert!(!radio(&h, label).accesskit_node().is_disabled(), "{label} is live");
    }
    radio(&h, "Auto").click();
    h.run_steps(4);
    assert_eq!(h.state().ui.tool_options.remove_generative.mode, GenerativeMode::Auto);
    let cloud = radio(&h, "Cloud");
    assert!(cloud.accesskit_node().is_disabled(), "Cloud is greyed");
    let why = cloud.accesskit_node().description().unwrap_or_default().to_owned();
    assert!(why.contains("own computers"), "Cloud says why: {why:?}");
    let device = radio(&h, "Device");
    assert!(!device.accesskit_node().is_disabled() && device.accesskit_node().toggled() == Some(Toggled::True), "Device is the processing");
    assert_eq!(h.state().ui.tool_options.remove_generative.processing, GenerativeProcessing::Cloud, "showing Device writes nothing");
}

#[test]
fn a_mode_our_older_build_saved_moves_to_the_generative_mode() {
    for (old, mode) in [("auto", GenerativeMode::Auto), ("generative", GenerativeMode::On), ("classic", GenerativeMode::Off)] {
        let mut saved = json!({"remove_mode": old, "tolerance": 12.0});
        crate::tool_memory::upgrade(&mut saved);
        assert!(saved.get("remove_mode").is_none(), "{old}: the old key is gone");
        let o: crate::state::ToolOptions = serde_json::from_value(saved).unwrap();
        assert_eq!(o.remove_generative.mode, mode, "{old}");
        assert_eq!(o.tolerance, 12.0, "{old}: other options stay");
    }
}
