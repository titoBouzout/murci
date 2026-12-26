//! Text as a pattern is asked of it, and where each place in it is in the text
//! itself: a line break is one character whichever way it is written, and,
//! where accents do not count, a letter is the letter under its accents.

use std::borrow::Cow;

use icu_normalizer::properties::{CanonicalDecompositionBorrowed, Decomposed};
use icu_normalizer::ComposingNormalizerBorrowed;

/// The marks that sit on a letter in the alphabets that call them accents. The
/// others — a vowel in Thai, the voicing of a kana — are letters to a reader.
const ACCENTS: std::ops::RangeInclusive<char> = '\u{300}'..='\u{36f}';

pub struct Haystack<'t> {
    pub text: Cow<'t, str>,
    /// Where the two stop running side by side: from this byte here on, it is
    /// that byte there.
    turns: Vec<(usize, usize)>,
}

impl<'t> Haystack<'t> {
    /// Text asked as it is.
    pub fn same(text: &'t str) -> Haystack<'t> {
        Haystack { text: Cow::Borrowed(text), turns: Vec::new() }
    }

    pub fn new(original: Cow<'t, str>, any_accent: bool) -> Haystack<'t> {
        let is_same = memchr::memchr(b'\r', original.as_bytes()).is_none() && (!any_accent || original.is_ascii());
        if is_same {
            return Haystack { text: original, turns: Vec::new() };
        }
        let mut text = String::with_capacity(original.len());
        let mut turns: Vec<(usize, usize)> = Vec::new();
        let mut chars = original.char_indices().peekable();
        while let Some((_, c)) = chars.next() {
            match c {
                '\r' => {
                    chars.next_if(|(_, next)| *next == '\n');
                    text.push('\n');
                }
                _ if any_accent && ACCENTS.contains(&c) => {}
                _ if any_accent => text.push(bare(c)),
                _ => text.push(c),
            }
            let there = chars.peek().map_or(original.len(), |(at, _)| *at);
            let last = turns.last().copied().unwrap_or_default();
            if there - last.1 != text.len() - last.0 {
                turns.pop_if(|(here, _)| *here == text.len());
                turns.push((text.len(), there));
            }
        }
        Haystack { text: text.into(), turns }
    }

    /// The byte of the original that byte `at` of this is.
    pub fn original(&self, at: usize) -> usize {
        let before = self.turns.partition_point(|(here, _)| *here <= at);
        let (here, there) = before.checked_sub(1).map_or((0, 0), |turn| self.turns[turn]);
        there + (at - here)
    }

    /// The byte of this that byte `at` of the original is.
    pub fn at(&self, at: usize) -> usize {
        let before = self.turns.partition_point(|(_, there)| *there <= at);
        let (here, there) = before.checked_sub(1).map_or((0, 0), |turn| self.turns[turn]);
        let next = self.turns.get(before).map_or(self.text.len(), |(here, _)| *here);
        (here + (at - there)).min(next)
    }
}

/// The letter under the accents of one, or the character itself.
fn bare(c: char) -> char {
    if c.is_ascii() {
        return c;
    }
    let mut letter = c;
    loop {
        match CanonicalDecompositionBorrowed::new().decompose(letter) {
            Decomposed::Expansion(under, mark) if ACCENTS.contains(&mark) => letter = under,
            _ => return letter,
        }
    }
}

/// A name with each accent in its letter. A disk may keep the two apart, as Macs
/// often do, and nobody types them so.
pub fn composed(name: &str) -> Cow<'_, str> {
    match name.is_ascii() {
        true => Cow::Borrowed(name),
        false => ComposingNormalizerBorrowed::new_nfc().normalize(name),
    }
}

/// What a text is put in order by: a letter with an accent goes with the letter
/// it is, and not after z. Same texts and no others are equal, by the second.
pub fn order(text: &str) -> (Cow<'_, str>, &str) {
    let ordered = match text.is_ascii() {
        true => Cow::Borrowed(text),
        false => Cow::Owned(text.chars().filter(|c| !ACCENTS.contains(c)).fold(String::with_capacity(text.len()), |mut out, c| {
            match letters(c) {
                Some(letters) => out.push_str(letters),
                None => out.push(ordered(c)),
            }
            out
        })),
    };
    (ordered, text)
}

/// The letter one is put in order as. A short и is a letter of its own, in its
/// place already; `ё` is not in the place it has.
fn ordered(c: char) -> char {
    match c {
        'й' | 'Й' => c,
        _ => bare(c),
    }
}

/// Letters no accent makes, by what a dictionary has them with.
fn letters(c: char) -> Option<&'static str> {
    Some(match c {
        'æ' => "ae",
        'Æ' => "AE",
        'œ' => "oe",
        'Œ' => "OE",
        'ß' => "ss",
        'ẞ' => "SS",
        'ø' => "o",
        'Ø' => "O",
        'đ' | 'ð' => "d",
        'Đ' | 'Ð' => "D",
        'ł' => "l",
        'Ł' => "L",
        'ħ' => "h",
        'Ħ' => "H",
        'ı' => "i",
        'þ' => "th",
        'Þ' => "TH",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accented_letters_are_put_with_their_letter() {
        let sorted = |words: &str| {
            let mut words: Vec<&str> = words.split(' ').collect();
            words.sort_by_cached_key(|word| order(word));
            words.join(" ")
        };
        assert_eq!(sorted("zebra élan eel Éa Eb elan fig e\u{301}lan"), "Éa Eb eel elan e\u{301}lan élan fig zebra");
        assert_eq!(sorted("Łódź Lublin Mława øre orm æble af zoo Straße Strasse"), "Łódź Lublin Mława Strasse Straße æble af øre orm zoo");
        assert_eq!(sorted("я ёж еж й и к е"), "е еж ёж и й к я");
        assert_eq!(sorted("Z a B"), "B Z a", "capitals as they were");
        // Only the same text is the same.
        assert!(order("e\u{301}") != order("é") && order("Straße") != order("Strasse"));
    }

    #[test]
    fn a_letter_is_what_is_under_its_accents() {
        for (accented, letter) in [('é', 'e'), ('Ñ', 'N'), ('ǖ', 'u'), ('ệ', 'e'), ('ё', 'е'), ('ά', 'α'), ('ø', 'ø'), ('が', 'が'), ('한', '한'), ('e', 'e')] {
            assert_eq!(bare(accented), letter);
        }
    }

    /// Every place leads to the one it came from, and back.
    #[test]
    fn a_place_is_the_same_place_in_the_original() {
        let original = "caf\u{e9}\r\ne\u{301}\u{302}x\ry\n";
        let hay = Haystack::new(original.into(), true);
        assert_eq!(hay.text, "cafe\nex\ny\n");
        let there = |part: &str| {
            let at = hay.text.find(part).unwrap();
            &original[hay.original(at)..hay.original(at + part.len())]
        };
        assert_eq!(there("cafe"), "caf\u{e9}");
        assert_eq!(there("\n"), "\r\n");
        assert_eq!(there("ex"), "e\u{301}\u{302}x");
        assert_eq!(there("x\ny"), "x\ry");
        for at in 0..=hay.text.len() {
            assert_eq!(hay.at(hay.original(at)), at);
        }
        assert_eq!(Haystack::new("\u{301}e".into(), true).original(0), 2);
        // Where accents count, only the breaks are folded.
        assert_eq!(Haystack::new(original.into(), false).text, "caf\u{e9}\ne\u{301}\u{302}x\ny\n");
    }
}
