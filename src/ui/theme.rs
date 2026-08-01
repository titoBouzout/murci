use egui::Color32;

use crate::state::document::Severity;
use crate::syntax::Style;

pub struct Theme {
    pub bg: Color32,
    pub chrome: Color32,
    pub chrome_active: Color32,
    pub border: Color32,
    pub text: Color32,
    pub text_dim: Color32,
    pub accent: Color32,
    pub gutter: Color32,
    pub gutter_text: Color32,
    pub gutter_text_active: Color32,
    pub current_line: Color32,
    pub selection: Color32,
    pub cursor: Color32,
    pub error: Color32,
    pub warning: Color32,
    pub info: Color32,
    pub hint: Color32,
    styles: [Color32; 17],
}

impl Default for Theme {
    fn default() -> Self {
        let c = Color32::from_rgb;
        Theme {
            bg: c(0x1e, 0x20, 0x24),
            chrome: c(0x25, 0x28, 0x2d),
            chrome_active: c(0x2e, 0x32, 0x38),
            border: c(0x14, 0x16, 0x19),
            text: c(0xc8, 0xcc, 0xd4),
            text_dim: c(0x7d, 0x84, 0x90),
            accent: c(0x56, 0x9c, 0xd6),
            gutter: c(0x1e, 0x20, 0x24),
            gutter_text: c(0x4b, 0x51, 0x5b),
            gutter_text_active: c(0xa9, 0xb1, 0xbd),
            current_line: c(0x26, 0x29, 0x2f),
            selection: c(0x2f, 0x4c, 0x6d),
            cursor: c(0xd8, 0xdd, 0xe4),
            error: c(0xe0, 0x6c, 0x75),
            warning: c(0xe5, 0xc0, 0x7b),
            info: c(0x61, 0xaf, 0xef),
            hint: c(0x7d, 0x84, 0x90),
            styles: [
                c(0xc8, 0xcc, 0xd4), // Default
                c(0xc6, 0x78, 0xdd), // Keyword
                c(0x61, 0xaf, 0xef), // Function
                c(0xe5, 0xc0, 0x7b), // Type
                c(0x98, 0xc3, 0x79), // String
                c(0xd1, 0x9a, 0x66), // Number
                c(0x5c, 0x63, 0x70), // Comment
                c(0xd1, 0x9a, 0x66), // Constant
                c(0xc8, 0xcc, 0xd4), // Variable
                c(0xe0, 0x6c, 0x75), // Property
                c(0x56, 0xb6, 0xc2), // Operator
                c(0x8b, 0x92, 0x9e), // Punctuation
                c(0xd1, 0x9a, 0x66), // Attribute
                c(0xe5, 0xc0, 0x7b), // Constructor
                c(0x56, 0xb6, 0xc2), // Namespace
                c(0xe0, 0x6c, 0x75), // Label
                c(0x56, 0xb6, 0xc2), // Escape
            ],
        }
    }
}

impl Theme {
    pub fn style(&self, style: Style) -> Color32 {
        self.styles[style as usize]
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
    pub fn apply(&self, ctx: &egui::Context) {
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = self.chrome;
        visuals.window_fill = self.chrome;
        visuals.extreme_bg_color = self.bg;
        visuals.faint_bg_color = self.chrome_active;
        visuals.override_text_color = Some(self.text);
        visuals.selection.bg_fill = self.selection;
        visuals.selection.stroke = egui::Stroke::new(1.0, self.accent);
        visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, self.border);
        visuals.widgets.inactive.weak_bg_fill = self.chrome_active;
        visuals.widgets.hovered.weak_bg_fill = self.chrome_active;
        visuals.widgets.active.weak_bg_fill = self.accent.gamma_multiply(0.5);

        ctx.set_theme(egui::ThemePreference::Dark);
        ctx.set_visuals(visuals);
        ctx.all_styles_mut(|style| {
            style.spacing.item_spacing = egui::vec2(6.0, 4.0);
            style.spacing.button_padding = egui::vec2(6.0, 3.0);
        });
    }
}
