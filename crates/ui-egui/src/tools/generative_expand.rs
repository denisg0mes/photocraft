//! Generative Expand for the Crop tool (our build only): a crop frame that reaches past the canvas sends the part of
//! the image inside the frame and the margins to the image generator (`expand-image`), which paints three variants of
//! the grown frame. They show in a panel at the canvas's right edge and step with ‹ n/m › in the task bar; Generate
//! asks for three more. Apply crops the canvas to the frame and puts the chosen variant on a new layer at the top
//! (`image.cropWithLayer`, one history step): the pixels the generator kept from the original are transparent there,
//! so the original layers show through unchanged. Cancel drops the variants and keeps the frame.
//!
//! The generation runs on a worker thread behind [`Generator`]; the app only polls it ([`tick`]), so the window never
//! waits. Every action is a shell command (`crop.generativeExpand.*`), so the control channel and agents reach what
//! the buttons do. The generator's address is Preferences › Plug-ins › Image Generator Address.

use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};

use base64::Engine as _;
use craft::behavior::kurbo::Point;
use craft::behavior::{CanvasView, IconId};
use craft::draw::ui::crop::CropEvent;
use craft::ui::buttons::{Button, IconButton, ToggleButton};
use craft::ui::contract::{Bind, Props as _, Show as _};
use craft::ui::display::{Picture, PictureSize, Progress, Shade, Text};
use craft::ui::list::{ThumbAspect, ThumbPoints, ThumbSize};
use craft::ui::runtime::env::Label;
use craft::ui::style::TypeRole;
use craft::ui::text::TextField;
use photocraft_color::{ColorMode, SampleType};
use photocraft_doc::DocId;
use photocraft_engine::crop_layer_cmds;
use serde_json::{Value, json};

use crate::PhotocraftApp;
use crate::crop_ui;
use crate::state::Tool;

pub(crate) use crate::image_generator::{DEFAULT_ADDRESS, ExpandJob, Generator, Report, Stage};

pub(crate) const GENERATE: &str = "crop.generativeExpand.generate";
pub(crate) const SELECT: &str = "crop.generativeExpand.select";
pub(crate) const NEXT: &str = "crop.generativeExpand.next";
pub(crate) const PREVIOUS: &str = "crop.generativeExpand.previous";
pub(crate) const APPLY: &str = "crop.generativeExpand.apply";
pub(crate) const CANCEL: &str = "crop.generativeExpand.cancel";
pub(crate) const FILL: &str = "crop.generativeExpand.fill";
pub(crate) const STATUS: &str = "crop.generativeExpand.status";

const PREFIX: &str = "crop.generativeExpand.";
const VARIANTS_PER_RUN: u32 = 3;
const MAX_MARGIN: i64 = 16_384;
const THUMB_SIDE: u32 = 320;
const LAYER_NAME: &str = "Generative Expand";

static TEXTURE_KEYS: AtomicU64 = AtomicU64::new(0x6e78_7061_6e64_0000);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Frame {
    pub(crate) x0: i32,
    pub(crate) y0: i32,
    pub(crate) x1: i32,
    pub(crate) y1: i32,
}

impl Frame {
    fn width(self) -> u32 {
        self.x1.abs_diff(self.x0)
    }

