//! digicore's place in the studio, between the host's thread, the audio thread and the project.

use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, TryLockError};

use nih_plug::params::persist::PersistentField;
use nih_plug::prelude::nih_log;
use nih_plug_egui::egui::{Rect, Ui, UiBuilder};
use zerosize_ui::body;
use zerosize_xmod::{Engine, Format, Panel, Studio, SynthInfo, Wait};
use zerosize_xmod_ui::Xmod;

use super::Rack;

/// How the others see digicore.
pub const INFO: SynthInfo = SynthInfo {
    name: "DIGICORE",
    version: env!("CARGO_PKG_VERSION"),
};

/// What the audio thread needs to take part.
#[derive(Default)]
pub struct Wiring {
    /// None if the one it has goes on.
    pub engine: Option<Box<Engine<Rack>>>,
    /// How long to delay the input: only then are the routes on time.
    pub wait: Wait,
}

/// The place. There is none until the host starts the plugin, so a host that only looks for plugins
/// starts nothing.
#[derive(Clone, Default)]
pub struct Seat(Arc<Inner>);

#[derive(Default)]
struct Inner {
    /// Another studio than this computer's.
    studio: OnceLock<Studio>,
    state: Mutex<State>,
    mail: Mutex<Mail>,
}

#[derive(Default)]
struct State {
    joined: Option<(Panel, Xmod)>,
    /// What the project says, until it is taken over.
    loaded: Option<String>,
    /// Known once the host has started the plugin.
    format: Option<Format>,
    /// The host bounces.
    offline: bool,
}

/// Between the main thread and the audio thread.
#[derive(Default)]
struct Mail {
    wiring: Option<Wiring>,
    /// What the audio thread is done with, for another thread to free.
    spent: Option<Wiring>,
}

impl State {
    /// Takes the place that a loaded project remembers, or any. Returns a new engine if it is another
    /// place than before.
    fn take_place(&mut self, studio: impl FnOnce() -> Studio, format: &Format) -> Wiring {
        let loaded = self.loaded.take();
        let stays = self
            .joined
            .as_ref()
            .is_some_and(|(panel, _)| loaded.as_ref().is_none_or(|saved| panel.restore(saved)));
        let mut engine = None;
        if !stays {
            // The old one leaves first: its id may be the one that the project remembers.
            self.joined = None;
            let (mut new, panel) = studio().join::<Rack>(&INFO, loaded.as_deref());
            if let Some(problem) = panel.problem() {
                nih_log!("XMOD: {problem}");
            }
            panel.accept_notes();
            new.prepare(*format);
            new.set_offline(self.offline);
            engine = Some(Box::new(new));
            self.joined = Some((panel.clone(), Xmod::new(panel)));
        }
        let panel = self.joined.as_ref().map(|(panel, _)| panel);
        let wait = panel.map(|panel| panel.wait(format)).unwrap_or_default();
        Wiring { engine, wait }
    }
}

fn open<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Seat {
    /// Takes part in this studio instead of this computer's. For tests, before anything else.
    pub fn use_studio(&self, studio: Studio) {
        self.0.studio.set(studio).ok();
    }

    fn studio(&self) -> Studio {
        // Tests must not meet the synths that are open on this computer.
        #[cfg(test)]
        let default = Studio::loopback;
        #[cfg(not(test))]
        let default = zerosize_xmod_link::studio;
        self.0.studio.get().cloned().unwrap_or_else(default)
    }

    /// Each time the host starts the plugin. Not from the audio thread.
    pub fn prepare(&self, format: Format, offline: bool) {
        let mut state = open(&self.0.state);
        state.format = Some(format);
        state.offline = offline;
        let wiring = state.take_place(|| self.studio(), &format);
        self.post(wiring);
    }

    fn post(&self, new: Wiring) {
        let mut mail = open(&self.0.mail);
        let spent = mail.spent.take();
        let waiting = mail.wiring.take().and_then(|old| old.engine);
        // An engine that was never fetched still counts, unless there is a newer one.
        let (engine, unused) = match new.engine {
            Some(engine) => (Some(engine), waiting),
            None => (waiting, None),
        };
        mail.wiring = Some(Wiring {
            engine,
            wait: new.wait,
        });
        drop(mail);
        // Freed here, while the audio thread can have the lock.
        drop((spent, unused));
    }

    /// Brings `mine` up to date, on the audio thread. Never waits, allocates or frees.
    pub fn follow(&self, mine: &mut Wiring) {
        let mut mail = match self.0.mail.try_lock() {
            Ok(mail) => mail,
            Err(TryLockError::Poisoned(mail)) => mail.into_inner(),
            Err(TryLockError::WouldBlock) => return,
        };
        if let Some(new) = mail.wiring.take() {
            // `post` took what was spent before, so nothing is overwritten here.
            mail.spent = Some(Wiring {
                engine: new.engine.and_then(|engine| mine.engine.replace(engine)),
                wait: std::mem::replace(&mut mine.wait, new.wait),
            });
        }
    }

    /// The panel, once the synth has its place.
    #[must_use]
    pub fn panel(&self) -> Option<Panel> {
        let state = open(&self.0.state);
        state.joined.as_ref().map(|(panel, _)| panel.clone())
    }

    /// Draws the readouts of the page's header.
    pub fn readouts(&self, ui: &mut Ui) {
        if let Some((_, page)) = &open(&self.0.state).joined {
            page.readouts(ui);
        }
    }

    /// Draws the buttons of the page's header.
    pub fn tools(&self, ui: &mut Ui) {
        if let Some((_, page)) = &open(&self.0.state).joined {
            page.tools(ui);
        }
    }

    /// Draws the page.
    pub fn show(&self, ui: &mut Ui, at: Rect) {
        if let Some((_, page)) = &mut open(&self.0.state).joined {
            return page.show(ui, at);
        }
        let ui = &mut ui.new_child(UiBuilder::new().max_rect(at));
        body(ui, "XMOD starts when the host starts the plugin.");
    }
}

/// The host saves the id, the name and the routes with the project.
impl PersistentField<'_, String> for Seat {
    fn set(&self, saved: String) {
        if saved.is_empty() {
            // Saved before there was a place: it says nothing about routes.
            return;
        }
        let mut state = open(&self.0.state);
        state.loaded = Some(saved);
        // A host may load a project after it has started the plugin, and says no more then.
        if let Some(format) = state.format {
            let wiring = state.take_place(|| self.studio(), &format);
            self.post(wiring);
        }
    }

    fn map<F, R>(&self, f: F) -> R
    where
        F: Fn(&String) -> R,
    {
        let state = open(&self.0.state);
        // What was not taken over yet is newer than what there is.
        let joined = || state.joined.as_ref().map(|(panel, _)| panel.save());
        f(&state.loaded.clone().or_else(joined).unwrap_or_default())
    }
}
