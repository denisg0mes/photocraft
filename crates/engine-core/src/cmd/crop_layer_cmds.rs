//! `image.cropWithLayer`: crops or extends the canvas to a frame, as `image.crop` does, and puts a picture the caller
//! brings on a new pixel layer at the top of the stack, in one history step. The Crop tool's Generative Expand brings
//! the picture from an image generator (`photocraft_ui_egui::generative_expand`); an agent may bring its own.
//! The PNG helpers here are the ones the app's generator client uses for its upload and the variants it gets back.

use base64::Engine as _;
use photocraft_color::{ColorMode, PixelFormat};
use photocraft_doc::Layer;
use photocraft_geom::Rect;
use photocraft_raster::Surface;
use serde_json::{Value, json};

use crate::commands::CommandSpec;
use crate::{EngineError, Result, Session};

/// The command id.
pub const ID: &str = "image.cropWithLayer";

/// The largest picture `image` may decode to, in pixels: a 16384 x 16384 frame.
pub const MAX_PICTURE_PIXELS: u64 = 1 << 28;

/// The largest side the frame may give the canvas (the `image.crop` limit).
const MAX_SIDE: i32 = 300_000;

/// Rows converted to floats at a time, so a large picture never has a whole float copy.
const BAND_ROWS: u32 = 256;

fn bad(msg: impl Into<String>) -> EngineError {
    EngineError::BadParams { cmd: ID.into(), msg: msg.into() }
}

/// A decoded picture: straight-alpha RGBA, 8 bits a channel, rows top to bottom.
pub struct Rgba8 {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// An 8-bit PNG of `pixels` (`channels` 3 for RGB, 4 for RGBA), with no colour profile: the values go as they are.
pub fn encode_png(width: u32, height: u32, channels: u8, pixels: &[u8]) -> std::result::Result<Vec<u8>, String> {
    let color = match channels {
        3 => png::ColorType::Rgb,
        4 => png::ColorType::Rgba,
        n => return Err(format!("a PNG of {n} channels is not written")),
    };
    let expected = u64::from(width) * u64::from(height) * u64::from(channels);
    if width == 0 || height == 0 || pixels.len() as u64 != expected {
        return Err(format!("{} bytes do not make a {width} x {height} picture of {channels} channels", pixels.len()));
    }
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(color);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(pixels).map_err(|e| e.to_string())?;
    writer.finish().map_err(|e| e.to_string())?;
    Ok(out)
}

/// The picture in a PNG as 8-bit RGBA (grey, palette and 16-bit files are widened or narrowed to it), refused past
/// `max_pixels` before its pixels are read.
pub fn decode_png(bytes: &[u8], max_pixels: u64) -> std::result::Result<Rgba8, String> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16 | png::Transformations::ALPHA);
    let mut reader = decoder.read_info().map_err(|e| format!("not a PNG picture: {e}"))?;
    let (width, height) = (reader.info().width, reader.info().height);
    let count = u64::from(width) * u64::from(height);
    if width == 0 || height == 0 || count > max_pixels {
        return Err(format!("a {width} x {height} picture is outside the {max_pixels} pixel limit"));
    }
    let size = reader.output_buffer_size().ok_or_else(|| format!("a {width} x {height} picture does not fit in memory"))?;
    let mut buf = Vec::new();
    buf.try_reserve_exact(size).map_err(|_| format!("a {width} x {height} picture does not fit in memory"))?;
    buf.resize(size, 0);
    let frame = reader.next_frame(&mut buf).map_err(|e| format!("the PNG picture is damaged: {e}"))?;
    buf.truncate(frame.buffer_size());
    let pixels = match frame.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::GrayscaleAlpha => buf.chunks_exact(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
        other => return Err(format!("a PNG picture decoded as {other:?} is not read")),
    };
    if pixels.len() as u64 != count * 4 {
        return Err("the PNG picture is shorter than its size".into());
    }
    Ok(Rgba8 { width, height, pixels })
}

fn int(p: &Value, key: &str) -> Result<i32> {
    crate::commands::int_i32(ID, p, key)?.ok_or_else(|| bad(format!("`{key}` is required: a whole number of pixels")))
}

fn frame(p: &Value) -> Result<Rect> {
    let (x, y, w, h) = (int(p, "x")?, int(p, "y")?, int(p, "width")?, int(p, "height")?);
    if !(1..=MAX_SIDE).contains(&w) || !(1..=MAX_SIDE).contains(&h) {
        return Err(bad(format!("`width` and `height` must be from 1 to {MAX_SIDE} pixels")));
    }
    let x1 = x.checked_add(w).ok_or_else(|| bad("`x` + `width` is outside the 32-bit coordinate range"))?;
    let y1 = y.checked_add(h).ok_or_else(|| bad("`y` + `height` is outside the 32-bit coordinate range"))?;
    Ok(Rect::new(x, y, x1, y1))
}