    fn height(self) -> u32 {
        self.y1.abs_diff(self.y0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Plan {
    doc: DocId,
    revision: u64,
    pub(crate) frame: Frame,
    pub(crate) visible: Frame,
}

impl Plan {
    pub(crate) fn margins(&self) -> [u32; 4] {
        [
            self.visible.x0.abs_diff(self.frame.x0),
            self.visible.y0.abs_diff(self.frame.y0),
            self.frame.x1.abs_diff(self.visible.x1),
            self.frame.y1.abs_diff(self.visible.y1),
        ]
    }
}

#[derive(Clone)]
pub(crate) struct Variant {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) rgba: Arc<Vec<u8>>,
    thumb: Arc<(u32, u32, Vec<u8>)>,
    key: u64,
}

impl Variant {
    fn thumb_image(&self) -> egui::ColorImage {
        let (w, h, px) = &*self.thumb;
        egui::ColorImage::from_rgba_unmultiplied([*w as usize, *h as usize], px)
    }
}

pub(crate) struct Source {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) rgb: Vec<u8>,
}

struct Running {
    plan: Plan,
    kept: Vec<Variant>,
    seed: u32,
    report: Arc<Mutex<Report>>,
    cancel: Arc<AtomicBool>,
    result: Receiver<Result<Vec<Variant>, String>>,
}

struct Ready {
    plan: Plan,
    variants: Vec<Variant>,
    chosen: usize,
    next_seed: u32,
}

#[derive(Default)]
enum Phase {
    #[default]
    Idle,
    Running(Running),
    Ready(Ready),
    Failed(Plan, String),
}

impl Phase {
    fn plan(&self) -> Option<Plan> {
        match self {
            Phase::Idle => None,
            Phase::Running(r) => Some(r.plan),
            Phase::Ready(r) => Some(r.plan),
            Phase::Failed(plan, _) => Some(*plan),
        }
    }

    fn name(&self) -> &'static str {
        match self {
            Phase::Idle => "idle",
            Phase::Running(_) => "running",
            Phase::Ready(_) => "ready",
            Phase::Failed(..) => "failed",
        }
    }
}

/// Generative Expand's state, kept at `app.generative_rt`: the options bar's switch (on by default), the task bar's
/// prompt, the generation or its variants, and the generator (`None`: the one at the preference's address).
pub(crate) struct Runtime {
    fill: bool,
    prompt_open: bool,
    prompt: String,
    phase: Phase,
    pub(crate) generator: Option<Arc<dyn Generator>>,
    preview: Option<(u64, egui::TextureHandle)>,
}

impl Default for Runtime {
    fn default() -> Self {
        Runtime { fill: true, prompt_open: false, prompt: String::new(), phase: Phase::Idle, generator: None, preview: None }
    }
}

/// What Generative Expand would send for the Crop tool's frame now, or why it can't: the frame must be unturned,
/// reach past the canvas, overlap the image, and the document be 8- or 16-bit RGB. The frame is rounded as
/// `crop_ui`'s commit rounds it, so the variants cover exactly the canvas the crop makes.
pub(crate) fn plan(app: &PhotocraftApp) -> Result<Plan, String> {
    if app.ui.tool != Tool::Crop {
        return Err("Generative Expand works with the Crop tool".into());
    }
    let frame = crop_ui::frame(app).ok_or("Draw a crop frame first")?;
    if frame.angle != 0.0 {
        return Err("Generative Expand needs a crop frame that is not turned".into());
    }
    let st = app.session.active().ok_or("Open a document first")?;
    if st.doc.mode != ColorMode::Rgb || st.doc.depth == SampleType::F32 {
        return Err("Generative Expand works on 8- and 16-bit RGB documents".into());
    }
    let rect = frame.rect;
    let x0 = rect.x0.round() as i64;
    let y0 = rect.y0.round() as i64;
    let x1 = x0 + rect.width().round().max(1.0) as i64;
    let y1 = y0 + rect.height().round().max(1.0) as i64;
    let (w, h) = (i64::from(st.doc.size.width), i64::from(st.doc.size.height));
    if x0 >= 0 && y0 >= 0 && x1 <= w && y1 <= h {
        return Err("The crop frame does not reach past the canvas".into());
    }
    let (vx0, vy0, vx1, vy1) = (x0.max(0), y0.max(0), x1.min(w), y1.min(h));
    if vx0 >= vx1 || vy0 >= vy1 {
        return Err("The crop frame must overlap the image".into());
    }
    if [vx0 - x0, vy0 - y0, x1 - vx1, y1 - vy1].into_iter().any(|m| m > MAX_MARGIN) {
        return Err(format!("Generative Expand adds at most {MAX_MARGIN} pixels on a side"));
    }
    let side = |v: i64| i32::try_from(v).map_err(|_| "The crop frame is outside the coordinate range".to_string());
    Ok(Plan {
        doc: st.doc.id,
        revision: st.revision,
        frame: Frame { x0: side(x0)?, y0: side(y0)?, x1: side(x1)?, y1: side(y1)? },
        visible: Frame { x0: side(vx0)?, y0: side(vy0)?, x1: side(vx1)?, y1: side(vy1)? },
    })
}

