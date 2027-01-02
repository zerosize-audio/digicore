//! The editor without a window: every page drawn by egui headlessly, with a host stub that
//! records the parameter gestures the editor makes.

use std::sync::Mutex;

use digicore_machine::{Machine, SyncOptions, Transport};
use nih_plug::params::internals::ParamPtr;
use nih_plug::params::persist::PersistentField;
use nih_plug_egui::EguiState;
use nih_plug_egui::egui::{
    Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2, ViewportId, ViewportInfo, vec2,
};
use zerosize_ui::window::GRIP;
use zerosize_xmod::{Address, Format, Panel, Studio};

use super::*;
use crate::shared::CC_WRITE_BACK;
use crate::xmod::Seat;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Call {
    Begin(ParamPtr),
    Set(ParamPtr, f32),
    End(ParamPtr),
}

/// A host that records parameter gestures and changes nothing.
#[derive(Default)]
struct Recorder {
    calls: Mutex<Vec<Call>>,
}

impl Recorder {
    fn take(&self) -> Vec<Call> {
        std::mem::take(&mut *self.calls.lock().unwrap())
    }
}

impl GuiContext for Recorder {
    fn plugin_api(&self) -> PluginApi {
        PluginApi::Clap
    }

    fn request_resize(&self) -> bool {
        true
    }

    unsafe fn raw_begin_set_parameter(&self, param: ParamPtr) {
        self.calls.lock().unwrap().push(Call::Begin(param));
    }

    unsafe fn raw_set_parameter_normalized(&self, param: ParamPtr, normalized: f32) {
        self.calls
            .lock()
            .unwrap()
            .push(Call::Set(param, normalized));
    }

    unsafe fn raw_end_set_parameter(&self, param: ParamPtr) {
        self.calls.lock().unwrap().push(Call::End(param));
    }

    fn get_state(&self) -> PluginState {
        unimplemented!("the editor does not read the plugin state")
    }

    fn set_state(&self, _state: PluginState) {
        unimplemented!("the editor does not write the plugin state")
    }
}

fn resize(state: &Arc<EguiState>, (w, h): (u32, u32)) {
    state.set(Arc::into_inner(EguiState::from_size(w, h)).expect("unshared"));
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

/// An editor with a playing factory bank behind it, as the audio thread would leave it.
struct Editor {
    egui: egui::Context,
    gui: Gui,
    host: Recorder,
}

impl Editor {
    fn new() -> Self {
        let params = Arc::new(DigicoreParams::default());
        let (shared, _audio) = Shared::new();
        let shared = Arc::new(shared);
        let bank = digicore_bank::factory_bank(0);
        let mut machine = Machine::new(48_000.0);
        machine.set_bank(&bank.to_blob().unwrap()).unwrap();
        let mut block = vec![0.0f32; 512];
        for i in 0..100 {
            let t = Transport {
                playing: true,
                bpm: 120.0,
                ppq_pos: f64::from(i) * 512.0 / 24_000.0,
                ..Transport::default()
            };
            machine.set_transport(&t, SyncOptions::default());
            machine.process(&mut block);
        }
        machine.snapshot(&mut shared.snapshot.lock().unwrap());
        *shared.bank.write().unwrap() = bank;

        let egui = egui::Context::default();
        install_style(&egui);
        Self {
            egui,
            gui: Gui::new(EditorContext { params, shared }),
            host: Recorder::default(),
        }
    }

    fn params(&self) -> &DigicoreParams {
        &self.gui.ctx.params
    }

    fn shared(&self) -> &Shared {
        &self.gui.ctx.shared
    }

    /// The window's size, in logical points.
    fn window(&self) -> (u32, u32) {
        self.params().editor_state.size()
    }

    /// What the host does when it accepts a size.
    fn resize(&self, (w, h): (u32, u32)) {
        resize(&self.params().editor_state, (w, h));
    }

    /// The size the editor has asked for, or the window's if it has not.
    fn asked(&self) -> (u32, u32) {
        create_egui_editor(
            self.params().editor_state.clone(),
            (),
            |_, ()| {},
            |_, _, ()| {},
        )
        .unwrap()
        .size()
    }

    /// Draws one frame as `egui-baseview` runs it, on a display of `native` pixels per point: the
    /// screen is given once, from the window as it is. A size in `answer` is what the host has
    /// just agreed to, applied inside the first pass as `nih_plug_egui` does.
    fn run(
        &mut self,
        native: f32,
        mut answer: Option<(u32, u32)>,
        events: Vec<Event>,
    ) -> egui::FullOutput {
        let (w, h) = self.window();
        let screen = vec2(w as f32, h as f32) / self.egui.zoom_factor();
        let viewport = ViewportInfo {
            native_pixels_per_point: Some(native),
            ..ViewportInfo::default()
        };
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, screen)),
            viewports: std::iter::once((ViewportId::ROOT, viewport)).collect(),
            events,
            ..RawInput::default()
        };
        let setter = ParamSetter::new(&self.host);
        let gui = &mut self.gui;
        let mut output = self.egui.run_ui(input, |ui| {
            if let Some(size) = answer.take() {
                resize(&gui.ctx.params.editor_state, size);
            }
            update(ui, &setter, gui);
        });
        output.textures_delta.clear();
        output
    }

    /// Draws one frame with `events` and returns how many shapes it painted.
    fn frame(&mut self, events: Vec<Event>) -> usize {
        let output = self.run(1.0, None, events);
        let shapes = output.shapes.len();
        let meshes = self.egui.tessellate(output.shapes, output.pixels_per_point);
        assert!(!meshes.is_empty());
        shapes
    }

    /// A frame after which the host agrees to whatever size was asked for.
    fn hosted(&mut self, events: Vec<Event>) {
        self.frame(events);
        let asked = self.asked();
        self.resize(asked);
    }

    /// A position given in window points, in the egui points the window would send.
    fn at(&self, x: f32, y: f32) -> Pos2 {
        Pos2::new(x, y) / self.egui.zoom_factor()
    }

    fn key(&mut self, key: Key, pressed: bool) {
        self.frame(vec![Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]);
    }

    fn override_cc(&self, target: CcTarget, value: f32) {
        let i = CC_WRITE_BACK.iter().position(|t| *t == target).unwrap();
        self.shared().cc_overrides[i].store(value.to_bits(), Ordering::Relaxed);
    }
}

