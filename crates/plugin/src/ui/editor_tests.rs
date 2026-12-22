//! The editor without a window: every page drawn by egui headlessly, with a host stub that
//! records the parameter gestures the editor makes.

use std::sync::Mutex;

use digicore_machine::{Machine, SyncOptions, Transport};
use nih_plug::params::internals::ParamPtr;
use nih_plug_egui::egui::{Event, Modifiers, Pos2, RawInput, Rect, vec2};

use super::*;
use crate::shared::CC_WRITE_BACK;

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

    /// Draws one frame with `events` and returns how many shapes it painted.
    fn frame(&mut self, events: Vec<Event>) -> usize {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                vec2(crate::EDITOR_SIZE.0 as f32, crate::EDITOR_SIZE.1 as f32),
            )),
            events,
            ..RawInput::default()
        };
        let setter = ParamSetter::new(&self.host);
        let gui = &mut self.gui;
        let output = self.egui.run(input, |ctx| update(ctx, &setter, gui));
        let shapes = output.shapes.len();
        let meshes = self.egui.tessellate(output.shapes, output.pixels_per_point);
        assert!(!meshes.is_empty());
        shapes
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
        ed.params().state.write().unwrap().ui_scale = scale;
        for page in Page::ALL {
            ed.gui.page = page;
            for _ in 0..3 {
                let shapes = ed.frame(Vec::new());
                assert!(shapes > 10, "{} at {scale}%: {shapes} shapes", page.title());
            }
        }
        assert!(
            (ed.egui.zoom_factor() - f32::from(scale) / 100.0).abs() < 1e-6,
            "zoom follows the saved scale"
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
fn changing_the_zoom_saves_it_and_zooms_the_editor() {
    let mut ed = Editor::new();
    ed.frame(Vec::new());
    let egui = ed.egui.clone();
    ed.gui.set_scale(&egui, 150);
    assert_eq!(ed.params().state.read().unwrap().ui_scale, 150);
    ed.frame(Vec::new());
    assert!(
        (ed.egui.zoom_factor() - 1.5).abs() < 1e-6,
        "applied from the next frame"
    );
    ed.gui.set_scale(&egui, 500);
    assert_eq!(ed.params().state.read().unwrap().ui_scale, 200, "clamped");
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
    ed.click(Pos2::new(427.0, 924.0));
    assert_eq!(ed.gui.page, Page::Bank);
    assert_eq!(ed.host.take(), Vec::new());
}