fn source(app: &PhotocraftApp, plan: &Plan) -> Result<Source, String> {
    let st = app.session.active().ok_or("Open a document first")?;
    let v = plan.visible;
    let (width, height) = (v.width(), v.height());
    if u64::from(width) * u64::from(height) > photocraft_compose::MAX_RENDER_PIXELS {
        return Err("The image is too large to send to the generator".into());
    }
    let buffer = photocraft_compose::render(&st.doc, photocraft_geom::Rect::new(v.x0, v.y0, v.x1, v.y1));
    if buffer.px.len() as u64 != u64::from(width) * u64::from(height) {
        return Err("The image could not be flattened for the generator".into());
    }
    let to_byte = |c: f32, a: f32| ((c.clamp(0.0, 1.0) * a + (1.0 - a)) * 255.0).round() as u8;
    let rgb = buffer.px.iter().flat_map(|&[r, g, b, a]| {
        let a = a.clamp(0.0, 1.0);
        [to_byte(r, a), to_byte(g, a), to_byte(b, a)]
    });
    Ok(Source { width, height, rgb: rgb.collect() })
}

fn resized(pixels: &[u8], from: (u32, u32), to: (u32, u32)) -> Vec<u8> {
    let (fw, fh) = (from.0 as usize, from.1 as usize);
    let (tw, th) = (to.0 as usize, to.1 as usize);
    let mut out = vec![0u8; tw * th * 4];
    let sx = fw as f64 / tw as f64;
    let sy = fh as f64 / th as f64;
    for y in 0..th {
        let fy = ((y as f64 + 0.5) * sy - 0.5).clamp(0.0, (fh - 1) as f64);
        let (y0, ty) = (fy.floor() as usize, fy.fract());
        let y1 = (y0 + 1).min(fh - 1);
        for x in 0..tw {
            let fx = ((x as f64 + 0.5) * sx - 0.5).clamp(0.0, (fw - 1) as f64);
            let (x0, tx) = (fx.floor() as usize, fx.fract());
            let x1 = (x0 + 1).min(fw - 1);
            for c in 0..4 {
                let at = |xx: usize, yy: usize| f64::from(pixels[(yy * fw + xx) * 4 + c]);
                let top = at(x0, y0) * (1.0 - tx) + at(x1, y0) * tx;
                let bottom = at(x0, y1) * (1.0 - tx) + at(x1, y1) * tx;
                out[(y * tw + x) * 4 + c] = (top * (1.0 - ty) + bottom * ty).round() as u8;
            }
        }
    }
    out
}

fn thumbnail(pixels: &[u8], width: u32, height: u32) -> (u32, u32, Vec<u8>) {
    let scale = (f64::from(THUMB_SIDE) / f64::from(width.max(height))).min(1.0);
    let tw = ((f64::from(width) * scale).round() as u32).max(1);
    let th = ((f64::from(height) * scale).round() as u32).max(1);
    (tw, th, resized(pixels, (width, height), (tw, th)))
}

/// One variant from the generator's picture: scaled to the frame when it came at another size, its thumbnail made
/// from the whole picture, and every pixel equal to the one sent made transparent, so the layer holds only what the
/// generator painted (the new margins and its blend into the original).
pub(crate) fn variant_of(bytes: &[u8], plan: &Plan, source: &Source) -> Result<Variant, String> {
    let (fw, fh) = (plan.frame.width(), plan.frame.height());
    let picture = crop_layer_cmds::decode_png(bytes, crop_layer_cmds::MAX_PICTURE_PIXELS)
        .map_err(|e| format!("The generator sent a picture PhotoCraft can't read: {e}"))?;
    let full = if (picture.width, picture.height) == (fw, fh) { picture.pixels } else { resized(&picture.pixels, (picture.width, picture.height), (fw, fh)) };
    let thumb = thumbnail(&full, fw, fh);
    let mut rgba = full;
    let [left, top, _, _] = plan.margins();
    let (sw, fw) = (source.width as usize, fw as usize);
    for y in 0..source.height as usize {
        for x in 0..sw {
            let s = (y * sw + x) * 3;
            let d = ((y + top as usize) * fw + x + left as usize) * 4;
            if rgba[d..d + 3] == source.rgb[s..s + 3] {
                rgba[d + 3] = 0;
            }
        }
    }
    Ok(Variant { width: plan.frame.width(), height: fh, rgba: Arc::new(rgba), thumb: Arc::new(thumb), key: TEXTURE_KEYS.fetch_add(1, Ordering::Relaxed) })
}