#[test]
fn every_page_draws_at_every_zoom() {
    for scale in UI_SCALES {
        let mut ed = Editor::new();
        ed.resize(scaled_size(scale));
        for page in Page::ALL {
            ed.gui.page = page;
            for _ in 0..3 {
                let shapes = ed.frame(Vec::new());
                assert!(shapes > 10, "{} at {scale}%: {shapes} shapes", page.title());
            }
        }
        assert!(
            (ed.egui.zoom_factor() - f32::from(scale) / 100.0).abs() < 1e-6,
            "zoom follows the window"
        );
    }
}

#[test]
fn pages_draw_with_an_empty_bank_and_a_busy_worker() {
    let mut ed = Editor::new();
    ed.shared().bank.write().unwrap().samples.clear();
    ed.shared().busy.store(true, Ordering::Relaxed);
    ed.shared().set_error(Some("bad.wav: not audio".into()));
    for page in Page::ALL {
        ed.gui.page = page;
        ed.frame(Vec::new());
        ed.frame(Vec::new());
    }
}

#[test]
fn drawing_alone_sets_no_parameters() {
    let mut ed = Editor::new();
    for page in Page::ALL {
        ed.gui.page = page;
        ed.frame(Vec::new());
    }
    assert_eq!(ed.host.take(), Vec::new());
}

#[test]
fn a_cc_override_is_written_to_its_parameter_as_one_gesture() {
    let mut ed = Editor::new();
    ed.override_cc(CcTarget::KnobA, 0.75);
    ed.frame(Vec::new());
    let knob = ed.params().knob_a.as_ptr();
    assert_eq!(
        ed.host.take(),
        vec![Call::Begin(knob), Call::Set(knob, 0.75), Call::End(knob)]
    );
}

#[test]
fn every_written_back_target_reaches_its_own_parameter() {
    let mut ed = Editor::new();
    for target in CC_WRITE_BACK {
        ed.override_cc(target, 0.25);
    }
    ed.frame(Vec::new());
    let p = ed.params();
    let set: Vec<ParamPtr> = ed
        .host
        .take()
        .into_iter()
        .filter_map(|c| match c {
            Call::Set(ptr, _) => Some(ptr),
            _ => None,
        })
        .collect();
    assert_eq!(
        set,
        vec![
            p.selector.as_ptr(),
            p.knob_a.as_ptr(),
            p.knob_b.as_ptr(),
            p.filter_vol.as_ptr(),
            p.output.as_ptr(),
        ]
    );
}

