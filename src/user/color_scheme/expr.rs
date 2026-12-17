//! A colour as a `.sublime-color-scheme` writes one: CSS, `var(name)`, or
//! minihtml's `color(<base> <adjuster>…)`.
//!
//! The arithmetic is Sublime's as measured, not as documented
//! (`tools/sublime-oracle/probes/scheme-answers.json`): a `blend` percentage
//! weighs the *base*, `l()`/`s()` take a percentage or `+`/`-` one and nothing
//! else, and `min-contrast` moves away from a dark background by lightening.

use std::collections::BTreeMap;

use csscolorparser::Color;

/// How deep `var()` may refer to `var()` before it is called a cycle.
const MAX_DEPTH: usize = 16;

/// The variables a scheme declares, by name, as written.
pub type Variables = BTreeMap<String, String>;

/// One step of `color()`, also what `foreground_adjust` lists.
#[derive(Clone, Debug, PartialEq)]
pub enum Adjust {
    Alpha(f32),
    /// The other colour, the weight of the base, the space, and whether the
    /// alphas are blended too (`blenda`).
    Blend { other: Color, base: f32, space: Space, alpha: bool },
    Lightness(Change),
    Saturation(Change),
    MinContrast { background: Color, ratio: f32 },
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub enum Space {
    Rgb,
    Hsl,
    Hwb,
}

/// `l(20%)` sets, `l(+ 10%)` and `l(- 10%)` move.
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum Change {
    Set(f32),
    By(f32),
}

/// What a scheme's colours are read against: its variables.
pub struct Eval<'a> {
    pub variables: &'a Variables,
}

impl Eval<'_> {
    /// The colour this text means, or why it means none.
    pub fn color(&self, text: &str) -> Result<Color, String> {
        self.color_at(text, 0)
    }

    fn color_at(&self, text: &str, depth: usize) -> Result<Color, String> {
        if depth > MAX_DEPTH {
            return Err(format!("`{text}` refers to itself"));
        }
        let text = text.trim();
        if let Some(name) = call(text, "var") {
            let name = name.trim();
            let value = self
                .variables
                .get(name)
                .ok_or_else(|| format!("no variable `{name}`"))?;
            return self.color_at(value, depth + 1);
        }
        if let Some(inner) = call(text, "color") {
            let mut parts = words(inner).into_iter();
            let base = parts.next().ok_or("`color()` with nothing in it")?;
            let mut color = self.color_at(base, depth + 1)?;
            for part in parts {
                color = apply(color, &self.adjust_at(part, depth + 1)?);
            }
            return Ok(quantised(color));
        }
        csscolorparser::parse(text).map_err(|err| format!("`{text}`: {err}"))
    }

    /// A space-separated list of adjusters, as `foreground_adjust` holds.
    pub fn adjusts(&self, text: &str) -> Result<Vec<Adjust>, String> {
        words(text).into_iter().map(|word| self.adjust_at(word, 0)).collect()
    }

    fn adjust_at(&self, text: &str, depth: usize) -> Result<Adjust, String> {
        let open = text.find('(').ok_or_else(|| format!("`{text}` is not an adjuster"))?;
        let name = &text[..open];
        let args = call(text, name).ok_or_else(|| format!("`{text}` is not an adjuster"))?;
        let args = words(args);
        let bad = || format!("`{text}` is not an adjuster Sublime reads");
        Ok(match name {
            "alpha" | "a" => match args.as_slice() {
                [value] => Adjust::Alpha(amount(value).ok_or_else(bad)?),
                _ => return Err(bad()),
            },
            "blend" | "blenda" => {
                let (other, base, space) = match args.as_slice() {
                    [other, base] => (other, base, Space::Rgb),
                    [other, base, space] => (other, base, match *space {
                        "rgb" => Space::Rgb,
                        "hsl" => Space::Hsl,
                        "hwb" => Space::Hwb,
                        _ => return Err(bad()),
                    }),
                    _ => return Err(bad()),
                };
                Adjust::Blend {
                    other: self.color_at(other, depth + 1)?,
                    base: percent(base).ok_or_else(bad)?,
                    space,
                    alpha: name == "blenda",
                }
            }
            "lightness" | "l" => Adjust::Lightness(change(&args).ok_or_else(bad)?),
            "saturation" | "s" => Adjust::Saturation(change(&args).ok_or_else(bad)?),
            "min-contrast" => match args.as_slice() {
                [background, ratio] => Adjust::MinContrast {
                    background: self.color_at(background, depth + 1)?,
                    ratio: ratio.parse().map_err(|_| bad())?,
                },
                _ => return Err(bad()),
            },
            _ => return Err(bad()),
        })
    }
}