fn picture(p: &Value) -> Result<Rgba8> {
    let text = p.get("image").and_then(Value::as_str).ok_or_else(|| bad("`image` is required: a PNG picture as base64"))?;
    let bytes = base64::engine::general_purpose::STANDARD.decode(text.trim()).map_err(|_| bad("`image` is not valid base64"))?;
    decode_png(&bytes, MAX_PICTURE_PIXELS).map_err(bad)
}

fn surface_of(picture: &Rgba8, x: i32, y: i32) -> Result<Surface> {
    let fits = x.checked_add_unsigned(picture.width).is_some() && y.checked_add_unsigned(picture.height).is_some();
    if !fits {
        return Err(bad("`imageX`/`imageY` put the picture outside the 32-bit coordinate range"));
    }
    let mut surface = Surface::new(PixelFormat::RGBA8);
    let row_bytes = picture.width as usize * 4;
    let mut row = 0u32;
    while row < picture.height {
        let rows = BAND_ROWS.min(picture.height - row);
        let start = row as usize * row_bytes;
        let band = &picture.pixels[start..start + rows as usize * row_bytes];
        let floats: Vec<f32> = band.iter().map(|&v| f32::from(v) / 255.0).collect();
        surface.write_region(Rect::from_xywh(x, y + row as i32, picture.width, rows), &floats);
        row += rows;
    }
    surface.prune();
    Ok(surface)
}

fn run(s: &mut Session, p: &Value) -> Result<Value> {
    let doc = &s.active().ok_or(EngineError::NoDocument)?.doc;
    if doc.mode != ColorMode::Rgb {
        return Err(bad("the picture can go only on an RGB document"));
    }
    let r = frame(p)?;
    let delete = match p.get("deleteCroppedPixels") {
        None | Some(Value::Null) => true,
        Some(Value::Bool(b)) => *b,
        Some(v) => return Err(bad(format!("`deleteCroppedPixels` must be true or false, not {v}"))),
    };
    let name = match p.get("name") {
        None | Some(Value::Null) => "Generated Layer".to_string(),
        Some(Value::String(n)) if !n.trim().is_empty() => n.clone(),
        Some(v) => return Err(bad(format!("`name` must be a non-empty string, not {v}"))),
    };
    let x = crate::commands::int_i32(ID, p, "imageX")?.unwrap_or(r.x0);
    let y = crate::commands::int_i32(ID, p, "imageY")?.unwrap_or(r.y0);
    let (Some(lx), Some(ly)) = (x.checked_sub(r.x0), y.checked_sub(r.y0)) else {
        return Err(bad("`imageX`/`imageY` are outside the 32-bit coordinate range from the frame"));
    };
    let picture = picture(p)?;
    let surface = surface_of(&picture, lx, ly)?;
    let extension = s.tools.background;
    let id = s.edit(&name, |doc, active| {
        crate::image_cmds::crop_doc(doc, ID, r, delete, extension)?;
        let format = doc.pixel_format();
        let target = PixelFormat::new(format.mode, format.sample, true);
        let mut layer = Layer::raster(name.clone(), target);
        *crate::pixels_mut(&mut layer)? = if target == PixelFormat::RGBA8 { surface } else { surface.convert(target) };
        let id = layer.id;
        doc.layers.push(layer);
        doc.selection = None;
        *active = Some(id);
        Ok(id)
    })?;
    let d = s.active().ok_or(EngineError::NoDocument)?;
    Ok(json!({
        "layer": id.0, "x": r.x0, "y": r.y0, "width": r.width(), "height": r.height(),
        "documentWidth": d.doc.size.width, "documentHeight": d.doc.size.height,
    }))
}

fn has_doc(s: &Session) -> std::result::Result<(), String> {
    s.active().map(|_| ()).ok_or_else(|| "no document open".into())
}

/// The command spec.
pub fn specs() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: ID,
        label: "Crop with Layer",
        menu: &[],
        shortcut: None,
        params: r##"{"x":px,"y":px,"width":px,"height":px,"image":base64,"imageX":px,"imageY":px,"deleteCroppedPixels":bool=true,"name":str="Generated Layer"} → {layer,x,y,width,height,documentWidth,documentHeight} (crops or extends the canvas to the frame as image.crop does, then puts the PNG picture `image` on a new pixel layer at the top of the stack, its top-left corner at imageX, imageY in document pixels before the crop (default: the frame's corner); one history step named `name`; RGB documents only)"##,
        enabled: has_doc,
        run,
        journal: true,
    }]
}

#[cfg(test)]
#[path = "crop_layer_cmds_tests.rs"]
mod tests;
