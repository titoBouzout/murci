use egui::Color32;

use crate::state::document::Severity;
use crate::syntax::Style;
use crate::user::theme::Metrics;

/// One colour of the interface: the name it goes by in a scheme file, the
/// field it lands in, and the line that says what it paints.
///
/// Written once, as a table, because everything about a colour has to be said
/// three times otherwise — reading it, writing it, and documenting it — and
/// three lists that must agree is two lists that will not.
macro_rules! colors {
    ($($field:ident = $name:literal, $doc:literal, $r:literal $g:literal $b:literal;)*) => {
        // Cloned per window: a window wears its own scheme, and the cheapest
        // way to give it one is to hand it a copy of the colours rather than
        // to re-read the file it came from.
        #[derive(Clone)]
        pub struct Theme {
            $(pub $field: Color32,)*
            styles: [Color32; Style::COUNT],
            /// The geometry — every padding and margin — from `theme.json`.
            /// Colours are a scheme you swap; these are a fit you tune, so
            /// they come from different files and travel together in here.
            pub metrics: Metrics,
        }

        impl Default for Theme {
            fn default() -> Self {
                Theme {
                    $($field: Color32::from_rgb($r, $g, $b),)*
                    styles: DEFAULT_STYLES,
                    metrics: Metrics::default(),
                }
            }
        }

        impl Theme {
            /// Every colour by name, in the order a scheme file lists them,
            /// with the line each one is written under.
            pub const DOCS: &'static [(&'static str, &'static str)] = &[
                $(($name, $doc),)*
            ];

            fn field_mut(&mut self, name: &str) -> Option<&mut Color32> {
                match name {
                    $($name => Some(&mut self.$field),)*
                    _ => None,
                }
            }

            fn field(&self, name: &str) -> Option<Color32> {
                match name {
                    $($name => Some(self.$field),)*
                    _ => None,
                }
            }
        }
    };
}

colors! {
    bg = "bg", "Behind the text of a document.", 0x1e 0x20 0x24;
    chrome = "chrome", "Behind the shell: menus, dialogs, the status line.", 0x25 0x28 0x2d;
    chrome_active = "chrome_active", "The same, for the piece of chrome under the pointer or in force.", 0x2e 0x32 0x38;
    sidebar = "sidebar", "Behind the sidebar: darker than the document, so the panel beside the text reads as being behind it rather than as more of it.", 0x1a 0x1c 0x20;
    tabbar = "tabbar", "Behind the tab strip, and behind the strip in the sidebar that holds the window's buttons: darker than the document, so the tab in force reads as sitting on the bar rather than in it.", 0x18 0x1a 0x1e;
    tooltip = "tooltip", "Behind a tooltip: the chrome, a shade lighter, so it reads as being above the window.", 0x36 0x3b 0x42;
    border = "border", "The hairline between one section and the next.", 0x14 0x16 0x19;
    text = "text", "Ordinary text, in the document and in the chrome.", 0xc8 0xcc 0xd4;
    text_dim = "text_dim", "Text that is there for reference rather than to be read.", 0x7d 0x84 0x90;
    accent = "accent", "What marks the thing in force: the active tab, the picked row.", 0x56 0x9c 0xd6;
    gutter = "gutter", "Behind the line numbers.", 0x1e 0x20 0x24;
    gutter_text = "gutter_text", "A line number.", 0x4b 0x51 0x5b;
    gutter_text_active = "gutter_text_active", "The line number of a line a caret is on.", 0xa9 0xb1 0xbd;
    current_line = "current_line", "The band across the line a caret is on.", 0x26 0x29 0x2f;
    selection = "selection", "Behind selected text.", 0x2f 0x4c 0x6d;
    cursor = "cursor", "The caret itself.", 0xd8 0xdd 0xe4;
    bracket_match = "bracket_match", "Behind the bracket the caret is touching, and behind the one that closes it.", 0x40 0x50 0x60;
    error = "error", "An error, wherever one is shown.", 0xe0 0x6c 0x75;
    warning = "warning", "A warning.", 0xe5 0xc0 0x7b;
    info = "info", "An informational diagnostic.", 0x61 0xaf 0xef;
    hint = "hint", "A hint — the quietest of the four.", 0x7d 0x84 0x90;
    indent_guide = "indent_guide", "The hairline down each level of indentation.", 0x33 0x37 0x3e;
    whitespace = "whitespace", "The dot standing in for a space and the arrow for a tab, while those are shown.", 0x45 0x4a 0x54;
    invisible = "invisible", "The name a character with no glyph of its own is drawn under, like a zero-width space.", 0xb9 0x7d 0x4a;
    spelling = "spelling", "The dotted mark under a word the prose checker cannot spell.", 0xb0 0x7c 0xd8;
    grammar = "grammar", "The same, for a matter of grammar, style or punctuation rather than spelling.", 0x5c 0xa8 0x9e;
    occurrence = "occurrence", "The line under the other places the name the caret is in is used.", 0xa6 0xe2 0x2e;
    tag_match = "tag_match", "The line under the tag name the caret is in and under the name of the tag that answers it.", 0x6f 0xc3 0xdf;
}

/// The syntax colours, in the order `Style` declares them. A scheme names
/// them `syntax.keyword` and so on, so one flat namespace covers both halves
/// of a scheme file and nothing has to know which half a key came from.
pub const STYLE_NAMES: [&str; Style::COUNT] = [
    "syntax.default",
    "syntax.keyword",
    "syntax.function",
    "syntax.type",
    "syntax.string",
    "syntax.number",
    "syntax.comment",
    "syntax.constant",
    "syntax.variable",
    "syntax.property",
    "syntax.operator",
    "syntax.punctuation",
    "syntax.attribute",
    "syntax.constructor",
    "syntax.namespace",
    "syntax.label",
    "syntax.escape",
];

const DEFAULT_STYLES: [Color32; Style::COUNT] = {
    let c = Color32::from_rgb;
    [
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
    ]
};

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

    /// Set one colour by the name a scheme file calls it. `false` for a name
    /// nothing answers to, which the loader reports rather than obeys.
    pub fn set_color(&mut self, name: &str, color: Color32) -> bool {
        if let Some(field) = self.field_mut(name) {
            *field = color;
            return true;
        }
        if let Some(index) = STYLE_NAMES.iter().position(|n| *n == name) {
            self.styles[index] = color;
            return true;
        }
        false
    }

    pub fn color(&self, name: &str) -> Option<Color32> {
        self.field(name).or_else(|| {
            STYLE_NAMES
                .iter()
                .position(|n| *n == name)
                .map(|index| self.styles[index])
        })
    }

    /// Every colour name there is, chrome first and then the syntax half, in
    /// the order a scheme file writes them.
    pub fn color_names() -> impl Iterator<Item = &'static str> {
        Theme::DOCS
            .iter()
            .map(|(name, _)| *name)
            .chain(STYLE_NAMES)
    }

    /// What a scheme file says about each name — for writing one out.
    pub fn color_doc(name: &str) -> &'static str {
        Theme::DOCS
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, doc)| *doc)
            .unwrap_or("A syntax colour.")
    }

    /// Push our palette into egui so built-in widgets match the editor.
    pub fn apply(&self, ctx: &egui::Context) {
        let m = &self.metrics;
        let mut visuals = if self.bg.r() as u32 + self.bg.g() as u32 + self.bg.b() as u32 > 383 * 3 / 2
        {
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
            style.spacing.button_padding =
                egui::vec2(m.button_padding.left, m.button_padding.top);
            style.spacing.menu_margin = m.menu_item_padding.margin();
        });
    }
}
