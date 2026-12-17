//! A scheme's `rules`: what a scope stack is drawn like.
//!
//! Combined as Sublime combines them (measured, `make oracle`): every rule
//! whose selector matches is applied in order of score, a later rule winning a
//! tie, and each of foreground, background, font style and selection
//! foreground is replaced whole by the next rule that says it.

use egui::Color32;
use syntect::highlighting::ScopeSelectors;
use syntect::parsing::{MatchPower, Scope};

use super::expr::{Adjust, Eval, apply, over, quantised};
use super::globals::Underline;

/// How a run of text is drawn.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Style {
    pub fg: Color32,
    pub bg: Option<Color32>,
    pub font: Font,
    /// What it is drawn in while selected, over `selection_foreground`.
    pub selection_fg: Option<Color32>,
    /// A hashed foreground: which of the scheme's gradients the token's text
    /// picks its colour from.
    pub hashed: Option<u16>,
    /// Which rule's `foreground_adjust` a hashed colour still has to take.
    pub adjust: Option<u16>,
}

/// `font_style`.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Font {
    pub bold: bool,
    pub italic: bool,
    pub glow: bool,
    pub underline: Underline,
}

impl Font {
    fn parse(text: &str) -> Result<Font, String> {
        let mut font = Font::default();
        for word in text.split_whitespace() {
            match word {
                "bold" => font.bold = true,
                "italic" => font.italic = true,
                "glow" => font.glow = true,
                "underline" => font.underline = Underline::Plain,
                "stippled_underline" => font.underline = Underline::Stippled,
                "squiggly_underline" => font.underline = Underline::Squiggly,
                // tmTheme's spelling of none.
                "normal" | "regular" => {}
                _ => return Err(format!("`{word}` is not a font style")),
            }
        }
        Ok(font)
    }
}

/// A foreground as a rule gives it.
#[derive(Copy, Clone, Debug, PartialEq)]
enum Fg {
    Plain(Color32),
    Hashed(u16),
}

/// One rule, its colours worked out.
#[derive(Clone, Debug)]
pub struct Rule {
    selector: ScopeSelectors,
    fg: Option<Fg>,
    bg: Option<Color32>,
    font: Option<Font>,
    selection_fg: Option<Color32>,
    adjust: Vec<Adjust>,
}

/// A rule as a file states it, before its colours are read.
#[derive(Clone, Debug)]
pub struct Stated {
    pub selector: ScopeSelectors,
    /// What to call it in a complaint.
    pub scope: String,
    pub foreground: Option<serde_json::Value>,
    pub background: Option<String>,
    pub selection_foreground: Option<String>,
    pub font_style: Option<String>,
    pub foreground_adjust: Option<String>,
}

/// How many colours a hashed foreground spreads its stops over, as Sublime does.
const HASHED: usize = 256;

/// Every rule of a scheme, resolved against its background.
#[derive(Clone, Debug, Default)]
pub struct Rules {
    rules: Vec<Rule>,
    gradients: Vec<Box<[Color32]>>,
    foreground: Color32,
    background: Color32,
}

impl Rules {
    pub fn resolve(stated: &[Stated], eval: &Eval, background: Color32, foreground: Color32, errors: &mut Vec<String>) -> Rules {
        let bg = background.to_srgba_unmultiplied();
        let mut gradients = Vec::new();
        let read = |what: &str, scope: &str, text: &str, errors: &mut Vec<String>| -> Option<Color32> {
            match eval.color(text) {
                Ok(c) => {
                    let [r, g, b, a] = over(quantised(c).to_rgba8(), bg);
                    Some(Color32::from_rgba_unmultiplied(r, g, b, a))
                }
                Err(err) => {
                    errors.push(format!("`{scope}` {what}: {err}"));
                    None
                }
            }
        };
        let mut rules = Vec::with_capacity(stated.len());
        for rule in stated {
            let scope = rule.scope.as_str();
            let fg = match &rule.foreground {
                None => None,
                Some(serde_json::Value::String(text)) => read("foreground", scope, text, errors).map(Fg::Plain),
                Some(serde_json::Value::Array(stops)) => {
                    let stops: Option<Vec<csscolorparser::Color>> = stops
                        .iter()
                        .map(|stop| {
                            let text = stop.as_str()?;
                            let c = read("foreground", scope, text, errors)?;
                            let [r, g, b, a] = c.to_srgba_unmultiplied();
                            Some(csscolorparser::Color::from_rgba8(r, g, b, a))
                        })
                        .collect();
                    match stops {
                        Some(stops) if stops.len() >= 2 => {
                            gradients.push(gradient(&stops));
                            Some(Fg::Hashed((gradients.len() - 1) as u16))
                        }
                        _ => {
                            errors.push(format!("`{scope}` foreground: a list needs two colours or more"));
                            None
                        }
                    }
                }
                Some(other) => {
                    errors.push(format!("`{scope}` foreground is not a colour: {other}"));
                    None
                }
            };
            let bg = rule.background.as_deref().and_then(|t| read("background", scope, t, errors));
            // Transparent says "no override", as it does for the global.
            let selection_fg = rule
                .selection_foreground
                .as_deref()
                .filter(|t| eval.color(t).map_or(true, |c| c.a > 0.0))
                .and_then(|t| read("selection_foreground", scope, t, errors));
            let font = match rule.font_style.as_deref().map(Font::parse) {
                None => None,
                Some(Ok(font)) => Some(font),
                Some(Err(err)) => {
                    errors.push(format!("`{scope}` font_style: {err}"));
                    None
                }
            };
            // Sublime reads it only beside a background.
            let adjust = match (&rule.foreground_adjust, bg) {
                (Some(text), Some(_)) => eval.adjusts(text).unwrap_or_else(|err| {
                    errors.push(format!("`{scope}` foreground_adjust: {err}"));
                    Vec::new()
                }),
                _ => Vec::new(),
            };
            rules.push(Rule { selector: rule.selector.clone(), fg, bg, font, selection_fg, adjust });
        }
        Rules { rules, gradients, foreground, background }
    }