/// Apply one adjuster.
pub fn apply(color: Color, adjust: &Adjust) -> Color {
    match *adjust {
        Adjust::Alpha(a) => Color::new(color.r, color.g, color.b, a.clamp(0.0, 1.0)),
        Adjust::Blend { other, base, space, alpha } => {
            let t = 1.0 - base.clamp(0.0, 1.0);
            let a = match alpha {
                true => color.a + (other.a - color.a) * t,
                false => color.a,
            };
            let mixed = match space {
                Space::Rgb => Color::new(
                    color.r + (other.r - color.r) * t,
                    color.g + (other.g - color.g) * t,
                    color.b + (other.b - color.b) * t,
                    a,
                ),
                Space::Hsl => {
                    let [h1, s1, l1, _] = color.to_hsla();
                    let [h2, s2, l2, _] = other.to_hsla();
                    let h = hue(h1, s1, h2, s2, t);
                    Color::from_hsla(h, s1 + (s2 - s1) * t, l1 + (l2 - l1) * t, a)
                }
                Space::Hwb => {
                    let [h1, w1, b1, _] = color.to_hwba();
                    let [h2, w2, b2, _] = other.to_hwba();
                    let h = hue(h1, 1.0 - w1 - b1, h2, 1.0 - w2 - b2, t);
                    Color::from_hwba(h, w1 + (w2 - w1) * t, b1 + (b2 - b1) * t, a)
                }
            };
            mixed.clamp()
        }
        Adjust::Lightness(change) => {
            let [h, s, l, a] = color.to_hsla();
            Color::from_hsla(h.nan_to_zero(), s, changed(l, change), a)
        }
        Adjust::Saturation(change) => {
            let [h, s, l, a] = color.to_hsla();
            Color::from_hsla(h.nan_to_zero(), changed(s, change), l, a)
        }
        Adjust::MinContrast { background, ratio } => min_contrast(color, background, ratio),
    }
}

/// The colour a channel lands on once it is a byte, as Sublime stores one.
pub fn quantised(color: Color) -> Color {
    let [r, g, b, a] = color.clamp().to_rgba8();
    Color::from_rgba8(r, g, b, a)
}

/// `color` drawn over the opaque `under`, as Sublime pre-blends a translucent
/// foreground: truncated, not rounded.
pub fn over(color: [u8; 4], under: [u8; 4]) -> [u8; 4] {
    let t = color[3] as f64 / 255.0;
    let mix = |a: u8, b: u8| (a as f64 * t + b as f64 * (1.0 - t) + 1e-9).floor() as u8;
    [mix(color[0], under[0]), mix(color[1], under[1]), mix(color[2], under[2]), 255]
}

/// The hue between two, the short way round; a grey has no hue of its own.
fn hue(h1: f32, s1: f32, h2: f32, s2: f32, t: f32) -> f32 {
    let (h1, h2) = match (h1.is_nan() || s1 <= 0.0, h2.is_nan() || s2 <= 0.0) {
        (true, true) => (0.0, 0.0),
        (true, false) => (h2, h2),
        (false, true) => (h1, h1),
        (false, false) => (h1, h2),
    };
    let mut d = h2 - h1;
    if d > 180.0 {
        d -= 360.0;
    } else if d < -180.0 {
        d += 360.0;
    }
    (h1 + d * t).rem_euclid(360.0)
}

fn changed(value: f32, change: Change) -> f32 {
    match change {
        Change::Set(v) => v,
        Change::By(d) => value + d,
    }
    .clamp(0.0, 1.0)
}

