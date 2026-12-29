//! A font for a character nothing installed can draw, found off the UI thread.
//!
//! egui asks a [`FontProvider`] from inside text layout, which is on the UI
//! thread, and the system lookup eframe ships for it waits there for every
//! font on the machine to be enumerated and maps a file per answer. So the
//! provider egui is given here, [`Ask`], only posts the question and answers
//! "nothing" at once: the character is a box for the frames it takes to find
//! one, then `Action::GlyphFont` hands the font over and the fonts are rebuilt
//! with it (`ui::icon::install`). Bounded by what is on screen — egui asks
//! about a character when it lays one out, once per family per font set.
//!
//! The system is asked first, so a colour emoji font installed there draws
//! emoji in colour; the bundled monochrome Noto Emoji is the answer when it
//! has none, so an emoji is never a box.

use std::collections::HashSet;
use std::sync::Arc;

use crossbeam_channel::{Receiver, Sender};
use egui::epaint::text::{
    FallbackRequest, FontData, FontFamily, FontInsert, FontPriority, FontProvider,
    InsertFontFamily,
};

use crate::state::action::Action;

/// Noto Emoji, monochrome, compiled in. OFL-1.1: its licence is in
/// `assets/fonts/NotoEmoji-OFL.txt` and in the acknowledgements, and
/// `make emoji` refreshes it.
pub const EMOJI: &[u8] = include_bytes!("../../assets/fonts/NotoEmoji-Regular.ttf");
pub const EMOJI_LICENCE: &str = include_str!("../../assets/fonts/NotoEmoji-OFL.txt");
const EMOJI_NAME: &str = "noto-emoji";

/// How heavy a font found for a character is drawn, where it can vary.
const REGULAR: u16 = 400;

/// A character no installed font of `family` has: the cluster it starts, as
/// egui hands it over, since the font found must suit the whole of it.
pub struct Request {
    pub cluster: String,
    pub family: FontFamily,
}

/// What egui is given to ask: it posts the question and never waits.
pub struct Ask {
    tx: Sender<Request>,
}

impl FontProvider for Ask {
    fn font_for(&self, request: &FallbackRequest<'_>) -> Option<FontInsert> {
        let _ = self.tx.send(Request {
            cluster: request.cluster.to_string(),
            family: request.family.clone(),
        });
        None
    }
}

pub struct GlyphsHandle {
    tx: Sender<Request>,
}

impl GlyphsHandle {
    /// The provider to give egui, posting to this worker.
    pub fn provider(&self) -> Arc<dyn FontProvider> {
        Arc::new(Ask { tx: self.tx.clone() })
    }
}

pub fn spawn(actions: Sender<Action>) -> GlyphsHandle {
    let (tx, rx) = crossbeam_channel::unbounded();
    std::thread::Builder::new()
        .name("glyphs-worker".into())
        .spawn(move || {
            // Made on the first question, not at startup: it enumerates the
            // system's fonts, and a session may never ask one.
            let system = std::cell::OnceCell::new();
            run(rx, actions, |request| {
                system
                    .get_or_init(egui_system_font_provider::SystemFontProvider::new)
                    .font_for(request)
            });
        })
        .expect("spawn glyphs worker");
    GlyphsHandle { tx }
}

