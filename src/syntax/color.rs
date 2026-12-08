//! What a colour written in a file *is*, and how to write one back the way it
//! was found.
//!
//! The colourer says *where* a colour is — a scope stack is what marks
//! `#ff8800` as a colour and `#include` as a directive — and this says what it
//! comes to. Two questions, deliberately apart: the selector that finds
//! candidates is in `settings.json` and can be pointed at a syntax nobody here
//! has heard of, and everything it points at arrives here, where it is either
//! understood or ignored. A selector aimed too wide costs a failed parse of a
//! short string, never a wrong swatch on screen.
//!
//! Reading is `csscolorparser`'s: every notation CSS provides, including the
//! ones that are a colour space rather than a triple — `lab`, `oklch`,
//! `color(…)` — and the relative forms. Writing is ours, because the crate
//! answers in whichever notation you ask for and the answer this editor owes
//! is *the one that was already there*: hex stays hex, at the digits and the
//! case it had; `rgb(1 2 3)` keeps its spaces; a name stays a name when the
//! new colour has one. A picker that replied in `#rrggbb` every time would
//! rewrite a stylesheet's vocabulary a swatch at a time.

/// A colour found in the text: what it is, and how it was written.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct Value {
    /// Straight (not premultiplied) sRGB, alpha last.
    pub rgba: [u8; 4],
    pub notation: Notation,
}

/// The shape the text had, kept so a value written back keeps it.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Notation {
    /// `#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`.
    Hex { digits: u8, upper: bool },
    /// A colour function, and the choices its arguments made.
    Func {
        kind: Func,
        /// Whether the source separated its arguments with commas. The two
        /// spellings are the same colour, and a stylesheet is usually written
        /// in one of them.
        commas: bool,
        /// Whether the source carried an alpha argument at all. A picked
        /// colour that is not opaque grows one whatever this says; an opaque
        /// one keeps the source's answer rather than gaining `, 1`.
        alpha: bool,
        /// Whether the r/g/b arguments were percentages. Only `rgb` has the
        /// choice; the others are percentages or angles by definition.
        percent: bool,
    },
    /// One of the CSS colour keywords, or `transparent`.
    Name,
    /// Read, and not ours to rewrite: a relative colour (`rgb(from …)`), whose
    /// value is a *relationship* to another colour that replacing the text
    /// would quietly throw away — and anything else understood by the parser
    /// that has no notation here to answer in. The swatch is drawn; the picker
    /// says no.
    Other,
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Func {
    Rgb,
    Hsl,
    Hwb,
    Lab,
    Lch,
    Oklab,
    Oklch,
}

/// Read one candidate run. `None` is the answer for everything that merely sat
/// inside a scope the selector matched — `url(…)`, `calc(…)`, an identifier
/// that is not a colour keyword.
pub fn parse(text: &str) -> Option<Value> {
    let text = text.trim();
    // The three shapes a CSS colour has. Cheap, and it is also what keeps a
    // bare word out: the parser accepts hex with no `#`, so an unlucky
    // identifier — `dedede`, `bad` — would otherwise be a colour.
    let hex = text.starts_with('#');
    let func = text.ends_with(')');
    let word = !text.is_empty() && text.bytes().all(|b| b.is_ascii_alphabetic());
    if !(hex || func || word) {
        return None;
    }
    let color = csscolorparser::parse(text).ok()?;
    // A word is a colour only if it is a *keyword*. The parser reads hex with
    // no `#` too, and that turns `dedede` and `bad` into colours — which they
    // are not, in any language: nothing writes a colour that way.
    if word && color.name().is_none() && !text.eq_ignore_ascii_case("transparent") {
        return None;
    }
    Some(Value {
        rgba: color.to_rgba8(),
        notation: notation(text, hex, func),
    })
}

/// What the text looked like. Read off the source rather than out of the
/// parsed value, because that is the whole point: the value is a colour and
/// says nothing about how somebody chose to write it down.
fn notation(text: &str, hex: bool, func: bool) -> Notation {
    if hex {
        let digits = &text[1..];
        return Notation::Hex {
            digits: digits.len() as u8,
            upper: digits.bytes().any(|c| c.is_ascii_uppercase()),
        };
    }
    if !func {
        return Notation::Name;
    }
    let Some(open) = text.find('(') else {
        return Notation::Other;
    };
    let name = text[..open].trim().to_ascii_lowercase();
    let (kind, named_alpha) = match name.as_str() {
        "rgb" => (Func::Rgb, false),
        "rgba" => (Func::Rgb, true),
        "hsl" => (Func::Hsl, false),
        "hsla" => (Func::Hsl, true),
        "hwb" => (Func::Hwb, false),
        "lab" => (Func::Lab, false),
        "lch" => (Func::Lch, false),
        "oklab" => (Func::Oklab, false),
        "oklch" => (Func::Oklch, false),
        _ => return Notation::Other,
    };
    let inner = text[open + 1..text.len() - 1].trim();
    // A relative colour says "this one, but lighter". There is no writing a
    // flat triple over that without deleting the relationship.
    if inner
        .split([' ', '\t'])
        .next()
        .is_some_and(|w| w.eq_ignore_ascii_case("from"))
    {
        return Notation::Other;
    }
    let args: Vec<&str> = inner
        .split([',', '/', ' ', '\t'])
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .collect();
    Notation::Func {
        kind,
        commas: inner.contains(','),
        alpha: named_alpha || args.len() > 3,
        percent: kind == Func::Rgb && args.iter().take(3).any(|a| a.ends_with('%')),
    }
}