#[test]
fn a_selector_cc_is_snapped_to_a_position() {
    let mut ed = Editor::new();
    ed.override_cc(CcTarget::Selector, 0.5);
    ed.frame(Vec::new());
    let selector = ed.params().selector.as_ptr();
    let calls = ed.host.take();
    // 0.5 is position 5 of 8 (1 + round(3.5)), whose normalised value is 4/7.
    assert!(
        calls.iter().any(
            |c| matches!(c, Call::Set(p, v) if *p == selector && (v - 4.0 / 7.0).abs() < 1e-6)
        ),
        "{calls:?}"
    );
}

#[test]
fn a_cc_equal_to_the_parameter_is_not_written() {
    let mut ed = Editor::new();
    // Filter / Vol defaults to 0.7; the selector to position 1 (0.0), and 0.05 snaps to it.
    ed.override_cc(CcTarget::FilterVol, 0.7);
    ed.override_cc(CcTarget::Selector, 0.05);
    ed.frame(Vec::new());
    assert_eq!(ed.host.take(), Vec::new());
}

#[test]
fn pad_keys_hold_pads_while_down() {
    let mut ed = Editor::new();
    ed.key(Key::A, true);
    assert_eq!(ed.shared().gui_pads.load(Ordering::Relaxed), 0b1);
    ed.key(Key::Num8, true);
    assert_eq!(ed.shared().gui_pads.load(Ordering::Relaxed), 0b1000_0001);
    ed.key(Key::A, false);
    assert_eq!(ed.shared().gui_pads.load(Ordering::Relaxed), 0b1000_0000);
    ed.key(Key::Num8, false);
    assert_eq!(ed.shared().gui_pads.load(Ordering::Relaxed), 0);
}

#[test]
fn each_frame_moves_the_editor_heartbeat() {
    let mut ed = Editor::new();
    let before = ed.shared().editor_frame.load(Ordering::Relaxed);
    ed.frame(Vec::new());
    ed.frame(Vec::new());
    assert_eq!(ed.shared().editor_frame.load(Ordering::Relaxed), before + 2);
}

#[test]
fn a_finished_midi_learn_is_saved_to_the_cc_map() {
    let mut ed = Editor::new();
    ed.shared().learn_target.store(1, Ordering::Relaxed);
    ed.shared()
        .learned
        .store(0x1_0000 | (1 << 8) | 0x32, Ordering::Relaxed);
    ed.frame(Vec::new());
    assert_eq!(ed.params().state.read().unwrap().cc_map[1], Some(50));
    assert_eq!(ed.shared().learned.load(Ordering::Relaxed), 0);
    assert_eq!(ed.shared().learn_target.load(Ordering::Relaxed), 255);
}

#[test]
fn a_size_from_the_menu_is_saved_and_asked_for() {
    let mut ed = Editor::new();
    ed.frame(Vec::new());
    ed.gui.set_scale(150);
    assert_eq!(ed.params().state.read().unwrap().ui_scale, 150);
    assert_eq!(ed.asked(), (1920, 1440));
    let asked = ed.asked();
    ed.run(1.0, Some(asked), Vec::new());
    assert!((ed.egui.zoom_factor() - 1.5).abs() < 1e-6);
    ed.gui.set_scale(500);
    assert_eq!(ed.params().state.read().unwrap().ui_scale, 200, "clamped");
}

#[test]
fn a_saved_project_opens_at_its_scale() {
    let mut ed = Editor::new();
    ed.params().state.write().unwrap().ui_scale = 150;
    ed.gui.restore_scale();
    assert_eq!(ed.asked(), (1920, 1440));

    // A size the grip left, saved as the nearest whole percent, stays as it is.
    ed.params().state.write().unwrap().ui_scale = 113;
    ed.resize((1446, 1085));
    // Clears the earlier request, as `nih_plug_egui` does once the host has answered.
    ed.params().editor_state.set_requested_size((1446, 1085));
    ed.gui.restore_scale();
    assert_eq!(ed.asked(), (1446, 1085));
}

#[test]
fn a_host_that_refuses_a_size_is_not_asked_every_frame() {
    let mut ed = Editor::new();
    ed.params().state.write().unwrap().ui_scale = 200;
    ed.gui.restore_scale();
    assert_eq!(ed.asked(), (2560, 1920));
    // Refused: `nih_plug_egui` drops the request and the window stays.
    ed.params().editor_state.set_requested_size((1280, 960));
    for page in Page::ALL {
        ed.gui.page = page;
        for _ in 0..3 {
            ed.frame(Vec::new());
            assert_eq!(ed.asked(), (1280, 960));
        }
    }
    assert!(
        (ed.egui.zoom_factor() - 1.0).abs() < 1e-6,
        "fills the window it has"
    );
}

