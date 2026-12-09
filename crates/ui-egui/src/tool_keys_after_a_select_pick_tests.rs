//! A tool letter picks its tool right after a pick from a select (the Layers panel's Blend Mode list, an options-bar
//! list), as in Photoshop: the closed select keeps the focus but not the app's single-key shortcuts. A text field being
//! edited keeps its letters. Keys arrive as a keyboard sends them: the press and the text it types in one frame.

use egui::accesskit::Role;
use egui::{Event, Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;

use crate::PhotocraftApp;
use crate::layers_panel_nodes::click;
use crate::state::Tool;

type H = Harness<'static, Box<PhotocraftApp>>;

fn harness() -> H {
    let mut app = PhotocraftApp::new(photocraft_engine::Session::new(), crate::Services::default());
    app.run("file.new", json!({"width": 200, "height": 200})).unwrap();
    app.run("layer.new.layer", json!({})).unwrap();
    app.ui.tool = Tool::Move;
    crate::shortcut_dispatch::tests::app_harness(app)
}

fn type_key(h: &mut H, key: Key, text: &str) {
    h.input_mut().events.push(Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.input_mut().events.push(Event::Text(text.into()));
    h.step();
    h.input_mut().events.push(Event::Key { key, physical_key: Some(key), pressed: false, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(4);
}

/// The lowest select named `label`: the Layers panel's below the options bar's.
fn select(h: &H, label: &str) -> egui::Rect {
    h.query_all_by_role(Role::ComboBox)
        .filter(|n| n.accesskit_node().label().as_deref() == Some(label))
        .map(|n| n.rect())
        .max_by(|a, b| a.top().total_cmp(&b.top()))
        .unwrap_or_else(|| panic!("the {label} select"))
}

fn option(h: &H, label: &str) -> egui::Rect {
    h.query_all_by_label(label).map(|n| n.rect()).next().unwrap_or_else(|| panic!("the {label} entry"))
}

#[test]
fn b_picks_the_brush_after_a_pick_from_the_blend_mode_list() {
    let mut h = harness();
    let at = select(&h, "Blend Mode").center();
    click(&mut h, at, Modifiers::NONE);
    let at = option(&h, "Multiply").center();
    click(&mut h, at, Modifiers::NONE);
    type_key(&mut h, Key::B, "b");
    assert_eq!(h.state().ui.tool, Tool::Brush);
    type_key(&mut h, Key::M, "m");
    assert_eq!(h.state().ui.tool, Tool::RectMarquee, "M picks its tool, not Multiply in the list");
    let st = h.state().session.active().unwrap();
    assert_eq!(st.doc.layer(st.active_layer.unwrap()).unwrap().blend, photocraft_doc::BlendMode::Multiply, "the picked mode stays");
}

#[test]
fn b_picks_the_brush_after_a_pick_from_an_options_bar_list() {
    let mut h = harness();
    let at = select(&h, "Auto-Select:").center();
    click(&mut h, at, Modifiers::NONE);
    let at = option(&h, "Layer").center();
    click(&mut h, at, Modifiers::NONE);
    type_key(&mut h, Key::B, "b");
    assert_eq!(h.state().ui.tool, Tool::Brush);
}

#[test]
fn letters_typed_into_the_opacity_field_pick_no_tool() {
    let mut h = harness();
    let field = h
        .query_all_by_label("Opacity")
        .filter(|n| matches!(n.accesskit_node().role(), Role::SpinButton | Role::TextInput))
        .map(|n| n.rect())
        .max_by(|a, b| a.top().total_cmp(&b.top()))
        .expect("the Layers panel's Opacity field");
    click(&mut h, field.center(), Modifiers::NONE);
    type_key(&mut h, Key::B, "b");
    assert_eq!(h.state().ui.tool, Tool::Move);
}