fn fresh_seed() -> u32 {
    let nanos = web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos() ^ (d.as_secs() as u32));
    nanos % 1_000_000_000
}

#[cfg(not(target_arch = "wasm32"))]
fn default_generator(app: &PhotocraftApp) -> Result<Arc<dyn Generator>, String> {
    let address = app.session.prefs().plug_ins.image_generator_address.trim().to_string();
    let address = if address.is_empty() { DEFAULT_ADDRESS.to_string() } else { address };
    Ok(Arc::new(crate::image_generator::ImageGenerator::new(&address)))
}

#[cfg(target_arch = "wasm32")]
fn default_generator(_app: &PhotocraftApp) -> Result<Arc<dyn Generator>, String> {
    Err("Generative Expand is not available in the browser".into())
}

#[cfg(not(target_arch = "wasm32"))]
fn spawn(work: impl FnOnce() + Send + 'static) -> Result<(), String> {
    std::thread::Builder::new().name("generative-expand".into()).spawn(work).map(|_| ()).map_err(|e| format!("Generative Expand could not start: {e}"))
}

#[cfg(target_arch = "wasm32")]
fn spawn(work: impl FnOnce() + Send + 'static) -> Result<(), String> {
    work();
    Ok(())
}

fn generate(app: &mut PhotocraftApp, params: &Value) -> Result<Value, String> {
    let plan = plan(app)?;
    if let Some(prompt) = params.get("prompt") {
        app.generative_rt.prompt = prompt.as_str().ok_or("`prompt` must be a string")?.to_string();
    }
    let (kept, seed) = match &app.generative_rt.phase {
        Phase::Running(_) => return Err("Generative Expand is already generating".into()),
        Phase::Ready(r) if r.plan == plan => (r.variants.clone(), r.next_seed),
        _ => (Vec::new(), fresh_seed()),
    };
    let generator = match &app.generative_rt.generator {
        Some(generator) => generator.clone(),
        None => default_generator(app)?,
    };
    let source = source(app, &plan)?;
    let [left, top, right, bottom] = plan.margins();
    let prompt = app.generative_rt.prompt.trim().to_string();
    let report = Arc::new(Mutex::new(Report { stage: Stage::Connecting, fraction: None }));
    let cancel = Arc::new(AtomicBool::new(false));
    let (send, result) = std::sync::mpsc::channel();
    let (report_in, cancel_in, ctx) = (report.clone(), cancel.clone(), app.ctx().clone());
    spawn(move || {
        let work = || -> Result<Vec<Variant>, String> {
            let source_png = crop_layer_cmds::encode_png(source.width, source.height, 3, &source.rgb)?;
            let job = ExpandJob { source_png, left, top, right, bottom, prompt, variants: VARIANTS_PER_RUN, seed };
            let tell = |r: Report| {
                *report_in.lock().unwrap_or_else(PoisonError::into_inner) = r;
                ctx.request_repaint();
            };
            let outputs = generator.expand(&job, &tell, &|| cancel_in.load(Ordering::Relaxed))?;
            outputs.iter().map(|bytes| variant_of(bytes, &plan, &source)).collect()
        };
        let _ = send.send(work());
        ctx.request_repaint();
    })?;
    app.generative_rt.prompt_open = false;
    app.generative_rt.phase = Phase::Running(Running { plan, kept, seed, report, cancel, result });
    Ok(json!({"status": "generating", "margins": [left, top, right, bottom]}))
}