#[test]
fn a_resize_inside_a_frame_is_laid_out_for_the_new_window_in_that_frame() {
    let design = vec2(crate::EDITOR_SIZE.0 as f32, crate::EDITOR_SIZE.1 as f32);
    for native in [1.0_f32, 2.0] {
        let mut ed = Editor::new();
        ed.run(native, None, Vec::new());
        // Up, further up, down below the start, the ends of the range, and back.
        for scale in [100, 125, 175, 90, 75, 200, 100] {
            let size = scaled_size(scale);
            let output = ed.run(native, Some(size), Vec::new());
            let laid_out = ed.egui.content_rect().size();
            let pixels = vec2(size.0 as f32, size.1 as f32) * native;
            assert!(
                (laid_out - design).length() < 0.1,
                "{native}x {scale}%: {laid_out:?} points"
            );
            assert!(
                (laid_out * output.pixels_per_point - pixels).length() < 0.5,
                "{native}x {scale}%"
            );
            // A size the window is told to be is the one it has, so it cannot grow by itself.
            for command in &output.viewport_output[&ViewportId::ROOT].commands {
                if let egui::ViewportCommand::InnerSize(s) = command {
                    let asked = *s * ed.egui.zoom_factor();
                    assert!((asked - vec2(size.0 as f32, size.1 as f32)).length() < 0.1);
                }
            }
        }
    }
}

#[test]
fn the_grip_drags_past_the_window_and_the_release_outside_saves_the_scale() {
    let mut ed = Editor::new();
    ed.hosted(Vec::new());
    ed.hosted(Vec::new());
    let start = ed.at(1276.0, 956.0);
    ed.hosted(vec![Event::PointerMoved(start)]);
    ed.hosted(vec![button(start, true)]);
    // Outward, past the window's edge, which macOS reports even with the button held.
    for (x, y) in [(1400.0, 1050.0), (1600.0, 1200.0)] {
        let to = ed.at(x, y);
        ed.hosted(vec![Event::PointerGone, Event::PointerMoved(to)]);
        assert!(ed.egui.input(|i| i.pointer.primary_down()));
    }
    assert_eq!(
        ed.window(),
        (1605, 1204),
        "the corner keeps 4 points from the pointer"
    );
    assert_eq!(ed.params().state.read().unwrap().ui_scale, 100, "not yet");
    // Released far outside: the drag ends there.
    let out = ed.at(3000.0, 2000.0);
    ed.hosted(vec![Event::PointerGone]);
    ed.hosted(vec![button(out, false)]);
    ed.hosted(Vec::new());
    assert!(!ed.egui.input(|i| i.pointer.any_down()));
    assert_eq!(ed.params().state.read().unwrap().ui_scale, 125);
    let settled = ed.window();
    let away = ed.at(400.0, 300.0);
    ed.hosted(vec![Event::PointerMoved(away)]);
    assert_eq!(ed.window(), settled, "the drag had ended");
}

#[test]
fn the_grip_stops_at_the_limits_and_a_double_click_restores_the_size() {
    let mut ed = Editor::new();
    ed.hosted(Vec::new());
    ed.hosted(Vec::new());
    for (to, size) in [((4000.0, 3000.0), (2560, 1920)), ((10.0, 10.0), (960, 720))] {
        let corner = {
            let (w, h) = ed.window();
            ed.at(w as f32 - 4.0, h as f32 - 4.0)
        };
        ed.hosted(vec![Event::PointerMoved(corner)]);
        ed.hosted(vec![button(corner, true)]);
        let to = ed.at(to.0, to.1);
        ed.hosted(vec![Event::PointerMoved(to)]);
        let to = ed.egui.pointer_latest_pos().unwrap();
        ed.hosted(vec![button(to, false)]);
        ed.hosted(Vec::new());
        assert_eq!(ed.window(), size);
    }
    assert_eq!(ed.params().state.read().unwrap().ui_scale, 75);
    let corner = ed.at(956.0, 716.0);
    ed.hosted(vec![Event::PointerMoved(corner)]);
    ed.hosted(vec![
        button(corner, true),
        button(corner, false),
        button(corner, true),
        button(corner, false),
    ]);
    ed.hosted(Vec::new());
    assert_eq!(ed.window(), crate::EDITOR_SIZE);
    assert_eq!(ed.params().state.read().unwrap().ui_scale, 100);
}

