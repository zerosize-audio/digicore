//! The editor (PLAY, BANK, SEQUENCE and SETUP pages).

pub mod theme;

use std::sync::Arc;

use nih_plug::prelude::*;
use nih_plug_egui::create_egui_editor;
use nih_plug_egui::egui::{self, Align2};

use crate::params::DigicoreParams;
use crate::shared::Shared;
use theme::{ACCENT, INK, INK_SEC, VOID};

/// What the editor works with.
#[derive(Clone)]
pub struct EditorContext {
    pub params: Arc<DigicoreParams>,
    pub shared: Arc<Shared>,
}

/// Builds the editor. PLACEHOLDER: the real pages replace this.
#[must_use]
pub fn create(ctx: EditorContext) -> Option<Box<dyn Editor>> {
    create_egui_editor(
        ctx.params.editor_state.clone(),
        ctx,
        |egui_ctx, _| theme::install_fonts(egui_ctx),
        |egui_ctx, _setter, _ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.fill(VOID))
                .show(egui_ctx, |ui| {
                    let r = ui.max_rect();
                    let p = ui.painter();
                    p.text(
                        r.center(),
                        Align2::CENTER_CENTER,
                        "DIGICORE",
                        theme::font_mono(72.0),
                        INK,
                    );
                    p.circle_filled(r.center() + egui::vec2(0.0, 60.0), 5.0, ACCENT);
                    p.text(
                        r.center_bottom() - egui::vec2(0.0, 24.0),
                        Align2::CENTER_CENTER,
                        crate::CREDIT,
                        theme::font_ui(12.0),
                        INK_SEC,
                    );
                });
        },
    )
}
