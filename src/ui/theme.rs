//! What a window looks like: the colours of the interface and the geometry it
//! is laid out with, together, because a look is the two of them at once.
//!
//! The colours of the *code* are not here — they are a scheme in
//! `syntaxes-colors/`, held beside this on the window, and swapping one is not
//! a statement about the sidebar.

use std::ops::Deref;

use egui::Color32;

use crate::state::document::Severity;
use crate::user::colors::Colors;
use crate::user::syntax_colors::SyntaxColors;
use crate::user::theme::Metrics;

/// How a window is dressed: the colours of the interface, from
/// `theme/colors.json`, and the geometry, from `theme/theme.json`. One folder,
/// one struct, because you tune the numbers and pick the colours in the same
/// sitting.
#[derive(Clone, Default)]
pub struct Theme {
    pub colors: Colors,
    /// The colours of the code, which are a scheme of their own and a
    /// different question — but they are part of how *this* window is dressed,
    /// and they are what the interface asks when it has to draw something in
    /// the colour of the thing it stands for.
    pub syntax: SyntaxColors,
    pub metrics: Metrics,
}

/// So that `theme.bg` is `theme.colors.bg` without anybody having to write it
/// out. The colours are what a theme mostly *is*, and the alternative is the
/// word `colors` in some four hundred places that are already saying it.
impl Deref for Theme {
    type Target = Colors;

    fn deref(&self) -> &Colors {
        &self.colors
    }
}

impl Theme {
    pub fn severity(&self, severity: Severity) -> Color32 {
        match severity {
            Severity::Error => self.error,
            Severity::Warning => self.warning,
            Severity::Info => self.info,
            Severity::Hint => self.hint,
        }
    }

    /// Push our palette into egui so built-in widgets match the editor.
    pub fn apply(&self, ctx: &egui::Context) {
        let m = &self.metrics;
        let mut visuals = if self.bg.r() as u32 + self.bg.g() as u32 + self.bg.b() as u32 > 383 * 3 / 2 {
            egui::Visuals::light()
        } else {
            egui::Visuals::dark()
        };
        visuals.panel_fill = self.chrome;
        visuals.window_fill = self.chrome;
        // The frame every tooltip and every menu is drawn in: the editor's
        // colours and the editor's corner radius, so `ui::tooltip` only has to
        // decide what goes *inside* one.
        visuals.window_stroke = egui::Stroke::new(m.border, self.border);
        visuals.window_corner_radius = m.rounding(m.popup_rounding);
        visuals.window_shadow = egui::epaint::Shadow {
            offset: [0, 2],
            blur: 8,
            spread: 0,
            color: egui::Color32::from_black_alpha(72),
        };
        visuals.extreme_bg_color = self.bg;
        visuals.faint_bg_color = self.chrome_active;
        visuals.override_text_color = Some(self.text);
        visuals.selection.bg_fill = self.selection;
        visuals.selection.stroke = egui::Stroke::new(m.border, self.accent);
        visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(m.border, self.border);
        visuals.widgets.inactive.weak_bg_fill = self.chrome_active;
        visuals.widgets.hovered.weak_bg_fill = self.chrome_active;
        visuals.widgets.active.weak_bg_fill = self.accent.gamma_multiply(0.5);

        // `rounded_corners: false` means *nothing* is round, and the widgets we
        // do not draw ourselves — a button, a checkbox, a scrollbar handle, the
        // frame egui puts round a menu — carry radii of their own, which would
        // otherwise be the only curves left on the screen.
        if !m.rounded_corners {
            let square = egui::CornerRadius::ZERO;
            visuals.menu_corner_radius = square;
            for widget in [
                &mut visuals.widgets.noninteractive,
                &mut visuals.widgets.inactive,
                &mut visuals.widgets.hovered,
                &mut visuals.widgets.active,
                &mut visuals.widgets.open,
            ] {
                widget.corner_radius = square;
            }
        }

        // A light scheme needs light widgets under it, or egui draws its own
        // dark frames around our colours.
        ctx.set_theme(if visuals.dark_mode {
            egui::ThemePreference::Dark
        } else {
            egui::ThemePreference::Light
        });
        ctx.set_visuals(visuals);
        ctx.all_styles_mut(|style| {
            style.spacing.item_spacing = egui::vec2(m.item_spacing, m.item_spacing * 0.65);
            // The sidebar is egui's panel, and the strip you grab to drag it
            // was egui's number — three points, where everything the editor
            // draws itself offers five. One `grip` for all of them.
            style.interaction.resize_grab_radius_side = m.grip;
            style.interaction.resize_grab_radius_corner = m.grip * 2.0;
            style.spacing.button_padding =
                egui::vec2(m.button_padding.left, m.button_padding.top);
            style.spacing.menu_margin = m.menu_item_padding.margin();
        });
    }
}