fn cancel(app: &mut PhotocraftApp) -> Value {
    let rt = &mut app.generative_rt;
    rt.phase = match std::mem::take(&mut rt.phase) {
        Phase::Running(r) => {
            r.cancel.store(true, Ordering::Relaxed);
            if r.kept.is_empty() { Phase::Idle } else { Phase::Ready(Ready { chosen: r.kept.len() - 1, plan: r.plan, variants: r.kept, next_seed: r.seed }) }
        }
        _ => Phase::Idle,
    };
    rt.prompt_open = false;
    json!({"phase": rt.phase.name()})
}

fn choose(app: &mut PhotocraftApp, pick: impl FnOnce(usize, usize) -> Option<usize>) -> Result<Value, String> {
    let Phase::Ready(ready) = &mut app.generative_rt.phase else { return Err("No variants to choose from: generate first".into()) };
    let chosen = pick(ready.chosen, ready.variants.len()).filter(|&i| i < ready.variants.len()).ok_or("There is no such variant")?;
    ready.chosen = chosen;
    Ok(json!({"chosen": chosen, "variants": ready.variants.len()}))
}

fn apply(app: &mut PhotocraftApp) -> Result<Value, String> {
    let (variant, wanted) = match &app.generative_rt.phase {
        Phase::Ready(r) => (r.variants[r.chosen].clone(), r.plan),
        _ => return Err("No variant to apply: generate first".into()),
    };
    if plan(app).ok() != Some(wanted) {
        cancel(app);
        return Err("The crop frame or the image changed since the variants were made: generate again".into());
    }
    let png = crop_layer_cmds::encode_png(variant.width, variant.height, 4, &variant.rgba)?;
    let document = crop_ui::document(app).ok_or("Open a document first")?;
    let (settings, units) = (crop_ui::settings(app), crop_ui::units(app));
    let Some(CropEvent::Apply(commit)) = app.canvas_tools.crop.tool.apply(&settings, &document, &units) else {
        return Err("The crop frame could not be applied".into());
    };
    if commit.target.is_some() {
        app.canvas_tools.crop.tool.applied(false);
        return Err("Generative Expand can't resample: clear the crop's W x H x Resolution first".into());
    }
    let f = wanted.frame;
    let params = json!({
        "x": f.x0, "y": f.y0, "width": f.width(), "height": f.height(),
        "image": base64::engine::general_purpose::STANDARD.encode(png), "imageX": f.x0, "imageY": f.y0,
        "deleteCroppedPixels": commit.delete_pixels, "name": LAYER_NAME,
    });
    let result = app.run(crop_layer_cmds::ID, params);
    app.canvas_tools.crop.tool.applied(result.is_ok());
    let reply = result?;
    if let Some(view) = app.session.active_index().and_then(|i| app.ui.views.get_mut(i)) {
        view.place(craft::ui::canvas::ViewCommands::FitOnScreen);
    }
    app.generative_rt.phase = Phase::Idle;
    app.generative_rt.prompt_open = false;
    Ok(reply)
}

fn status(app: &PhotocraftApp) -> Value {
    let rt = &app.generative_rt;
    let available = plan(app);
    let mut out = json!({
        "phase": rt.phase.name(), "fill": rt.fill, "prompt": rt.prompt,
        "available": available.is_ok(), "reason": available.err(),
    });
    match &rt.phase {
        Phase::Running(r) => {
            let report = *r.report.lock().unwrap_or_else(PoisonError::into_inner);
            out["stage"] = json!(report.stage.label());
            out["progress"] = json!(report.fraction);
            out["variants"] = json!(r.kept.len());
        }
        Phase::Ready(r) => {
            out["variants"] = json!(r.variants.len());
            out["chosen"] = json!(r.chosen);
            out["size"] = json!([r.plan.frame.width(), r.plan.frame.height()]);
        }
        Phase::Failed(_, message) => out["error"] = json!(message),
        Phase::Idle => {}
    }
    out
}

