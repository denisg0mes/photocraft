//! Remove Background with a subject finder on the session (the desktop app's image generator): the model's mask
//! becomes the layer mask on the layer's own pixel grid in one history step, and Select Subject takes over, saying
//! why, when the model can't answer.

use std::sync::{Arc, Mutex};

use super::*;
use crate::crop_layer_cmds::{MAX_PICTURE_PIXELS, decode_png, encode_png};

const W: u32 = 120;
const H: u32 = 80;

/// The square the fake finder calls the subject, in document pixels.
const SUBJECT: [i32; 4] = [30, 20, 70, 60];

fn in_subject(x: i32, y: i32) -> bool {
    (SUBJECT[0]..SUBJECT[2]).contains(&x) && (SUBJECT[1]..SUBJECT[3]).contains(&y)
}

/// A red square ([`SUBJECT`]) on a blue Background at `depth`.
fn document(depth: u32) -> Session {
    let mut s = crate::session();
    s.execute("file.new", json!({"width": W, "height": H, "depth": depth})).unwrap();
    s.edit("paint", |doc, _| {
        let bg = doc.layers[0].surface_mut().unwrap();
        let n = bg.channels();
        let mut data = Vec::with_capacity((W * H) as usize * n);
        for y in 0..H as i32 {
            for x in 0..W as i32 {
                let c = if in_subject(x, y) { [0.9, 0.1, 0.1, 1.0] } else { [0.1, 0.2, 0.8, 1.0] };
                data.extend_from_slice(&c[..n]);
            }
        }
        bg.write_region(Rect::new(0, 0, W as i32, H as i32), &data);
        Ok(())
    })
    .unwrap();
    s
}

/// What the fake finder answers.
enum Answer {
    /// The subject of the picture it was sent, as alpha, at `1 / shrink` of the picture's size.
    Mask {
        shrink: u32,
    },
    Nothing,
    Unreachable,
}

struct FakeFinder {
    answer: Answer,
    asked: Mutex<Vec<(String, u32, u32)>>,
}

impl FakeFinder {
    fn new(answer: Answer) -> Arc<Self> {
        Arc::new(FakeFinder { answer, asked: Mutex::new(Vec::new()) })
    }
}

impl ImageModels for FakeFinder {
    fn subject_mask(&self, address: &str, picture: &[u8], _cancelled: &dyn Fn() -> bool) -> std::result::Result<Vec<u8>, String> {
        let sent = decode_png(picture, MAX_PICTURE_PIXELS)?;
        self.asked.lock().unwrap().push((address.to_string(), sent.width, sent.height));
        let shrink = match self.answer {
            Answer::Unreachable => return Err("the image generator at http://127.0.0.1:9 does not answer".into()),
            Answer::Nothing => 1,
            Answer::Mask { shrink } => shrink,
        };
        let (w, h) = (sent.width / shrink, sent.height / shrink);
        let mut px = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let at = (((y * shrink) * sent.width + x * shrink) * 4) as usize;
                let red = sent.pixels[at] > 128 && sent.pixels[at + 2] < 128;
                let alpha = if red && !matches!(self.answer, Answer::Nothing) { 255 } else { 0 };
                px.extend_from_slice(&[0, 0, 0, alpha]);
            }
        }
        encode_png(w, h, 4, &px)
    }
}

fn active(s: &Session) -> LayerId {
    s.active().unwrap().active_layer.unwrap()
}

fn coverage(s: &Session, x: i32, y: i32) -> f32 {
    s.active().unwrap().doc.layer(active(s)).unwrap().mask.as_ref().map_or(0.0, |m| m.value(x, y))
}

#[test]
fn the_finders_mask_becomes_the_layer_mask_in_one_step() {
    for depth in [8, 16, 32] {
        let mut s = document(depth);
        let finder = FakeFinder::new(Answer::Mask { shrink: 1 });
        s.image_models = Some(finder.clone());
        let steps = s.active().unwrap().history.past_len();
        let reply = s.execute(CMD, json!({})).unwrap();
        assert_eq!(reply["method"], "generator", "depth {depth}: {reply}");
        assert!(reply.get("generatorError").is_none());
        assert_eq!(s.active().unwrap().history.past_len(), steps + 1, "depth {depth}: one history step");
        assert_eq!(s.active().unwrap().history.undo_label(), Some("Remove Background"));
        for (x, y) in [(30, 20), (69, 59), (50, 40)] {
            assert!(coverage(&s, x, y) > 0.99, "depth {depth}: ({x}, {y}) is the subject");
        }
        for (x, y) in [(29, 20), (70, 40), (50, 60), (0, 0)] {
            assert!(coverage(&s, x, y) < 0.01, "depth {depth}: ({x}, {y}) is background");
        }
        let asked = finder.asked.lock().unwrap().clone();
        assert_eq!(asked, vec![("http://127.0.0.1:3002".to_string(), W, H)], "the whole layer goes at its own size, to the preference's address");
        s.execute("edit.undo", json!({})).unwrap();
        assert!(s.active().unwrap().doc.layer(active(&s)).unwrap().mask.is_none(), "depth {depth}: undo takes the mask away");
    }
}