/// Answers each request once: a character already asked about in a family
/// is skipped, and a font already handed over for a family is not sent again,
/// because the rebuild that installs it asks about every character still
/// missing once more.
fn run(
    rx: Receiver<Request>,
    actions: Sender<Action>,
    system: impl Fn(&FallbackRequest<'_>) -> Option<FontInsert>,
) {
    let mut asked: HashSet<(FontFamily, char)> = HashSet::new();
    let mut sent: HashSet<(FontFamily, String)> = HashSet::new();
    while let Ok(request) = rx.recv() {
        let Some(first) = request.cluster.chars().next() else {
            continue;
        };
        if !asked.insert((request.family.clone(), first)) {
            continue;
        }
        let _task = crate::state::progress::Work::new("Looking for a font").passing().start(&actions);
        let Some(font) = find(&request, &system) else {
            continue;
        };
        if !sent.insert((request.family.clone(), font.name.clone())) {
            continue;
        }
        if actions.send(Action::GlyphFont(font)).is_err() {
            break;
        }
    }
}

/// The system's font for the cluster, else the bundled emoji font when it has
/// the character, installed in the family that asked and nowhere else.
fn find(
    request: &Request,
    system: &impl Fn(&FallbackRequest<'_>) -> Option<FontInsert>,
) -> Option<FontInsert> {
    let asking = FallbackRequest { cluster: &request.cluster, family: &request.family };
    let first = request.cluster.chars().next()?;
    let (name, data) = match system(&asking) {
        Some(found) => (found.name, crate::workers::fonts::at_weight(found.data, REGULAR)?),
        None if emoji_has(first) => (EMOJI_NAME.to_string(), FontData::from_static(EMOJI)),
        None => return None,
    };
    Some(FontInsert::new(
        &name,
        data,
        vec![InsertFontFamily { family: request.family.clone(), priority: FontPriority::Lowest }],
    ))
}

/// Whether the bundled emoji font has a glyph for `c`.
fn emoji_has(c: char) -> bool {
    use skrifa::MetadataProvider as _;
    skrifa::FontRef::new(EMOJI).is_ok_and(|font| font.charmap().map(c).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(tx: &Sender<Request>, cluster: &str, family: FontFamily) {
        tx.send(Request { cluster: cluster.into(), family }).unwrap();
    }

    /// Runs the worker over what was asked, with `system` standing in for the
    /// machine's fonts, and returns what it handed over.
    fn answers(
        asked: &[(&str, FontFamily)],
        system: impl Fn(&FallbackRequest<'_>) -> Option<FontInsert>,
    ) -> Vec<(String, Vec<FontFamily>)> {
        let (tx, rx) = crossbeam_channel::unbounded();
        let (out, inbox) = crossbeam_channel::unbounded();
        for (cluster, family) in asked {
            ask(&tx, cluster, family.clone());
        }
        drop(tx);
        run(rx, out, system);
        inbox
            .try_iter()
            .filter_map(|action| match action {
                Action::GlyphFont(font) => {
                    Some((font.name, font.families.into_iter().map(|f| f.family).collect()))
                }
                Action::Task { .. } => None,
                _ => panic!("the worker only ever hands over a font"),
            })
            .collect()
    }

    /// The emoji the old bundled font had no glyph for — Unicode 11 to 16,
    /// a skin tone, the joiner — are all in the one that ships now.
    #[test]
    fn the_bundled_emoji_font_has_the_new_ones() {
        for c in ['😀', '🥺', '🫠', '🫨', '🫩', '🏽', '\u{200d}', '\u{fe0f}', '🇫'] {
            assert!(emoji_has(c), "{c:?} ({:x})", c as u32);
        }
        assert!(!emoji_has('a'), "a letter is the text font's");
    }

    /// With nothing on the machine, an emoji still gets a font and a letter
    /// does not get the emoji one.
    #[test]
    fn with_no_system_font_an_emoji_gets_the_bundled_one() {
        let got = answers(
            &[("🫠", FontFamily::Monospace), ("\u{e000}", FontFamily::Monospace)],
            |_| None,
        );
        assert_eq!(got, [(EMOJI_NAME.to_string(), vec![FontFamily::Monospace])]);
    }

    /// The system is asked first: a colour emoji font installed there is the
    /// one that draws, not the bundled monochrome one.
    #[test]
    fn the_system_font_comes_before_the_bundled_one() {
        let got = answers(&[("🫠", FontFamily::Proportional)], |request| {
            Some(FontInsert::new(
                "system:Color Emoji",
                FontData::from_static(EMOJI),
                vec![InsertFontFamily {
                    family: request.family.clone(),
                    priority: FontPriority::Lowest,
                }],
            ))
        });
        assert_eq!(got, [("system:Color Emoji".to_string(), vec![FontFamily::Proportional])]);
    }

    /// One that can vary starts at its lightest, as the CJK fonts of some systems do.
    #[test]
    fn a_font_that_can_vary_is_found_at_its_regular_weight() {
        use crate::workers::fonts::tests::{hack, variable};
        let request = Request { cluster: "a".into(), family: FontFamily::Monospace };
        let found = find(&request, &|_| Some(FontInsert::new("system:varies", FontData::from_owned(variable(&hack())), vec![]))).unwrap();
        assert_eq!(found.data.tweak.coords, egui::epaint::text::VariationCoords::new([(b"wght", 400.0)]));
    }

    /// A character asked about again — every rebuild asks about what is still
    /// missing — is not looked up twice, and a font already handed over to a
    /// family is not handed over again for its next character. Another family
    /// is another chain, and gets it too.
    #[test]
    fn each_question_is_answered_once() {
        let looked_up = std::cell::Cell::new(0);
        let got = answers(
            &[
                ("😀", FontFamily::Monospace),
                ("😀", FontFamily::Monospace),
                ("🫠", FontFamily::Monospace),
                ("😀", FontFamily::Proportional),
            ],
            |_| {
                looked_up.set(looked_up.get() + 1);
                None
            },
        );
        assert_eq!(looked_up.get(), 3);
        assert_eq!(
            got,
            [
                (EMOJI_NAME.to_string(), vec![FontFamily::Monospace]),
                (EMOJI_NAME.to_string(), vec![FontFamily::Proportional]),
            ]
        );
    }

    /// egui's side of it never waits: the question is posted and the answer,
    /// for now, is none.
    #[test]
    fn the_provider_posts_and_answers_nothing() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let ask = Ask { tx };
        let family = FontFamily::Monospace;
        let answer = ask.font_for(&FallbackRequest { cluster: "🫠", family: &family });
        assert!(answer.is_none());
        let posted = rx.try_recv().unwrap();
        assert_eq!((posted.cluster.as_str(), posted.family), ("🫠", FontFamily::Monospace));
    }

    /// What the text's own font lacks, the system has, in a font that draws it.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_system_has_a_font_for_what_people_write() {
        use skrifa::MetadataProvider as _;
        let provider = egui_system_font_provider::SystemFontProvider::new();
        for cluster in ["文", "あ", "한", "ع", "ש", "ก", "∮", "😀"] {
            let request = Request { cluster: cluster.into(), family: FontFamily::Monospace };
            let font = find(&request, &|asked| provider.font_for(asked)).unwrap_or_else(|| panic!("no font for {cluster}"));
            let c = cluster.chars().next().unwrap();
            let has = skrifa::FontRef::from_index((*font.data.font).as_ref(), font.data.index).unwrap().charmap().map(c).is_some();
            assert!(has, "{} does not have {cluster}", font.name);
        }
    }
}