/// Write a colour in the notation it was found in. `None` when that notation
/// is not ours to write — see [`Notation::Other`].
pub fn format(rgba: [u8; 4], notation: Notation) -> Option<String> {
    let [r, g, b, a] = rgba;
    let color = csscolorparser::Color::from_rgba8(r, g, b, a);
    match notation {
        Notation::Hex { digits, upper } => {
            // The digit count is kept when it can still say this colour, and
            // widened when it cannot: `#abc` picked to a value with no short
            // form becomes `#aabbcd`, not a lie in three digits.
            let halves = |c: u8| c >> 4 == c & 0xf;
            let alpha = a != 255 || digits == 4 || digits == 8;
            let short =
                digits <= 4 && halves(r) && halves(g) && halves(b) && (!alpha || halves(a));
            let channels: &[u8] = if alpha { &[r, g, b, a] } else { &[r, g, b] };
            let mut out = String::from("#");
            for c in channels {
                match short {
                    true => out.push_str(&format!("{:x}", c >> 4)),
                    false => out.push_str(&format!("{c:02x}")),
                }
            }
            Some(match upper {
                true => out.to_ascii_uppercase(),
                false => out,
            })
        }
        Notation::Func {
            kind,
            commas,
            alpha,
            percent,
        } => {
            let alpha = alpha || a != 255;
            // The colour spaces are the crate's own spelling: they are written
            // one way, and a stylesheet that uses them is already writing them
            // that way.
            let (h, args) = match kind {
                Func::Lab => return Some(color.to_css_lab().to_string()),
                Func::Lch => return Some(color.to_css_lch().to_string()),
                Func::Oklab => return Some(color.to_css_oklab().to_string()),
                Func::Oklch => return Some(color.to_css_oklch().to_string()),
                Func::Rgb => (
                    "rgb",
                    match percent {
                        true => [r, g, b]
                            .iter()
                            .map(|c| format!("{}%", trim(*c as f32 / 255.0 * 100.0)))
                            .collect::<Vec<_>>(),
                        false => [r, g, b].iter().map(|c| c.to_string()).collect(),
                    },
                ),
                Func::Hsl => {
                    let [h, s, l, _] = color.to_hsla();
                    (
                        "hsl",
                        vec![
                            trim(h),
                            format!("{}%", trim(s * 100.0)),
                            format!("{}%", trim(l * 100.0)),
                        ],
                    )
                }
                Func::Hwb => {
                    let [h, w, bl, _] = color.to_hwba();
                    (
                        "hwb",
                        vec![
                            trim(h),
                            format!("{}%", trim(w * 100.0)),
                            format!("{}%", trim(bl * 100.0)),
                        ],
                    )
                }
            };
            // `rgba(…)` and `hsla(…)` are how a comma-separated stylesheet
            // spells an alpha; the space-separated form puts it after a slash
            // and keeps the plain name, which is what CSS itself says. `hwb`
            // has no `a` spelling in either.
            let name = match (alpha && commas, h) {
                (true, "rgb") => "rgba",
                (true, "hsl") => "hsla",
                _ => h,
            };
            let sep = if commas { ", " } else { " " };
            let body = args.join(sep);
            Some(match (alpha, commas) {
                (false, _) => format!("{name}({body})"),
                (true, true) => format!("{name}({body}, {})", trim(a as f32 / 255.0)),
                (true, false) => format!("{name}({body} / {})", trim(a as f32 / 255.0)),
            })
        }
        // A name for the colours that have one, and hex for the ones that do
        // not: a picker dragged off `red` has to write *something*, and the
        // nearest name would be a colour nobody chose.
        Notation::Name => Some(match (a, color.name()) {
            (0, None) if rgba == [0, 0, 0, 0] => "transparent".to_string(),
            (255, Some(name)) => name.to_string(),
            _ => format(
                rgba,
                Notation::Hex {
                    digits: if a == 255 { 6 } else { 8 },
                    upper: false,
                },
            )?,
        }),
        Notation::Other => None,
    }
}

