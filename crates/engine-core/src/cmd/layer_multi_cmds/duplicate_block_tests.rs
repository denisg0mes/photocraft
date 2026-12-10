//! Duplicating several selected layers puts every copy in one block directly above the topmost
//! selected original, in the originals' order, whatever lies between the originals and whichever
//! group holds each one; the copies become the selection, and the whole copy is one undo step.

use photocraft_doc::{Document, Layer, LayerId};
use serde_json::json;

use crate::Session;

fn names(layers: &[Layer]) -> Vec<String> {
    layers.iter().map(|l| l.name.clone()).collect()
}

fn doc(s: &Session) -> &Document {
    &s.active().unwrap().doc
}

fn children(s: &Session, group: LayerId) -> Vec<String> {
    names(doc(s).layer(group).unwrap().children().unwrap())
}

fn select(s: &mut Session, ids: &[LayerId]) {
    s.execute("layer.select", json!({"layer": ids[0].0})).unwrap();
    for id in &ids[1..] {
        s.execute("layer.select", json!({"layer": id.0, "mode": "add"})).unwrap();
    }
}

fn selected_names(s: &Session) -> Vec<String> {
    let st = s.active().unwrap();
    let mut out: Vec<String> = st.selected_layers().iter().map(|id| st.doc.layer(*id).unwrap().name.clone()).collect();
    out.sort();
    out
}

fn ids(value: &serde_json::Value) -> Vec<LayerId> {
    value["layers"].as_array().unwrap().iter().map(|v| LayerId(v.as_u64().unwrap())).collect()
}

/// Bottom to top: Background, A, X, B, Y, C, Z, each a pixel layer of its own.
fn interleaved() -> (Session, [LayerId; 6]) {
    let mut s = crate::session();
    s.execute("file.new", json!({"width": 16, "height": 16, "background": "white"})).unwrap();
    let ids = ["A", "X", "B", "Y", "C", "Z"].map(|name| LayerId(s.execute("layer.new.layer", json!({"name": name})).unwrap()["layer"].as_u64().unwrap()));
    (s, ids)
}

fn copies_land_as_one_block_above_the_topmost(command: &str, label: &str) {
    let (mut s, [a, x, b, y, c, _z]) = interleaved();
    // Picked in an order of their own, with unselected layers between them: neither the click
    // order nor the gaps change where the copies go.
    select(&mut s, &[c, a, b]);
    let before = doc(&s).clone();
    let steps = s.active().unwrap().history.past_len();
    let r = s.execute(command, json!({})).unwrap();
    assert_eq!(ids(&r).len(), 3, "{command}: one copy per selected layer");
    assert_eq!(
        names(&doc(&s).layers),
        ["Background", "A", "X", "B", "Y", "C", "A copy", "B copy", "C copy", "Z"],
        "{command}: the copies are one block right above C, in the originals' order"
    );
    for id in [a, x, b, y, c] {
        assert_eq!(doc(&s).layer(id), before.layer(id), "{command}: the original stays as it was");
    }
    assert_eq!(selected_names(&s), ["A copy", "B copy", "C copy"], "{command}: the copies become the selection");
    let active = s.active().unwrap().active_layer.and_then(|id| doc(&s).layer(id)).map(|l| l.name.clone());
    assert_eq!(active.as_deref(), Some("B copy"), "{command}: the active original's copy is active");
    assert_eq!(s.active().unwrap().history.past_len(), steps + 1, "{command}: one undo step");
    assert_eq!(s.active().unwrap().history.entries().last().map(String::as_str), Some(label));
    assert!(s.undo());
    assert_eq!(*doc(&s), before, "{command}: one undo takes every copy away");
}

#[test]
fn duplicating_separated_layers_stacks_the_copies_above_the_topmost_original() {
    copies_land_as_one_block_above_the_topmost("layer.duplicate", "Duplicate Layer");
}

#[test]
fn layer_via_copy_of_separated_layers_stacks_the_copies_above_the_topmost_original() {
    copies_land_as_one_block_above_the_topmost("layer.new.layerViaCopy", "Layer Via Copy");
}