pub(crate) fn invoke(app: &mut PhotocraftApp, id: &str, params: &Value) -> Option<Result<Value, String>> {
    if !id.starts_with(PREFIX) {
        return None;
    }
    Some(match id {
        GENERATE => generate(app, params),
        SELECT => {
            let index = params.get("index").and_then(Value::as_u64).map(|i| usize::try_from(i).unwrap_or(usize::MAX));
            match index {
                Some(index) => choose(app, |_, _| Some(index)),
                None => Err("`index` must be a variant number from 0".into()),
            }
        }
        NEXT => choose(app, |chosen, _| chosen.checked_add(1)),
        PREVIOUS => choose(app, |chosen, _| chosen.checked_sub(1)),
        APPLY => apply(app),
        CANCEL => Ok(cancel(app)),
        FILL => match params.get("on").and_then(Value::as_bool) {
            Some(on) => {
                app.generative_rt.fill = on;
                Ok(json!({"fill": on}))
            }
            None => Err("`on` must be true or false".into()),
        },
        STATUS => Ok(status(app)),
        _ => return None,
    })
}

/// Once per pass: takes a finished generation, and drops the generation or its variants when the frame, the document
/// or the tool they were made for changed.
pub(crate) fn tick(app: &mut PhotocraftApp) {
    if let Phase::Running(running) = &app.generative_rt.phase {
        match running.result.try_recv() {
            Err(TryRecvError::Empty) => app.ctx().request_repaint_after(std::time::Duration::from_millis(250)),
            outcome => {
                let Phase::Running(r) = std::mem::take(&mut app.generative_rt.phase) else { return };
                app.generative_rt.phase = match outcome {
                    Ok(Ok(new)) if !new.is_empty() => {
                        let chosen = r.kept.len();
                        let mut variants = r.kept;
                        variants.extend(new);
                        Phase::Ready(Ready { plan: r.plan, variants, chosen, next_seed: r.seed.wrapping_add(VARIANTS_PER_RUN) })
                    }
                    Ok(Ok(_)) => Phase::Failed(r.plan, "The image generator sent no variants".into()),
                    Ok(Err(message)) => Phase::Failed(r.plan, message),
                    Err(_) => Phase::Failed(r.plan, "Generative Expand stopped unexpectedly".into()),
                };
                if let Phase::Failed(_, message) = &app.generative_rt.phase {
                    let message = message.clone();
                    crate::notices::error(app, message);
                }
            }
        }
    }
    if let Some(wanted) = app.generative_rt.phase.plan()
        && plan(app).ok() != Some(wanted)
    {
        cancel(app);
    }
}

fn label(text: &str) -> Label {
    Label::from(text.to_string())
}

fn run(app: &mut PhotocraftApp, ctx: &egui::Context, id: &str, params: Value) {
    if let Err(message) = crate::menus::invoke(app, ctx, id, params) {
        crate::notices::error(app, message);
    }
}

pub(crate) fn options(app: &mut PhotocraftApp, ui: &mut egui::Ui) {
    let on = app.generative_rt.fill;
    let toggle = ToggleButton::new(label(tl!("Generative Expand")), Bind::given(on)).icon(IconId::new("sparkles")).show(ui);
    if toggle.events.committed().is_some() {
        let ctx = ui.ctx().clone();
        run(app, &ctx, FILL, json!({"on": !on}));
    }
}

fn prompt_and_generate(app: &mut PhotocraftApp, ui: &mut egui::Ui, ctx: &egui::Context) {
    TextField::new(label(tl!("Prompt")), Bind::bound(&mut app.generative_rt.prompt))
        .placeholder(label(tl!("Describe what to add (optional)")))
        .width_chars(28)
        .show(ui);
    if Button::new(label(tl!("Generate"))).show(ui).clicked() {
        let prompt = app.generative_rt.prompt.clone();
        run(app, ctx, GENERATE, json!({"prompt": prompt}));
    }
}

