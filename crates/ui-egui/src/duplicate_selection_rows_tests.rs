//! After duplicating several layers picked in the Layers panel (a locked Background, a pixel layer
//! with a mask and an adjustment layer), the copies are the only rows the panel shows selected, by
//! Cmd+J, Layer › Duplicate Layers… and the rows' own menu: no original stays highlighted.

use egui::accesskit::Role;
use egui::{Key, Modifiers};
use egui_kittest::kittest::{NodeT, Queryable};
use photocraft_engine::Session;
use serde_json::json;

use crate::layers_panel_nodes::{H, click, harness, menu_item, name_point, right_click};

/// A locked Background, "Layer 0" with pixels and a layer mask, and a Hue/Saturation adjustment
/// layer (with its own mask) on top, as in the reported document.
fn reported_document() -> Session {
    let mut s = Session::new();
    s.execute("file.new", json!({"width": 64, "height": 64, "background": "white"})).unwrap();
    s.execute("layer.new.layer", json!({"name": "Layer 0"})).unwrap();
    s.execute("select.rect", json!({"x": 4, "y": 4, "width": 20, "height": 12})).unwrap();
    s.execute("edit.fill", json!({"contents": "color", "color": "#336699"})).unwrap();
    s.execute("select.deselect", json!({})).unwrap();
    s.execute("layer.layerMask.revealAll", json!({})).unwrap();
    s.execute("layer.newAdjustmentLayer.hueSaturation", json!({})).unwrap();
    s
}

fn names(h: &H, ids: &[photocraft_doc::LayerId]) -> Vec<String> {
    let st = h.state().session.active().unwrap();
    let mut out: Vec<String> = ids.iter().map(|id| st.doc.layer(*id).unwrap().name.clone()).collect();
    out.sort();
    out
}

fn engine_selection(h: &H) -> Vec<String> {
    names(h, h.state().session.active().unwrap().selected_layers())
}

fn highlighted_rows(h: &H) -> Vec<String> {
    let mut out: Vec<String> = h
        .query_all_by_role(Role::TreeItem)
        .filter(|n| n.accesskit_node().is_selected() == Some(true))
        .filter_map(|n| n.accesskit_node().label().map(|l| l.to_string()))
        .collect();
    out.sort();
    out
}

fn layer_names(h: &H) -> Vec<String> {
    h.state().session.active().unwrap().doc.layers.iter().map(|l| l.name.clone()).collect()
}

fn pick_all_three(h: &mut H) {
    let top = name_point(h, "Hue/Saturation 1");
    click(h, top, Modifiers::NONE);
    let bottom = name_point(h, "Background");
    click(h, bottom, Modifiers::SHIFT);
    assert_eq!(engine_selection(h), ["Background", "Hue/Saturation 1", "Layer 0"], "the three rows picked");
}

fn command_j(h: &mut H) {
    let m = Modifiers { command: true, mac_cmd: cfg!(target_os = "macos"), ctrl: !cfg!(target_os = "macos"), ..Default::default() };
    h.event(egui::Event::ModifiersChanged(m));
    h.event(egui::Event::Key { key: Key::J, physical_key: None, pressed: true, repeat: false, modifiers: m });
    h.event(egui::Event::Key { key: Key::J, physical_key: None, pressed: false, repeat: false, modifiers: m });
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(6);
}

const COPIES: [&str; 3] = ["Background copy", "Hue/Saturation 1 copy", "Layer 0 copy"];

#[test]
fn command_j_leaves_only_the_copies_selected() {
    let mut h = harness(reported_document());
    pick_all_three(&mut h);
    command_j(&mut h);
    assert_eq!(layer_names(&h), ["Background", "Layer 0", "Hue/Saturation 1", "Background copy", "Layer 0 copy", "Hue/Saturation 1 copy"]);
    assert_eq!(engine_selection(&h), COPIES, "the engine selects the copies");
    assert_eq!(highlighted_rows(&h), COPIES, "the panel highlights the copies alone");
}

#[test]
fn the_rows_menu_duplicate_layers_leaves_only_the_copies_selected() {
    let mut h = harness(reported_document());
    pick_all_three(&mut h);
    let on_original = name_point(&h, "Layer 0");
    right_click(&mut h, on_original);
    let item = menu_item(&h, "Duplicate Layers…").expect("the row menu offers Duplicate Layers…");
    click(&mut h, item, Modifiers::NONE);
    h.run_steps(4);
    for pressed in [true, false] {
        h.event(egui::Event::Key { key: Key::Enter, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE });
    }
    h.run_steps(8);
    assert_eq!(layer_names(&h), ["Background", "Layer 0", "Hue/Saturation 1", "Background copy", "Layer 0 copy", "Hue/Saturation 1 copy"]);
    assert_eq!(engine_selection(&h), COPIES, "the engine selects the copies");
    assert_eq!(highlighted_rows(&h), COPIES, "the panel highlights the copies alone");
}

#[test]
fn duplicate_layers_leaves_only_the_copies_selected() {
    let mut h = harness(reported_document());
    pick_all_three(&mut h);
    let ctx = h.ctx.clone();
    crate::menus::invoke(h.state_mut(), &ctx, "layer.duplicate", json!({})).unwrap();
    h.run_steps(4);
    let dialog = crate::new_layer_ui::testing::top(h.state());
    crate::dialogs::confirm(h.state_mut(), &ctx, dialog).unwrap();
    h.run_steps(6);
    assert_eq!(layer_names(&h), ["Background", "Layer 0", "Hue/Saturation 1", "Background copy", "Layer 0 copy", "Hue/Saturation 1 copy"]);
    assert_eq!(engine_selection(&h), COPIES, "the engine selects the copies");
    assert_eq!(highlighted_rows(&h), COPIES, "the panel highlights the copies alone");
}