/// Nothing is painted where the grip is, but the page's backdrop, the tab bar's band and the grip's
/// own hairlines.
#[test]
fn the_grip_covers_nothing() {
    let size = vec2(crate::EDITOR_SIZE.0 as f32, crate::EDITOR_SIZE.1 as f32);
    let corner = size.to_pos2();
    let grip = Rect::from_min_max(corner - Vec2::splat(GRIP), corner);
    for page in Page::ALL {
        let mut ed = Editor::new();
        ed.gui.page = page;
        ed.frame(Vec::new());
        let output = ed.run(1.0, None, Vec::new());
        let inside: Vec<_> = output
            .shapes
            .iter()
            .filter(|s| {
                let r = s.shape.visual_bounding_rect().intersect(s.clip_rect);
                r.intersects(grip) && !(r.width() >= size.x && r.height() >= size.y)
            })
            .collect();
        assert_eq!(inside.len(), 4, "{}: {inside:?}", page.title());
        assert!(matches!(&inside[0].shape, egui::Shape::Rect(r) if r.rect.width() >= size.x));
    }
}

impl Editor {
    fn pointer(&mut self, pos: Pos2, pressed: Option<bool>) {
        let mut events = vec![Event::PointerMoved(pos)];
        if let Some(pressed) = pressed {
            events.push(Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
        }
        self.frame(events);
    }

    fn click(&mut self, pos: Pos2) {
        self.pointer(pos, None);
        self.pointer(pos, Some(true));
        self.pointer(pos, Some(false));
    }
}

#[test]
fn dragging_a_knob_is_one_host_gesture() {
    let mut ed = Editor::new();
    ed.frame(Vec::new());
    // Function A's ring, second of the five knob columns.
    let start = Pos2::new(400.0, 503.0);
    ed.pointer(start, None);
    ed.pointer(start, Some(true));
    for i in 1..=6 {
        ed.pointer(start - vec2(0.0, 10.0 * i as f32), None);
    }
    ed.pointer(start - vec2(0.0, 60.0), Some(false));
    let knob = ed.params().knob_a.as_ptr();
    let calls = ed.host.take();
    assert_eq!(calls.first(), Some(&Call::Begin(knob)), "{calls:?}");
    assert_eq!(calls.last(), Some(&Call::End(knob)), "{calls:?}");
    assert_eq!(
        calls.iter().filter(|c| matches!(c, Call::Begin(_))).count(),
        1
    );
    let Some(Call::Set(_, v)) = calls.iter().rev().nth(1) else {
        panic!("no value set: {calls:?}");
    };
    assert!(*v > 0.2, "dragged up by 60 points: {v}");
}

#[test]
fn the_tab_bar_switches_pages() {
    let mut ed = Editor::new();
    ed.frame(Vec::new());
    ed.click(Pos2::new(1210.0, 924.0));
    assert_eq!(ed.gui.page, Page::Setup);
    ed.click(Pos2::new(329.0, 924.0));
    assert_eq!(ed.gui.page, Page::Bank);
    assert_eq!(ed.host.take(), Vec::new());
}

/// Both synths are on the page, and the route between them.
#[test]
fn the_xmod_page_shows_the_synths_and_a_route() {
    let mut ed = Editor::new();
    let studio = Studio::loopback();
    let other = Seat::default();
    let format = Format {
        host_rate: 48_000.0,
        engine_rate: 48_000.0,
        host_buffer: 512,
        engine_buffer: 512,
    };
    for seat in [&ed.params().xmod, &other] {
        seat.use_studio(studio.clone());
        seat.prepare(format, false);
    }
    let [here, there] = [&ed.params().xmod, &other].map(|seat| seat.panel().unwrap());
    let port = |panel: &Panel, port: &str| Address {
        instance: panel.id(),
        port: port.to_owned(),
    };
    let (from, to) = (port(&there, "slice_now"), port(&here, "filter"));
    here.connect(from, to, 0.5).unwrap();
    [&here, &there].into_iter().for_each(Panel::tick);
    ed.gui.page = Page::Xmod;
    let mut words = String::new();
    for _ in 0..3 {
        words.clear();
        for clipped in &ed.run(1.0, None, Vec::new()).shapes {
            collect(&clipped.shape, &mut words);
        }
    }
    for want in [here.name(), there.name(), "FILTER".into(), "SLICE".into()] {
        let want: String = want.split_whitespace().collect();
        assert!(words.contains(&want), "{want} is not in {words}");
    }
    assert_eq!(ed.host.take(), Vec::new());
}

fn collect(shape: &egui::Shape, words: &mut String) {
    match shape {
        // Spaced lettering is one text for each letter.
        egui::Shape::Text(text) => words.extend(text.galley.text().split_whitespace()),
        egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, words)),
        _ => {}
    }
}