/// A number as short as it can be said: `50` rather than `50.00`, `0.5` rather
/// than `0.50`. Two decimals is what a colour channel is worth.
fn trim(v: f32) -> String {
    let s = format!("{v:.2}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    match s.is_empty() || s == "-" {
        true => "0".to_string(),
        false => s.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_notation_css_provides_is_read() {
        let rgba = |t: &str| parse(t).map(|v| v.rgba);
        assert_eq!(rgba("#f80"), Some([255, 136, 0, 255]));
        assert_eq!(rgba("#FF8800"), Some([255, 136, 0, 255]));
        assert_eq!(rgba("#ff880080"), Some([255, 136, 0, 128]));
        assert_eq!(rgba("rgb(255, 136, 0)"), Some([255, 136, 0, 255]));
        assert_eq!(rgba("rgb(255 136 0 / 50%)"), Some([255, 136, 0, 128]));
        assert_eq!(rgba("rgb(100%, 0%, 0%)"), Some([255, 0, 0, 255]));
        assert_eq!(rgba("hsl(0, 100%, 50%)"), Some([255, 0, 0, 255]));
        assert_eq!(rgba("hsl(120deg 100% 25%)"), Some([0, 128, 0, 255]));
        assert_eq!(rgba("hwb(0 0% 0%)"), Some([255, 0, 0, 255]));
        assert_eq!(rgba("red"), Some([255, 0, 0, 255]));
        assert_eq!(rgba("transparent"), Some([0, 0, 0, 0]));
        assert!(rgba("oklch(0.7 0.1 30)").is_some());
    }

    /// The selector that finds candidates is deliberately wider than what is
    /// a colour, so everything else it points at has to be a plain no. The
    /// bare-hex forms matter most: the parser reads `dedede` as a colour, and
    /// a run of text is not one unless it is written as one.
    #[test]
    fn what_is_not_a_colour_is_not_read_as_one() {
        for text in [
            "url(foo.png)",
            "calc(100% - 4px)",
            "var(--x)",
            "translate(1px, 2px)",
            "#include",
            "#12345",
            "dedede",
            "bad",
            "1px",
            "",
        ] {
            assert!(parse(text).is_none(), "{text:?} is not a colour");
        }
    }

    /// A colour written back keeps the shape it was found in — that is the
    /// whole reason the notation is carried around at all.
    #[test]
    fn a_value_goes_back_the_way_it_was_written() {
        let round = |text: &str| {
            let v = parse(text).unwrap();
            format(v.rgba, v.notation).unwrap()
        };
        assert_eq!(round("#f80"), "#f80");
        assert_eq!(round("#FF8801"), "#FF8801");
        assert_eq!(round("rgb(255, 136, 0)"), "rgb(255, 136, 0)");
        assert_eq!(round("rgb(255 136 0)"), "rgb(255 136 0)");
        assert_eq!(round("rgba(255, 136, 0, 0.5)"), "rgba(255, 136, 0, 0.5)");
        assert_eq!(round("rgb(255 136 0 / 0.5)"), "rgb(255 136 0 / 0.5)");
        assert_eq!(round("hsl(0, 100%, 50%)"), "hsl(0, 100%, 50%)");
        assert_eq!(round("hwb(0 0% 0%)"), "hwb(0 0% 0%)");
        assert_eq!(round("rgb(100%, 0%, 0%)"), "rgb(100%, 0%, 0%)");
        assert_eq!(round("red"), "red");
    }

    /// And widens only when the shape cannot say the new colour.
    #[test]
    fn a_shape_that_cannot_say_the_colour_grows() {
        let hex3 = parse("#f80").unwrap().notation;
        assert_eq!(format([255, 136, 1, 255], hex3).unwrap(), "#ff8801");
        assert_eq!(format([255, 136, 0, 255], hex3).unwrap(), "#f80");
        // An alpha the source did not have is a reason to grow too.
        assert_eq!(format([255, 136, 0, 128], hex3).unwrap(), "#ff880080");
        // A name that is no longer a name is written as a colour.
        let name = parse("red").unwrap().notation;
        assert_eq!(format([255, 1, 0, 255], name).unwrap(), "#ff0100");
        assert_eq!(format([0, 128, 0, 255], name).unwrap(), "green");
        // An opaque `rgb()` gains an `a` and an argument when it stops being
        // opaque, in whichever spelling it was written in.
        let rgb = parse("rgb(1, 2, 3)").unwrap().notation;
        assert_eq!(format([1, 2, 3, 128], rgb).unwrap(), "rgba(1, 2, 3, 0.5)");
        let spaced = parse("rgb(1 2 3)").unwrap().notation;
        assert_eq!(format([1, 2, 3, 128], spaced).unwrap(), "rgb(1 2 3 / 0.5)");
    }

    /// A relative colour is a relationship, and a picker that answered it with
    /// a flat triple would delete the relationship. It previews and no more.
    #[test]
    fn a_relative_colour_is_read_but_never_written() {
        let value = parse("rgb(from red 255 g b)").expect("a colour");
        assert_eq!(value.notation, Notation::Other);
        assert_eq!(format(value.rgba, value.notation), None);
    }
}