/// The least change of lightness that gets `color` to `ratio` against
/// `background`: lighter on a dark background, darker on a light one, and as
/// far as it goes when that is not far enough.
fn min_contrast(color: Color, background: Color, ratio: f32) -> Color {
    let bg = luminance(background);
    let passes = |c: Color| contrast(luminance(quantised(c)), bg) >= ratio;
    if passes(color) {
        return color;
    }
    let [h, s, l, a] = color.to_hsla();
    let h = h.nan_to_zero();
    let at = |l: f32| Color::from_hsla(h, s, l, a);
    let lighten = bg < 0.5;
    // Lightness only moves the colour one way in luminance, so the boundary
    // can be bisected; the end of the range is the answer when nothing passes.
    let (mut fail, mut pass) = match lighten {
        true => (l, 1.0),
        false => (l, 0.0),
    };
    if !passes(at(pass)) {
        return at(pass);
    }
    for _ in 0..24 {
        let mid = (fail + pass) / 2.0;
        match passes(at(mid)) {
            true => pass = mid,
            false => fail = mid,
        }
    }
    at(pass)
}

fn luminance(color: Color) -> f32 {
    let channel = |c: f32| match c <= 0.04045 {
        true => c / 12.92,
        false => ((c + 0.055) / 1.055).powf(2.4),
    };
    0.2126 * channel(color.r) + 0.7152 * channel(color.g) + 0.0722 * channel(color.b)
}

fn contrast(a: f32, b: f32) -> f32 {
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

trait NanToZero {
    fn nan_to_zero(self) -> f32;
}

impl NanToZero for f32 {
    fn nan_to_zero(self) -> f32 {
        if self.is_nan() { 0.0 } else { self }
    }
}

/// The inside of `name(…)` when `text` is exactly that call.
fn call<'t>(text: &'t str, name: &str) -> Option<&'t str> {
    let rest = text.strip_prefix(name)?.trim_start();
    let inner = rest.strip_prefix('(')?.strip_suffix(')')?;
    // `var(a) l(…)` starts and ends right and is two calls, not one.
    let mut depth = 0i32;
    for c in inner.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        if depth < 0 {
            return None;
        }
    }
    (depth == 0).then_some(inner)
}

/// Split on whitespace and commas outside parentheses.
fn words(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = None;
    for (i, c) in text.char_indices() {
        let split = depth == 0 && (c.is_whitespace() || c == ',');
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        match (split, start) {
            (true, Some(s)) => {
                out.push(&text[s..i]);
                start = None;
            }
            (false, None) => start = Some(i),
            _ => {}
        }
    }
    if let Some(s) = start {
        out.push(&text[s..]);
    }
    out
}

/// `50%` or `0.5`.
fn amount(text: &str) -> Option<f32> {
    match text.strip_suffix('%') {
        Some(p) => p.trim().parse::<f32>().ok().map(|p| p / 100.0),
        None => text.parse().ok(),
    }
}

/// A percentage, and only a percentage.
fn percent(text: &str) -> Option<f32> {
    text.strip_suffix('%')?.trim().parse::<f32>().ok().map(|p| p / 100.0)
}

/// `20%`, `+ 10%`, `- 10%` (the sign may touch the number).
fn change(args: &[&str]) -> Option<Change> {
    let joined = args.concat();
    match joined.chars().next()? {
        '+' => Some(Change::By(percent(&joined[1..])?)),
        '-' => Some(Change::By(-percent(&joined[1..])?)),
        _ => Some(Change::Set(percent(&joined)?)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(c: Color) -> String {
        let [r, g, b, a] = quantised(c).to_rgba8();
        format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
    }

    #[test]
    fn a_call_is_one_call() {
        assert_eq!(call("var(a)", "var"), Some("a"));
        assert_eq!(call("var(a) l(+ 1%)", "var"), None);
        assert_eq!(
            words("var(a) blend(#fff 50% hsl), l(+ 10%)"),
            ["var(a)", "blend(#fff 50% hsl)", "l(+ 10%)"]
        );
    }

    #[test]
    fn variables_nest_and_cycles_are_reported() {
        let vars: Variables = [("a", "var(b)"), ("b", "#ff0000"), ("x", "var(y)"), ("y", "var(x)")]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let eval = Eval { variables: &vars };
        assert_eq!(hex(eval.color("var(a)").unwrap()), "#ff0000ff");
        assert!(eval.color("var(x)").is_err());
        assert!(eval.color("var(nope)").is_err());
        assert!(eval.color("color(#808080 l(* 1.5))").is_err(), "Sublime refuses `*`");
    }
}
