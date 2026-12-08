//! Cmd+W closes the document whatever Generative Expand shows: the Crop tool with a frame past the canvas, the
//! offer's prompt open, and the variants ready.

use std::sync::Arc;

use craft::behavior::geometry::CropBox;
use craft::behavior::kurbo::Rect;
use egui::{Key, Modifiers};
use photocraft_doc::{Color, ColorMode, Document, SampleType, Size};
use serde_json::json;

use super::{GENERATE, Generator};
use crate::PhotocraftApp;
use crate::state::Tool;

struct Grey;

impl Generator for Grey {
    fn expand(&self, job: &super::ExpandJob, _: &dyn Fn(super::Report), _: &dyn Fn() -> bool) -> Result<Vec<Vec<u8>>, String> {
        let source = photocraft_engine::crop_layer_cmds::decode_png(&job.source_png, 1 << 24)?;
        let (w, h) = (source.width + job.left + job.right, source.height + job.top + job.bottom);
        (0..job.variants).map(|_| photocraft_engine::crop_layer_cmds::encode_png(w, h, 4, &vec![128; (w * h * 4) as usize])).collect()
    }
}

fn app() -> Box<PhotocraftApp> {
    let doc = Document::with_background("photo", Size::new(40, 20), ColorMode::Rgb, SampleType::U8, Color::WHITE);
    let mut s = photocraft_engine::Session::new();
    s.add_document(doc, None);
    let mut app = PhotocraftApp::new(s, crate::Services::default());
    app.generative_rt.generator = Some(Arc::new(Grey));
    crate::canvas::testing::frame(&mut app);
    app
}

fn crop_past_the_canvas(app: &mut PhotocraftApp) {
    app.ui.tool = Tool::Crop;
    crate::canvas::testing::frame(app);
    app.canvas_tools.crop.tool.crop_to(CropBox::new(Rect::new(-10.0, 0.0, 40.0, 20.0), 0.0));
    crate::canvas::testing::frame(app);
}

fn close_key(app: &mut PhotocraftApp) -> bool {
    crate::canvas::testing::key(app, Key::W, Modifiers::COMMAND);
    for _ in 0..5 {
        crate::canvas::testing::frame(app);
    }
    app.session.active().is_none()
}

#[test]
fn command_w_closes_with_no_tool_session() {
    let mut app = app();
    assert!(close_key(&mut app));
}

#[test]
fn command_w_closes_with_a_crop_frame_past_the_canvas() {
    let mut app = app();
    crop_past_the_canvas(&mut app);
    assert!(close_key(&mut app));
}

#[test]
fn command_w_closes_with_the_prompt_open() {
    let mut app = app();
    crop_past_the_canvas(&mut app);
    app.generative_rt.prompt_open = true;
    crate::canvas::testing::frame(&mut app);
    assert!(close_key(&mut app));
}

#[test]
fn command_w_closes_with_variants_ready() {
    let mut app = app();
    crop_past_the_canvas(&mut app);
    let ctx = app.ctx().clone();
    crate::menus::invoke(&mut app, &ctx, GENERATE, json!({})).unwrap();
    for _ in 0..200 {
        super::tick(&mut app);
        if matches!(app.generative_rt.phase, super::Phase::Ready(_)) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(matches!(app.generative_rt.phase, super::Phase::Ready(_)));
    crate::canvas::testing::frame(&mut app);
    assert!(close_key(&mut app));
}

mod native_menu {
    use std::cell::RefCell;
    use std::rc::Rc;

    use craft::menu::{Backend, CommandRef, Dispatch, Event, MenuBar, NativeMenu};
    use egui_kittest::Harness;

    use super::*;

    type Synced = Rc<RefCell<Vec<MenuBar>>>;

    struct Fake(Synced);

    impl Backend for Fake {
        fn sync(&mut self, bar: &MenuBar) {
            self.0.borrow_mut().push(bar.clone());
        }
        fn drain(&mut self) -> Vec<Event> {
            Vec::new()
        }
        fn attach(&mut self, _dispatch: Dispatch) {}
    }

    fn harness() -> (Harness<'static, Box<PhotocraftApp>>, Synced) {
        let synced = Synced::default();
        let backend = Fake(synced.clone());
        let mut h = Harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_max_steps(64).build_eframe(move |cc| {
            PhotocraftApp::setup_context(&cc.egui_ctx, Default::default());
            let mut app = PhotocraftApp::with_context(cc.egui_ctx.clone(), photocraft_engine::Session::new(), crate::Services::default());
            app.run("file.new", json!({"width": 40, "height": 20})).unwrap();
            app.sync_views();
            app.generative_rt.generator = Some(Arc::new(Grey));
            app.services.native_menu = Some(NativeMenu::new(Box::new(backend)));
            app
        });
        h.run_steps(2);
        (h, synced)
    }

    fn close_enabled(h: &mut Harness<'static, Box<PhotocraftApp>>, synced: &Synced) -> Option<bool> {
        h.run_steps(3);
        synced.borrow().last().and_then(|bar| bar.find(&CommandRef::new("file.close")).map(|item| item.enabled))
    }

    #[test]
    fn the_menu_bars_close_stays_enabled_through_generative_expand() {
        let (mut h, synced) = harness();
        assert_eq!(close_enabled(&mut h, &synced), Some(true), "no tool session");
        h.state_mut().ui.tool = Tool::Crop;
        h.run_steps(2);
        h.state_mut().canvas_tools.crop.tool.crop_to(CropBox::new(Rect::new(-10.0, 0.0, 40.0, 20.0), 0.0));
        assert_eq!(close_enabled(&mut h, &synced), Some(true), "a crop frame past the canvas");
        h.state_mut().generative_rt.prompt_open = true;
        assert_eq!(close_enabled(&mut h, &synced), Some(true), "the prompt open");
        let ctx = h.ctx.clone();
        crate::menus::invoke(h.state_mut(), &ctx, GENERATE, json!({})).unwrap();
        for _ in 0..200 {
            h.run_steps(1);
            if matches!(h.state().generative_rt.phase, super::super::Phase::Ready(_)) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(matches!(h.state().generative_rt.phase, super::super::Phase::Ready(_)));
        assert_eq!(close_enabled(&mut h, &synced), Some(true), "the variants ready");
    }
}