    /// What this stack is drawn like, and whether any rule gave it a
    /// foreground at all.
    pub fn style(&self, stack: &[Scope]) -> (Style, bool) {
        let mut matching: Vec<(MatchPower, u16, &Rule)> = self
            .rules
            .iter()
            .enumerate()
            .filter_map(|(at, rule)| rule.selector.does_match(stack).map(|power| (power, at as u16, rule)))
            .collect();
        // Stable, so the later of two equal scores is applied last and wins.
        matching.sort_by_key(|(power, ..)| *power);
        let matching = matching.into_iter().map(|(_, at, rule)| (at, rule));
        let (mut fg, mut bg, mut font, mut selection_fg, mut adjust) = (None, None, None, None, None);
        for (at, rule) in matching {
            fg = rule.fg.or(fg);
            bg = rule.bg.or(bg);
            font = rule.font.or(font);
            selection_fg = rule.selection_fg.or(selection_fg);
            if !rule.adjust.is_empty() {
                adjust = Some(at);
            }
        }
        let stated = fg.is_some();
        let mut style = Style {
            fg: match fg {
                Some(Fg::Plain(c)) => c,
                _ => self.foreground,
            },
            bg,
            font: font.unwrap_or_default(),
            selection_fg,
            hashed: match fg {
                Some(Fg::Hashed(at)) => Some(at),
                _ => None,
            },
            adjust,
        };
        style.fg = self.adjusted(style.fg, adjust);
        (style, stated)
    }

    /// `color` through the `foreground_adjust` of the rule at `at`, flattened
    /// onto the page like every other foreground here.
    fn adjusted(&self, color: Color32, at: Option<u16>) -> Color32 {
        let Some(rule) = at.and_then(|at| self.rules.get(at as usize)) else {
            return color;
        };
        let [r, g, b, a] = color.to_srgba_unmultiplied();
        let c = rule.adjust.iter().fold(csscolorparser::Color::from_rgba8(r, g, b, a), apply);
        let [r, g, b, a] = over(quantised(c).to_rgba8(), self.background.to_srgba_unmultiplied());
        Color32::from_rgba_unmultiplied(r, g, b, a)
    }

    /// The colour a hashed foreground gives this text, adjusted as `style` is.
    pub fn hashed(&self, style: &Style, text: &str) -> Color32 {
        let Some(colors) = style.hashed.and_then(|at| self.gradients.get(at as usize)) else {
            return style.fg;
        };
        // FNV-1a: Sublime does not say which hash it uses, only that one token
        // is always one colour.
        let hash = text
            .bytes()
            .fold(0x811c_9dc5u32, |h, b| (h ^ b as u32).wrapping_mul(0x0100_0193));
        self.adjusted(colors[hash as usize % colors.len()], style.adjust)
    }
}

/// `HASHED` colours spread over the stops in HSL, as Sublime builds them.
fn gradient(stops: &[csscolorparser::Color]) -> Box<[Color32]> {
    let spans = (stops.len() - 1) as f32;
    (0..HASHED)
        .map(|i| {
            let at = i as f32 / (HASHED - 1) as f32 * spans;
            let from = (at.floor() as usize).min(stops.len() - 2);
            let t = at - from as f32;
            let c = apply(
                stops[from],
                &Adjust::Blend { other: stops[from + 1], base: 1.0 - t, space: super::expr::Space::Hsl, alpha: true },
            );
            let [r, g, b, _] = quantised(c).to_rgba8();
            Color32::from_rgb(r, g, b)
        })
        .collect()
}
