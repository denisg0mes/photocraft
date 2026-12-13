//! After a Layers panel action changes the layers (the selected rows dropped on New Layer duplicate them), the list's
//! keyboard lead moves to the new active layer's row with the selection. Left on the row it was on, an original that
//! is no longer selected keeps the lead's look beside the selected copies.

use egui::Modifiers;
use egui::accesskit::Role;
use egui_kittest::kittest::{NodeT, Queryable};
use photocraft_engine::Session;
use serde_json::json;

use crate::layers_panel_nodes::{H, click, harness, name_point};

/// A locked Background, "Layer 0" with pixels and a layer mask, and a Hue/Saturation adjustment layer on top.
fn document() -> Session {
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

/// The row holding the keyboard focus, by its layer's name.
fn focused_row(h: &H) -> Option<String> {
    h.query_all_by_role(Role::TreeItem).find(|n| n.accesskit_node().is_focused()).and_then(|n| n.accesskit_node().label().map(|l| l.to_string()))
}

#[test]
fn a_panel_action_moves_the_lead_to_the_new_active_row() {
    let mut h = harness(document());
    let top = name_point(&h, "Hue/Saturation 1");
    click(&mut h, top, Modifiers::NONE);
    let bottom = name_point(&h, "Background");
    click(&mut h, bottom, Modifiers::SHIFT);
    // A press on a row may leave key focus on the canvas (the app's choice); the keyboard reaches the rows either way.
    h.query_all_by_role(Role::TreeItem).find(|n| n.accesskit_node().label().as_deref() == Some("Background")).expect("the Background row").focus();
    h.try_run().unwrap();
    assert_eq!(focused_row(&h).as_deref(), Some("Background"), "the Shift-clicked row leads");
    let ctx = h.ctx.clone();
    crate::panels::layers_events::run_actions(h.state_mut(), &ctx, vec![("layer.duplicate".into(), json!({}))]);
    h.ctx.request_repaint();
    h.try_run().unwrap();
    let active = h.state().session.active().and_then(|st| st.active_layer.and_then(|id| st.doc.layer(id))).map(|l| l.name.clone());
    assert_eq!(active.as_deref(), Some("Background copy"));
    assert_eq!(focused_row(&h).as_deref(), Some("Background copy"), "the lead follows the active layer to its copy");
}