/// Bottom to top: Background, A, Low{B, X}, Y, High{C, W}. The selection is A, B and C: one at the
/// root and one in each group.
#[test]
fn copies_from_different_groups_join_the_topmost_originals_group() {
    let mut s = crate::session();
    s.execute("file.new", json!({"width": 16, "height": 16, "background": "white"})).unwrap();
    let (a, b, c, low, high) = s
        .edit("Fixture layers", |doc, active| {
            let format = doc.pixel_format();
            let layer = |name: &str| Layer::raster(name, format);
            let (a, b, c) = (layer("A"), layer("B"), layer("C"));
            let ids = (a.id, b.id, c.id);
            let low = Layer::group("Low", vec![b, layer("X")]);
            let high = Layer::group("High", vec![c, layer("W")]);
            let groups = (low.id, high.id);
            doc.layers.extend([a, low, layer("Y"), high]);
            *active = Some(ids.2);
            Ok((ids.0, ids.1, ids.2, groups.0, groups.1))
        })
        .unwrap();
    select(&mut s, &[a, b, c]);
    let r = s.execute("layer.duplicate", json!({})).unwrap();
    assert_eq!(ids(&r).len(), 3);
    assert_eq!(names(&doc(&s).layers), ["Background", "A", "Low", "Y", "High"], "nothing is copied to the root");
    assert_eq!(children(&s, low), ["B", "X"], "B's copy leaves its group");
    assert_eq!(children(&s, high), ["C", "A copy", "B copy", "C copy", "W"], "the copies sit right above C, in C's group");
    assert_eq!(selected_names(&s), ["A copy", "B copy", "C copy"]);
}

/// An artboard in the selection keeps its own copy beside it, and the other selected layers still
/// get one block above the topmost of them rather than a copy above each.
#[test]
fn layers_selected_with_an_artboard_still_stack_as_one_block() {
    let mut s = crate::session();
    s.execute("file.new", json!({"width": 200, "height": 200})).unwrap();
    let board = LayerId(s.execute("layer.new.artboard", json!({"rect": [10, 10, 40, 40]})).unwrap()["layer"].as_u64().unwrap());
    let [a, b] = s
        .edit("Fixture layers", |doc, _| {
            let format = doc.pixel_format();
            let (a, b) = (Layer::raster("A", format), Layer::raster("B", format));
            let ids = [a.id, b.id];
            doc.layers.extend([a, Layer::raster("X", format), b]);
            Ok(ids)
        })
        .unwrap();
    s.execute("layer.renameLayer", json!({"layer": board.0, "name": "Board"})).unwrap();
    select(&mut s, &[board, a, b]);
    let r = s.execute("layer.duplicate", json!({})).unwrap();
    assert_eq!(ids(&r).len(), 3);
    let stack = names(&doc(&s).layers);
    let from_board = stack.iter().position(|n| n == "Board").unwrap();
    assert_eq!(stack[from_board..], ["Board", "Board copy", "A", "X", "B", "A copy", "B copy"]);
    assert_ne!(
        doc(&s).layer(ids(&r)[0]).and_then(|l| l.artboard()).map(|a| a.rect),
        doc(&s).layer(board).and_then(|l| l.artboard()).map(|a| a.rect),
        "the board's copy goes beside it"
    );
    assert_eq!(selected_names(&s), ["A copy", "B copy", "Board copy"]);
}

/// A selected group and a selected layer inside it: the group is copied once, with its contents,
/// and the layer is not copied a second time on its own.
#[test]
fn a_selected_group_and_its_selected_child_are_copied_once() {
    let mut s = crate::session();
    s.execute("file.new", json!({"width": 16, "height": 16, "background": "white"})).unwrap();
    let (group, child, other) = s
        .edit("Fixture layers", |doc, active| {
            let format = doc.pixel_format();
            let child = Layer::raster("Child", format);
            let child_id = child.id;
            let group = Layer::group("Group", vec![child, Layer::raster("Sibling", format)]);
            let other = Layer::raster("Other", format);
            let ids = (group.id, child_id, other.id);
            doc.layers.extend([group, Layer::raster("Between", format), other]);
            *active = Some(ids.2);
            Ok(ids)
        })
        .unwrap();
    select(&mut s, &[group, child, other]);
    let r = s.execute("layer.duplicate", json!({})).unwrap();
    assert_eq!(ids(&r).len(), 2, "the group and Other; the child goes with its group");
    assert_eq!(names(&doc(&s).layers), ["Background", "Group", "Between", "Other", "Group copy", "Other copy"]);
    let copy = ids(&r)[0];
    assert_eq!(children(&s, copy), children(&s, group), "the group's copy holds copies of its layers, no more");
    assert_eq!(children(&s, group), ["Child", "Sibling"], "the original group is untouched");
    assert_eq!(selected_names(&s), ["Group copy", "Other copy"]);
}