pub(crate) fn task_bar(app: &mut PhotocraftApp, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    match &app.generative_rt.phase {
        Phase::Running(r) => {
            let report = *r.report.lock().unwrap_or_else(PoisonError::into_inner);
            let bar = match report.fraction {
                Some(fraction) => Progress::new(fraction),
                None => Progress::indeterminate(),
            };
            bar.label(tl!("Generative Expand").to_owned()).show(ui);
            Text::new(tl!(report.stage.label()).to_owned()).shade(Shade::Muted).show(ui);
            return;
        }
        Phase::Ready(r) => {
            let (chosen, count) = (r.chosen, r.variants.len());
            if IconButton::new(IconId::new("chevron_left")).label(label(tl!("Previous Variant"))).enabled(chosen > 0).show(ui).clicked() {
                run(app, &ctx, PREVIOUS, json!({}));
            }
            Text::new(format!("{}/{}", chosen + 1, count)).show(ui);
            if IconButton::new(IconId::new("chevron_right")).label(label(tl!("Next Variant"))).enabled(chosen + 1 < count).show(ui).clicked() {
                run(app, &ctx, NEXT, json!({}));
            }
            prompt_and_generate(app, ui, &ctx);
            return;
        }
        Phase::Idle | Phase::Failed(..) => {}
    }
    // The offer shows once a drag of the frame or the image ends: the bar keeps its size, and so its place, while the
    // drag runs (#20809).
    if !app.generative_rt.fill || app.canvas_tools.crop.tool.dragging() || plan(app).is_err() {
        return;
    }
    if app.generative_rt.prompt_open {
        prompt_and_generate(app, ui, &ctx);
    } else if Button::new(label(tl!("Generative Expand"))).icon(IconId::new("sparkles")).show(ui).clicked() {
        app.generative_rt.prompt_open = true;
    }
}

/// While it generates or has variants, Generative Expand takes the task bar's commit buttons: one Cancel (stop the
/// generation, or drop the variants) and Apply in place of the crop's Cancel and Done.
pub(crate) fn owns_commit(app: &PhotocraftApp) -> bool {
    matches!(app.generative_rt.phase, Phase::Running(_) | Phase::Ready(_))
}

/// The task bar's Cancel and Apply while [`owns_commit`]; Apply is greyed until variants arrive.
pub(crate) fn commit_buttons(app: &mut PhotocraftApp, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    let ready = matches!(app.generative_rt.phase, Phase::Ready(_));
    if Button::new(label(tl!("Cancel"))).show(ui).clicked() {
        run(app, &ctx, CANCEL, json!({}));
    }
    if Button::new(label(tl!("Apply"))).enabled(ready).show(ui).clicked() {
        run(app, &ctx, APPLY, json!({}));
    }
}

pub(crate) fn variants_panel(app: &mut PhotocraftApp, ui: &mut egui::Ui, area: egui::Rect) {
    let Phase::Ready(ready) = &app.generative_rt.phase else { return };
    let (chosen, count) = (ready.chosen, ready.variants.len());
    let variants = ready.variants.clone();
    let spacing = ui.spacing().item_spacing.y;
    let at = egui::pos2(area.max.x - 2.0 * spacing, area.min.y + 2.0 * spacing);
    let mut picked = None;
    let panel = egui::Area::new(egui::Id::unique("generative-expand-variants")).order(egui::Order::Foreground).pivot(egui::Align2::RIGHT_TOP).fixed_pos(at);
    panel.show(ui.ctx(), |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            Text::new(tl!("Variants").to_owned()).role(TypeRole::BodyStrong).show(ui);
            for (index, variant) in variants.iter().enumerate() {
                let image = || variant.thumb_image();
                let name = format!("{} {} / {count}", tl!("Variant"), index + 1);
                let aspect = ThumbAspect::from_ratio(variant.width as f32 / variant.height.max(1) as f32);
                let shown = Picture::new(name, variant.key, &image)
                    .aspect(aspect)
                    .extent(PictureSize::Thumb(ThumbSize::Custom(ThumbPoints::new(ThumbPoints::MAX))))
                    .show(ui);
                let click = ui.interact(shown.rect, egui::Id::unique(("generative-expand-variant", variant.key)), egui::Sense::click());
                if index == chosen {
                    ui.painter().rect_stroke(shown.rect.expand(2.0), 2.0, ui.visuals().selection.stroke, egui::StrokeKind::Outside);
                }
                if click.clicked() {
                    picked = Some(index);
                }
            }
        });
    });
    if let Some(index) = picked {
        let ctx = ui.ctx().clone();
        run(app, &ctx, SELECT, json!({"index": index}));
    }
}

