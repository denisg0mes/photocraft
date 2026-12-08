use base64::Engine as _;
use photocraft_color::{ColorMode, SampleType};
use photocraft_doc::{Color, Document, Size};
use photocraft_geom::Rect;
use serde_json::json;

use super::{ID, decode_png, encode_png};
use crate::Session;

fn session(mode: ColorMode, depth: SampleType) -> Session {
    let mut s = crate::session();
    s.add_document(Document::with_background("photo", Size::new(40, 20), mode, depth, Color::WHITE), None);
    s
}

fn picture(width: u32, height: u32, transparent_inside: Option<[u32; 4]>) -> String {
    let mut px = Vec::new();
    for y in 0..height {
        for x in 0..width {
            let inside = transparent_inside.is_some_and(|[x0, y0, x1, y1]| (x0..x1).contains(&x) && (y0..y1).contains(&y));
            px.extend_from_slice(&[200, 40, 10, if inside { 0 } else { 255 }]);
        }
    }
    base64::engine::general_purpose::STANDARD.encode(encode_png(width, height, 4, &px).unwrap())
}

#[test]
fn an_extending_frame_grows_the_canvas_and_puts_the_picture_on_a_new_top_layer() {
    for depth in [SampleType::U8, SampleType::U16] {
        let mut s = session(ColorMode::Rgb, depth);
        let before = s.active().unwrap().doc.layers[0].surface().unwrap().read_region(Rect::from_xywh(0, 0, 40, 20));
        let image = picture(60, 30, Some([10, 5, 50, 25]));
        let out = s.execute(ID, json!({"x": -10, "y": -5, "width": 60, "height": 30, "image": image, "name": "Generative Expand"})).unwrap();
        let doc = &s.active().unwrap().doc;
        assert_eq!((doc.size.width, doc.size.height), (60, 30), "{depth:?}");
        assert_eq!(out["documentWidth"], 60);
        assert_eq!(doc.layers.len(), 2, "{depth:?}: a layer over the Background");
        let top = doc.layers.last().unwrap();
        assert_eq!(top.name, "Generative Expand");
        let corner = top.surface().unwrap().read_region(Rect::from_xywh(0, 0, 1, 1));
        assert!(corner[3] > 0.99 && corner[0] > corner[1], "{depth:?}: the grown corner holds the picture: {corner:?}");
        let middle = top.surface().unwrap().read_region(Rect::from_xywh(30, 15, 1, 1));
        assert!(middle[3] < 0.01, "{depth:?}: the picture's transparent part stays transparent: {middle:?}");
        let original = doc.layers[0].surface().unwrap().read_region(Rect::from_xywh(10, 5, 40, 20));
        assert_eq!(original, before, "{depth:?}: the original pixels stay as they were");
        assert_eq!(s.active().unwrap().history.undo_label(), Some("Generative Expand"));
        s.execute("edit.undo", json!({})).unwrap();
        let doc = &s.active().unwrap().doc;
        assert_eq!((doc.size.width, doc.size.height, doc.layers.len()), (40, 20, 1), "{depth:?}: one undo step takes it all back");
    }
}

#[test]
fn a_picture_is_refused_where_it_cannot_go() {
    let image = picture(4, 4, None);
    let mut lab = session(ColorMode::Lab, SampleType::U8);
    assert!(lab.execute(ID, json!({"x": 0, "y": 0, "width": 4, "height": 4, "image": image})).is_err(), "not an RGB document");
    let mut s = session(ColorMode::Rgb, SampleType::U8);
    for params in [
        json!({"x": 0, "y": 0, "width": 4, "height": 4, "image": "not base64!"}),
        json!({"x": 0, "y": 0, "width": 4, "height": 4, "image": base64::engine::general_purpose::STANDARD.encode(b"not a png")}),
        json!({"x": 0, "y": 0, "width": 0, "height": 4, "image": image}),
        json!({"x": 0, "y": 0, "width": 4, "height": 4}),
        json!({"x": i32::MAX, "y": 0, "width": 4, "height": 4, "image": image}),
    ] {
        assert!(s.execute(ID, params.clone()).is_err(), "{params}");
    }
    let doc = &s.active().unwrap().doc;
    assert_eq!((doc.size.width, doc.layers.len()), (40, 1), "a refused picture changes nothing");
}

#[test]
fn png_round_trip_keeps_every_byte() {
    let px: Vec<u8> = (0..5 * 3 * 4).map(|i| (i * 7 % 256) as u8).collect();
    let back = decode_png(&encode_png(5, 3, 4, &px).unwrap(), 1000).unwrap();
    assert_eq!((back.width, back.height, back.pixels), (5, 3, px.clone()));
    let rgb: Vec<u8> = (0..2 * 2 * 3).map(|i| i as u8).collect();
    let back = decode_png(&encode_png(2, 2, 3, &rgb).unwrap(), 1000).unwrap();
    assert_eq!(back.pixels.chunks_exact(4).map(|p| p[3]).collect::<Vec<_>>(), vec![255; 4], "RGB gains an opaque alpha");
    assert!(decode_png(&encode_png(5, 3, 4, &px).unwrap(), 10).is_err(), "over the pixel limit");
}
