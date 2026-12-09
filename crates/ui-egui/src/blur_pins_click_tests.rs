//! #21263: with a Blur Gallery dialog open, a click on the canvas outside the pins adds a pin there.

use craft::ui::patterns::form_dialogs::{FieldValue, HostedParamDialog};
use serde_json::{Value, json};

use crate::PhotocraftApp;
use crate::canvas::testing::{clear_of_dialogs, click, key, move_to, press, release, shown};

/// The pins the open dialog holds.
fn pins(app: &PhotocraftApp) -> Vec<Value> {
    match app.framework.dialogs.get::<HostedParamDialog>().and_then(|d| d.fields().get("pins").cloned()) {
        Some(FieldValue::Json(Value::Array(list))) => list,
        other => panic!("the dialog holds no pins: {other:?}"),
    }
}

/// Driven through the app's own frame, so the press passes the dialog and the canvas body as a mouse press does.
#[test]
fn a_click_on_the_canvas_adds_a_pin_where_it_lands() {
    for command in [crate::blur_pins::COMMAND, crate::blur_pins::IRIS, crate::blur_pins::SPIN] {
        let mut app = PhotocraftApp::new(photocraft_engine::Session::new(), crate::Services::default());
        app.run("file.new", json!({"width": 400, "height": 300})).unwrap();
        crate::filter_dialog::open(&mut app, command).unwrap();
        shown(&mut app);
        let before = pins(&app);
        clear_of_dialogs(&mut app, [20.0, 20.0]);
        click(&mut app, [20.0, 20.0], egui::Modifiers::NONE);
        let after = pins(&app);
        assert_eq!(after.len(), before.len() + 1, "{command}: the click added no pin");
        let added = &after[after.len() - 1];
        let (x, y) = (added["x"].as_f64().unwrap(), added["y"].as_f64().unwrap());
        assert!(x < 0.25 && y < 0.25, "{command}: the pin lands at the click, near the top left corner, not at ({x}, {y})");
    }
}

/// fc057: Iris Blur opens with the keys off its fields, so Delete removes a pin a click added; a click on a pin selects
/// it and Backspace removes it; a drag inside the selected pin's ellipse moves the pin and its ellipse and adds none.
/// The pins sit beside the canvas's left edge, clear of the dialog, which opens over the middle of the canvas.
#[test]
fn iris_blur_pins_go_with_delete_and_backspace_and_move_from_inside_the_ellipse() {
    let mut app = PhotocraftApp::new(photocraft_engine::Session::new(), crate::Services::default());
    app.run("file.new", json!({"width": 400, "height": 300})).unwrap();
    crate::filter_dialog::open(&mut app, crate::blur_pins::IRIS).unwrap();
    shown(&mut app);
    assert_eq!(pins(&app).len(), 1, "the dialog opens with one pin, in the middle (200, 150), its ellipse 105 by 75 px");
    clear_of_dialogs(&mut app, [200.0, 150.0]);

    // Below the ellipse: a new pin, selected; Delete removes it.
    click(&mut app, [200.0, 270.0], egui::Modifiers::NONE);
    assert_eq!(pins(&app).len(), 2, "the click outside the ellipse adds a pin");
    key(&mut app, egui::Key::Delete, egui::Modifiers::NONE);
    assert_eq!(pins(&app).len(), 1, "Delete removes the new pin");

    // Another one, then a click on the first pin and Backspace: the first goes and the new one stays.
    click(&mut app, [200.0, 270.0], egui::Modifiers::NONE);
    click(&mut app, [200.0, 150.0], egui::Modifiers::NONE);
    assert_eq!(pins(&app).len(), 2, "the click on a pin adds none");
    key(&mut app, egui::Key::Backspace, egui::Modifiers::NONE);
    let left = pins(&app);
    assert_eq!(left.len(), 1, "Backspace removes the pin clicked");
    assert!((left[0]["y"].as_f64().unwrap() - 0.9).abs() < 0.01, "the pin below stays: {left:?}");

    // A drag inside its ellipse, away from its dot, ring and handles, moves it by the drag.
    press(&mut app, [270.0, 270.0], egui::Modifiers::NONE);
    move_to(&mut app, [285.0, 260.0], egui::Modifiers::NONE);
    move_to(&mut app, [300.0, 250.0], egui::Modifiers::NONE);
    release(&mut app, [300.0, 250.0], egui::Modifiers::NONE);
    let moved = pins(&app);
    assert_eq!(moved.len(), 1, "the drag inside the ellipse adds no pin");
    let (x, y) = (moved[0]["x"].as_f64().unwrap(), moved[0]["y"].as_f64().unwrap());
    assert!((x - 230.0 / 400.0).abs() < 0.01 && (y - 250.0 / 300.0).abs() < 0.01, "the pin moved by the drag, to ({x}, {y})");

    // P turns the preview off and on, as Photoshop's P does, and picks no tool under the dialog.
    let previewing = |app: &PhotocraftApp| app.framework.dialogs.get::<HostedParamDialog>().is_some_and(HostedParamDialog::is_previewing);
    let before = previewing(&app);
    key(&mut app, egui::Key::P, egui::Modifiers::NONE);
    assert_ne!(previewing(&app), before, "P toggles the preview");
    key(&mut app, egui::Key::P, egui::Modifiers::NONE);
    assert_eq!(previewing(&app), before, "P again toggles it back");
    assert_eq!(pins(&app).len(), 1, "the dialog is still open with its pin");
}
