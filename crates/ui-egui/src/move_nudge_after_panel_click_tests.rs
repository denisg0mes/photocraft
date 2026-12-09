//! With the Move tool, the arrows nudge the layer after a click on its row in the Layers panel or on its document's tab,
//! as in Photoshop: neither click takes the keys from the canvas (the rows would walk the layers and the tab strip the
//! documents).

use egui::accesskit::Role;
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use photocraft_doc::LayerId;
use serde_json::json;

use crate::PhotocraftApp;
use crate::layers_panel_nodes::{click, layer_id, name_point};

type H = Harness<'static, Box<PhotocraftApp>>;

fn left_edge(h: &H, doc: usize, layer: LayerId) -> i32 {
    let st = &h.state().session.documents()[doc];
    st.doc.layer(layer).unwrap().surface().unwrap().content_bounds().x0
}

fn press(h: &mut H, mods: Modifiers) {
    h.key_press_modifiers(mods, Key::ArrowRight);
    h.run_steps(3);
}

/// Presses → and then ⇧→ and returns how far each moved `layer` of document `doc`.
fn nudges(h: &mut H, doc: usize, layer: LayerId) -> (i32, i32) {
    let start = left_edge(h, doc, layer);
    press(h, Modifiers::NONE);
    let after_one = left_edge(h, doc, layer);
    press(h, Modifiers::SHIFT);
    (after_one - start, left_edge(h, doc, layer) - after_one)
}

#[test]
fn arrows_nudge_the_layer_after_a_click_on_its_layers_row() {
    let mut h = crate::nudge_bundle_tests::harness();
    let layer = layer_id(h.state(), "Layer 1");
    let at = name_point(&h, "Layer 1");
    click(&mut h, at, Modifiers::NONE);
    assert_eq!(h.state().session.active().unwrap().active_layer, Some(layer), "the click keeps the layer selected");
    assert_eq!(nudges(&mut h, 0, layer), (1, 10), "→ moves the layer 1 px and ⇧→ 10 px");
    assert_eq!(h.state().session.active().unwrap().active_layer, Some(layer), "the arrows do not walk the rows");
}

#[test]
fn arrows_nudge_the_layer_after_a_click_on_its_document_tab() {
    let mut h = crate::nudge_bundle_tests::harness();
    let layer = layer_id(h.state(), "Layer 1");
    for (id, params) in [
        ("file.new", json!({"width": 200, "height": 200})),
        ("layer.new.layer", json!({})),
        ("select.rect", json!({"x": 40, "y": 40, "width": 20, "height": 20})),
        ("edit.fill", json!({"color": "#ff0000"})),
        ("select.deselect", json!({})),
    ] {
        h.state_mut().run(id, params).unwrap();
    }
    h.run_steps(4);
    let other = layer_id(h.state(), "Layer 1");
    let first_tab = h
        .query_all_by_role(Role::Tab)
        .filter(|n| n.accesskit_node().label().is_some_and(|label| label.starts_with("Untitled")))
        .map(|n| n.rect())
        .min_by(|a, b| a.left().total_cmp(&b.left()))
        .expect("the first document's tab");
    click(&mut h, first_tab.center(), Modifiers::NONE);
    assert_eq!(h.state().session.active_index(), Some(0), "the click shows the first document");
    let untouched = left_edge(&h, 1, other);
    assert_eq!(nudges(&mut h, 0, layer), (1, 10), "→ moves the shown document's layer 1 px and ⇧→ 10 px");
    assert_eq!(h.state().session.active_index(), Some(0), "the arrows do not switch documents");
    assert_eq!(left_edge(&h, 1, other), untouched, "the other document's layer stays");
}
