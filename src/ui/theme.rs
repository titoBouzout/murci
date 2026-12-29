//! What the *editor* looks like: the colours of the interface and the geometry
//! it is laid out with, together, because a look is the two of them at once.
//!
//! The colours of the **code**, and of the page it is on, are not here: they
//! are the color scheme (`AppState::scheme`), and swapping one is not a
//! statement about the sidebar. A widget that has a `Theme` cannot
//! accidentally paint a menu in a scheme's colour, because it has no scheme.

use std::ops::Deref;

use egui::Color32;

use crate::state::document::Severity;
use crate::user::colors::{Colors, Shade};
use crate::user::theme::Metrics;

/// How a window is dressed: the colours of the interface, from
/// `theme/colors.json` or its light twin, and the geometry, from `theme/theme.json`. One folder,
/// one struct, because you tune the numbers and pick the colours in the same
/// sitting.
#[derive(Clone)]
pub struct Theme {
    colors: [Colors; Shade::ALL.len()],
    /// The one in force. `AppState::sync_appearance` alone moves it.
    pub shade: Shade,
    pub metrics: Metrics,
}

impl Default for Theme {
    fn default() -> Theme {
        Theme { colors: Shade::ALL.map(Colors::built_in), shade: Shade::default(), metrics: Metrics::default() }
    }
}

/// So that `theme.bg` is the colour in force without anybody having to write it
/// out. The colours are what a theme mostly *is*, and the alternative is the
/// word `colors` in some four hundred places that are already saying it.
impl Deref for Theme {
    type Target = Colors;

    fn deref(&self) -> &Colors {
        self.colors(self.shade)
    }
}

impl Theme {
    pub fn colors(&self, shade: Shade) -> &Colors {
        &self.colors[shade as usize]
    }

    pub fn colors_mut(&mut self, shade: Shade) -> &mut Colors {
        &mut self.colors[shade as usize]
    }

    pub fn severity(&self, severity: Severity) -> Color32 {
        match severity {
            Severity::Error => self.error,
            Severity::Warning => self.warning,
            Severity::Info => self.info,
            Severity::Hint => self.hint,
        }
    }

    /// Push our palette into egui so built-in widgets match the editor.
    ///
    /// `follows` is whether the desktop decides which look is worn: a window
    /// told which one to wear no longer says when the desktop changes its own.
    pub fn apply(&self, ctx: &egui::Context, follows: bool) {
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
        // Every menu and every popup egui raises itself is framed with this.
        visuals.menu_corner_radius = m.rounding(m.menu_rounding);
        // Both of egui's, because it has two and they are used by different
        // things: `window_shadow` under a window and a modal, `popup_shadow`
        // under every menu, every submenu and every popup it raises itself.
        // Setting only the first leaves every context menu with egui's own
        // default — offset six points right and ten down, which is the shadow
        // falling to one side that nothing else here does any more.
        visuals.window_shadow = crate::ui::shadow(m);
        visuals.popup_shadow = crate::ui::shadow(m);
        visuals.extreme_bg_color = self.bg;
        visuals.faint_bg_color = self.chrome_active;
        visuals.override_text_color = Some(self.text);
        visuals.selection.bg_fill = self.selection;
        // Selected text is drawn in the colour of this stroke.
        visuals.selection.stroke = egui::Stroke::new(m.border, self.text);
        visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(m.border, self.border);
        visuals.widgets.inactive.weak_bg_fill = self.chrome_active;
        visuals.widgets.hovered.weak_bg_fill = self.chrome_active;
        visuals.widgets.active.weak_bg_fill = self.accent.gamma_multiply(0.5);
        // A row whose submenu is open stays lit as it was under the pointer.
        visuals.widgets.open.weak_bg_fill = visuals.widgets.hovered.weak_bg_fill;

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
        ctx.set_theme(match (follows, visuals.dark_mode) {
            (true, _) => egui::ThemePreference::System,
            (false, true) => egui::ThemePreference::Dark,
            (false, false) => egui::ThemePreference::Light,
        });
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            ctx.set_visuals_of(theme, visuals.clone());
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Light letters on a dark page look thinner than they are.
    #[test]
    fn light_letters_on_a_dark_page_are_drawn_heavier() {
        let drawn = |bg: Color32| {
            let ctx = egui::Context::default();
            let mut theme = Theme::default();
            theme.colors_mut(theme.shade).bg = bg;
            theme.apply(&ctx, false);
            ctx.global_style().visuals.text_options.color_transfer_function.alpha_from_coverage(0.5)
        };
        assert!(drawn(Color32::BLACK) > 0.7);
        assert_eq!(drawn(Color32::WHITE), 0.5);
    }
}