/// The variant the canvas shows over the frame and where: the chosen one while the variants are ready.
pub(crate) fn previewed(app: &PhotocraftApp) -> Option<(&Variant, Frame)> {
    match &app.generative_rt.phase {
        Phase::Ready(r) => r.variants.get(r.chosen).map(|v| (v, r.plan.frame)),
        _ => None,
    }
}

/// The chosen variant drawn over the frame on the canvas ([`previewed`]), so the user sees what Apply will add: a
/// picture only, the document and its history stay as they are until Apply. Its pixels the generator kept from the
/// original are transparent, so the image shows through there. The texture is made once per variant, scaled down
/// when it is larger than the GPU takes.
pub(crate) fn preview(app: &mut PhotocraftApp, ctx: &egui::Context, view: &CanvasView) -> Vec<egui::Shape> {
    let Some((variant, frame)) = previewed(app).map(|(v, f)| (v.clone(), f)) else {
        app.generative_rt.preview = None;
        return Vec::new();
    };
    if app.generative_rt.preview.as_ref().map(|(key, _)| *key) != Some(variant.key) {
        let max_side = (ctx.input(|i| i.max_texture_side) as u32).clamp(256, 8192);
        let image = preview_image(&variant, max_side);
        app.generative_rt.preview = Some((variant.key, ctx.load_texture("generative-expand-preview", image, egui::TextureOptions::LINEAR)));
    }
    let Some((_, texture)) = &app.generative_rt.preview else { return Vec::new() };
    let mut mesh = egui::Mesh::with_texture(texture.id());
    let corners = [(frame.x0, frame.y0, 0.0, 0.0), (frame.x1, frame.y0, 1.0, 0.0), (frame.x1, frame.y1, 1.0, 1.0), (frame.x0, frame.y1, 0.0, 1.0)];
    for (x, y, u, v) in corners {
        let pos = view.to_screen(Point::new(f64::from(x), f64::from(y)));
        mesh.vertices.push(egui::epaint::Vertex { pos, uv: egui::pos2(u, v), color: egui::Color32::WHITE });
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    vec![egui::Shape::mesh(mesh)]
}

fn preview_image(variant: &Variant, max_side: u32) -> egui::ColorImage {
    let (w, h) = (variant.width, variant.height);
    let scale = (f64::from(max_side) / f64::from(w.max(h))).min(1.0);
    if scale >= 1.0 {
        return egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &variant.rgba);
    }
    let (tw, th) = (((f64::from(w) * scale).round() as u32).max(1), ((f64::from(h) * scale).round() as u32).max(1));
    egui::ColorImage::from_rgba_unmultiplied([tw as usize, th as usize], &resized(&variant.rgba, (w, h), (tw, th)))
}

pub(crate) fn bar_key(app: &PhotocraftApp) -> bool {
    app.generative_rt.fill
}

pub(crate) fn canvas_key(app: &PhotocraftApp) -> u64 {
    let rt = &app.generative_rt;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (rt.fill, rt.prompt_open, rt.phase.name(), rt.phase.plan()).hash(&mut hasher);
    match &rt.phase {
        Phase::Running(r) => {
            let report = *r.report.lock().unwrap_or_else(PoisonError::into_inner);
            (report.stage, report.fraction.map(|f| (f * 100.0).round() as u32)).hash(&mut hasher);
        }
        Phase::Ready(r) => (r.variants.len(), r.chosen).hash(&mut hasher),
        Phase::Failed(_, message) => message.hash(&mut hasher),
        Phase::Idle => {}
    }
    hasher.finish()
}

pub(crate) fn available_while_cropping(id: &str) -> bool {
    id.starts_with(PREFIX) || id == crop_layer_cmds::ID
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod close_key_tests;