#[test]
fn a_smaller_mask_is_mapped_back_onto_the_layers_pixels() {
    let mut s = document(8);
    s.image_models = Some(FakeFinder::new(Answer::Mask { shrink: 4 }));
    assert_eq!(s.execute(CMD, json!({})).unwrap()["method"], "generator");
    let (mut inside, mut outside) = ((0, 0), (0, 0));
    for y in 0..H as i32 {
        for x in 0..W as i32 {
            let c = coverage(&s, x, y);
            let near_x = (x - SUBJECT[0]).abs() <= 4 || (x - SUBJECT[2]).abs() <= 4;
            let near_y = (y - SUBJECT[1]).abs() <= 4 || (y - SUBJECT[3]).abs() <= 4;
            if near_x || near_y {
                continue;
            }
            if in_subject(x, y) {
                inside = (inside.0 + (c > 0.99) as u32, inside.1 + 1);
            } else {
                outside = (outside.0 + (c < 0.01) as u32, outside.1 + 1);
            }
        }
    }
    assert!(inside.1 > 0 && inside.0 == inside.1, "the subject is covered away from its edge: {inside:?}");
    assert!(outside.1 > 0 && outside.0 == outside.1, "the background is clear away from its edge: {outside:?}");
}

#[test]
fn an_unreachable_finder_falls_back_to_select_subject_and_says_why() {
    let mut s = document(8);
    s.image_models = Some(FakeFinder::new(Answer::Unreachable));
    let reply = s.execute(CMD, json!({})).unwrap();
    assert_eq!(reply["method"], "classic", "{reply}");
    assert!(reply["generatorError"].as_str().unwrap().contains("does not answer"), "{reply}");
    assert!(coverage(&s, 50, 40) > 0.8, "Select Subject found the square");
    assert!(coverage(&s, 2, 2) < 0.2);
}

#[test]
fn a_finder_that_sees_no_subject_finds_none() {
    let mut s = document(8);
    s.image_models = Some(FakeFinder::new(Answer::Nothing));
    let steps = s.active().unwrap().history.past_len();
    let err = s.execute(CMD, json!({})).unwrap_err().to_string();
    assert!(err.contains("no subject found"), "{err}");
    assert_eq!(s.active().unwrap().history.past_len(), steps, "the document is as it was");
}

#[test]
fn without_a_finder_the_reply_names_select_subject() {
    let mut s = document(8);
    let reply = s.execute(CMD, json!({})).unwrap();
    assert_eq!(reply["method"], "classic");
    assert!(reply.get("generatorError").is_none());
}

#[test]
fn on_a_layer_smaller_than_the_canvas_the_mask_lands_on_its_own_pixels() {
    let mut s = document(8);
    s.execute("layer.new.layer", json!({})).unwrap();
    s.edit("paint", |doc, active| {
        let id = active.unwrap();
        let surface = doc.layer_mut(id).unwrap().surface_mut().unwrap();
        let n = surface.channels();
        let paint = |surface: &mut photocraft_raster::Surface, r: Rect, c: [f32; 4]| {
            let data: Vec<f32> = (0..r.width() * r.height()).flat_map(|_| c[..n].to_vec()).collect();
            surface.write_region(r, &data);
        };
        paint(surface, Rect::new(20, 10, 100, 70), [0.1, 0.8, 0.1, 1.0]);
        paint(surface, Rect::new(41, 23, 63, 37), [0.95, 0.05, 0.05, 1.0]);
        Ok(())
    })
    .unwrap();
    let finder = FakeFinder::new(Answer::Mask { shrink: 1 });
    s.image_models = Some(finder.clone());
    assert_eq!(s.execute(CMD, json!({})).unwrap()["method"], "generator");
    let asked = finder.asked.lock().unwrap()[0].clone();
    assert_eq!((asked.1, asked.2), (80, 60), "only the layer's content bounds are sent");
    for (x, y) in [(41, 23), (62, 36), (50, 30)] {
        assert!(coverage(&s, x, y) > 0.99, "({x}, {y}) is the red object");
    }
    for (x, y) in [(40, 23), (63, 30), (50, 37), (25, 15), (5, 5)] {
        assert!(coverage(&s, x, y) < 0.01, "({x}, {y}) is not");
    }
}
