//! Remove Background with a subject finder on the session (the desktop app's image generator): the model's mask
//! becomes the layer mask on the layer's own pixel grid in one history step, and Select Subject takes over, saying
//! why, when the model can't answer.

use std::sync::{Arc, Mutex};

use super::*;
use crate::crop_layer_cmds::{MAX_PICTURE_PIXELS, Rgba8, decode_png, encode_png};

const W: u32 = 120;
const H: u32 = 80;

/// The square the fake finder calls the subject, in document pixels.
const SUBJECT: [i32; 4] = [30, 20, 70, 60];

fn in_subject(x: i32, y: i32) -> bool {
    (SUBJECT[0]..SUBJECT[2]).contains(&x) && (SUBJECT[1]..SUBJECT[3]).contains(&y)
}

/// A red square ([`SUBJECT`]) on a blue Background at `depth`.
fn document(depth: u32) -> Session {
    document_with(W, H, SUBJECT, depth)
}

/// A red `subject` (x0, y0, x1, y1) on a blue `w × h` Background at `depth`.
fn document_with(w: u32, h: u32, subject: [i32; 4], depth: u32) -> Session {
    let mut s = crate::session();
    s.execute("file.new", json!({"width": w, "height": h, "depth": depth})).unwrap();
    s.edit("paint", |doc, _| {
        let bg = doc.layers[0].surface_mut().unwrap();
        let n = bg.channels();
        let mut data = Vec::with_capacity((w * h) as usize * n);
        for y in 0..h as i32 {
            for x in 0..w as i32 {
                let red = (subject[0]..subject[2]).contains(&x) && (subject[1]..subject[3]).contains(&y);
                let c = if red { [0.9, 0.1, 0.1, 1.0] } else { [0.1, 0.2, 0.8, 1.0] };
                data.extend_from_slice(&c[..n]);
            }
        }
        bg.write_region(Rect::new(0, 0, w as i32, h as i32), &data);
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
    /// Like a real model: the picture is looked at squeezed into `side × side` and the answer, at the picture's size,
    /// is that look scaled back up, so its edge is soft over one of the look's pixels.
    Model {
        side: u32,
    },
    Nothing,
    Unreachable,
}

struct FakeFinder {
    answer: Answer,
    /// Questions from this one on (counting from 0) go unanswered.
    unreachable_from: usize,
    asked: Mutex<Vec<(String, u32, u32)>>,
}

impl FakeFinder {
    fn new(answer: Answer) -> Arc<Self> {
        Self::unreachable_from(answer, usize::MAX)
    }

    fn unreachable_from(answer: Answer, question: usize) -> Arc<Self> {
        Arc::new(FakeFinder { answer, unreachable_from: question, asked: Mutex::new(Vec::new()) })
    }
}

fn is_red(px: &[u8]) -> bool {
    px[0] > 128 && px[2] < 128
}

/// The answer of [`Answer::Model`] for `sent`.
fn model_answer(sent: &Rgba8, side: u32) -> Vec<u8> {
    let (w, h) = (sent.width as usize, sent.height as usize);
    let side = side as usize;
    let centre = |i: usize, of: usize| (((i as f64 + 0.5) * of as f64 / side as f64) as usize).min(of - 1);
    let look: Vec<f64> = (0..side * side).map(|i| f64::from(u8::from(is_red(&sent.pixels[(centre(i / side, h) * w + centre(i % side, w)) * 4..])))).collect();
    let axis = |i: usize, of: usize| {
        let s = ((i as f64 + 0.5) * side as f64 / of as f64 - 0.5).clamp(0.0, (side - 1) as f64);
        let i0 = s.floor() as usize;
        (i0, (i0 + 1).min(side - 1), s - i0 as f64)
    };
    let mut px = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        let (y0, y1, ty) = axis(y, h);
        for x in 0..w {
            let (x0, x1, tx) = axis(x, w);
            let row = |r: usize| look[r * side + x0] * (1.0 - tx) + look[r * side + x1] * tx;
            let a = row(y0) * (1.0 - ty) + row(y1) * ty;
            px.extend_from_slice(&[0, 0, 0, (a * 255.0).round() as u8]);
        }
    }
    encode_png(sent.width, sent.height, 4, &px).unwrap()
}

impl ImageModels for FakeFinder {
    fn subject_mask(&self, address: &str, picture: &[u8], _cancelled: &dyn Fn() -> bool) -> std::result::Result<Vec<u8>, String> {
        let sent = decode_png(picture, MAX_PICTURE_PIXELS)?;
        let question = {
            let mut asked = self.asked.lock().unwrap();
            asked.push((address.to_string(), sent.width, sent.height));
            asked.len() - 1
        };
        if question >= self.unreachable_from {
            return Err("the image generator at http://127.0.0.1:9 does not answer".into());
        }
        let shrink = match self.answer {
            Answer::Unreachable => return Err("the image generator at http://127.0.0.1:9 does not answer".into()),
            Answer::Nothing => 1,
            Answer::Mask { shrink } => shrink,
            Answer::Model { side } => return Ok(model_answer(&sent, side)),
        };
        let (w, h) = (sent.width / shrink, sent.height / shrink);
        let mut px = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let at = (((y * shrink) * sent.width + x * shrink) * 4) as usize;
                let red = is_red(&sent.pixels[at..]);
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
        assert_eq!(asked[0], ("http://127.0.0.1:3002".to_string(), W, H), "the whole layer goes at its own size, to the preference's address");
        assert!(asked.iter().all(|(address, _, _)| address == "http://127.0.0.1:3002"), "{asked:?}");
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

/// How many pixels of row `y` between `from` and `to` are neither subject nor background.
fn soft_pixels(s: &Session, y: i32, from: i32, to: i32) -> usize {
    (from..to).filter(|&x| (0.1..0.9).contains(&coverage(s, x, y))).count()
}

#[test]
fn a_small_subject_is_looked_at_again_closer_and_its_edge_comes_back_crisp() {
    let (w, h) = (480, 320);
    let subject = [200, 130, 280, 190];
    let side = 32;
    let mut s = document_with(w, h, subject, 8);
    let finder = FakeFinder::new(Answer::Model { side });
    s.image_models = Some(finder.clone());
    assert_eq!(s.execute(CMD, json!({})).unwrap()["method"], "generator");
    let asked = finder.asked.lock().unwrap().clone();
    assert_eq!(asked.len(), 2, "a second, closer look: {asked:?}");
    assert_eq!((asked[0].1, asked[0].2), (w, h));
    let (cw, ch) = (asked[1].1 as i32, asked[1].2 as i32);
    assert!(cw > subject[2] - subject[0] && ch > subject[3] - subject[1] && cw < w as i32 / 2, "the subject with a margin: {cw} x {ch}");
    let one_look_pixel = (w / side) as usize;
    let y = (subject[1] + subject[3]) / 2;
    let soft = soft_pixels(&s, y, subject[0] - 30, subject[0] + 30);
    assert!(soft * 2 < one_look_pixel, "the edge is soft over {soft} px, a whole-picture look's pixel is {one_look_pixel}");
    let near = one_look_pixel as i32 / 3;
    assert!(coverage(&s, subject[0] - near, y) < 0.5 && coverage(&s, subject[0] + near, y) > 0.5, "the edge is within {near} px of the subject's");
    assert!(coverage(&s, 10, 10) < 0.01 && coverage(&s, 240, 160) > 0.99);
}

#[test]
fn a_subject_that_fills_the_picture_is_looked_at_once() {
    let mut s = document_with(W, H, [4, 4, W as i32 - 4, H as i32 - 4], 8);
    let finder = FakeFinder::new(Answer::Model { side: 32 });
    s.image_models = Some(finder.clone());
    assert_eq!(s.execute(CMD, json!({})).unwrap()["method"], "generator");
    assert_eq!(finder.asked.lock().unwrap().len(), 1);
}

#[test]
fn when_the_closer_look_fails_the_first_answer_stands() {
    let mut s = document(8);
    let finder = FakeFinder::unreachable_from(Answer::Mask { shrink: 1 }, 1);
    s.image_models = Some(finder.clone());
    let reply = s.execute(CMD, json!({})).unwrap();
    assert_eq!(reply["method"], "generator", "{reply}");
    assert_eq!(finder.asked.lock().unwrap().len(), 2);
    assert!(coverage(&s, 50, 40) > 0.99 && coverage(&s, 0, 0) < 0.01);
}
