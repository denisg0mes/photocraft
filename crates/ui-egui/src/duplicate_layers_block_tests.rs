//! Duplicating several selected layers from the app, by ⌘J and by Layer › Duplicate Layers…, puts
//! the copies in one block directly above the topmost selected original, in the originals' order,
//! and selects them.

use egui::{Key, Modifiers};
use photocraft_doc::LayerId;
use serde_json::json;

use crate::PhotocraftApp;

/// Bottom to top: Background, A, X, B, Y, C, Z; A, B and C selected, B active.
fn app_with_separated_selection() -> Box<PhotocraftApp> {
    let mut app = PhotocraftApp::new(photocraft_engine::Session::new(), crate::Services::default());
    app.run("file.new", json!({"width": 16, "height": 16})).unwrap();
    let ids = ["A", "X", "B", "Y", "C", "Z"].map(|name| LayerId(app.run("layer.new.layer", json!({"name": name})).unwrap()["layer"].as_u64().unwrap()));
    let [a, _, b, _, c, _] = ids;
    app.run("layer.select", json!({"layer": c.0})).unwrap();
    for id in [a, b] {
        app.run("layer.select", json!({"layer": id.0, "mode": "add"})).unwrap();
    }
    app
}

fn stack(app: &PhotocraftApp) -> Vec<String> {
    app.session.active().unwrap().doc.layers.iter().map(|l| l.name.clone()).collect()
}

fn selected(app: &PhotocraftApp) -> Vec<String> {
    let st = app.session.active().unwrap();
    let mut out: Vec<String> = st.selected_layers().iter().map(|id| st.doc.layer(*id).unwrap().name.clone()).collect();
    out.sort();
    out
}

const BLOCK: [&str; 10] = ["Background", "A", "X", "B", "Y", "C", "A copy", "B copy", "C copy", "Z"];

#[test]
fn command_j_copies_separated_layers_as_one_block_above_the_topmost() {
    let mut app = app_with_separated_selection();
    let ctx = app.ctx().clone();
    PhotocraftApp::setup_context(&ctx, Default::default());
    let press = egui::RawInput {
        events: vec![egui::Event::Key { key: Key::J, physical_key: Some(Key::J), pressed: true, repeat: false, modifiers: Modifiers::COMMAND }],
        ..Default::default()
    };
    crate::app::framework::keys_pass(&mut app, &ctx, press, |_| {});
    crate::app::framework::keys_pass(&mut app, &ctx, egui::RawInput::default(), |_| {});
    assert_eq!(stack(&app), BLOCK);
    assert_eq!(selected(&app), ["A copy", "B copy", "C copy"]);
}

#[test]
fn duplicate_layers_menu_copies_separated_layers_as_one_block_above_the_topmost() {
    let mut app = app_with_separated_selection();
    let ctx = app.ctx().clone();
    crate::menus::invoke(&mut app, &ctx, "layer.duplicate", json!({})).unwrap();
    let dialog = crate::new_layer_ui::testing::top(&app);
    let answered = crate::dialogs::confirm(&mut app, &ctx, dialog);
    for _ in 0..2 {
        crate::dialogs::testing::show(&mut app);
    }
    answered.unwrap();
    assert_eq!(stack(&app), BLOCK);
    assert_eq!(selected(&app), ["A copy", "B copy", "C copy"]);
}
