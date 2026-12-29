//! A pattern that can be told to stop looking.
//!
//! The engine reads on until it finds a match, and nothing can be said to it
//! meanwhile. So it is given so long at a time, and when that was not enough
//! goes on from place to place, each asked whether a match starts there.

use std::time::{Duration, Instant};

use ferroni::SearchOptions;
use ferroni::encodings::utf8::ONIG_ENCODING_UTF8;
use ferroni::oniguruma::{ONIG_MISMATCH, ONIG_OPTION_CAPTURE_GROUP, ONIG_OPTION_FIND_NOT_EMPTY, ONIG_OPTION_NONE, RegexType};
use ferroni::regexec::onig_match;

/// How long a search goes on before it is asked whether to, at first and at most.
const SLICE: (Duration, Duration) = (Duration::from_millis(100), Duration::from_millis(500));

/// How many places are tried between two looks at the clock.
const PLACES: usize = 64;

pub struct Stoppable {
    timed: ferroni::Regex,
    placed: RegexType,
}

impl std::fmt::Debug for Stoppable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Stoppable").field(&self.timed).finish()
    }
}

impl Stoppable {
    /// Read as `syntect` reads it. `None` where that cannot be.
    pub fn new(pattern: &str, may_be_empty: bool) -> Option<Stoppable> {
        let options = match may_be_empty {
            true => ONIG_OPTION_CAPTURE_GROUP,
            false => ONIG_OPTION_CAPTURE_GROUP | ONIG_OPTION_FIND_NOT_EMPTY,
        };
        Some(Stoppable {
            timed: ferroni::Regex::builder(pattern).option(options).build().ok()?,
            placed: ferroni::regcomp::onig_new(pattern.as_bytes(), options, &ONIG_ENCODING_UTF8, &ferroni::regsyntax::OnigSyntaxOniguruma).ok()?,
        })
    }

    /// Where the first match from byte `from` on starts, unless `go` says to stop.
    pub fn first(&self, text: &str, from: usize, go: &impl Fn() -> bool) -> Option<usize> {
        self.first_within(text, from, SLICE, go)
    }

    fn first_within(&self, text: &str, mut from: usize, (mut slice, most): (Duration, Duration), go: &impl Fn() -> bool) -> Option<usize> {
        while from <= text.len() && go() {
            match self.timed.find_at_with(text, from, SearchOptions::new().timeout(slice)) {
                Ok(found) => return found.map(|found| found.start()),
                Err(ferroni::RegexError::TimeLimitOver) => {}
                // It gave up, which is no match here as everywhere.
                Err(_) => return None,
            }
            let until = Instant::now() + slice;
            while from <= text.len() && go() && Instant::now() < until {
                for _ in 0..PLACES {
                    match onig_match(&self.placed, text.as_bytes(), text.len(), from, None, ONIG_OPTION_NONE).0 {
                        0.. => return Some(from),
                        ONIG_MISMATCH => {}
                        _ => return None,
                    }
                    let c = text[from..].chars().next()?;
                    from += c.len_utf8();
                }
            }
            slice = (slice * 2).min(most);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Where the time runs out changes nothing of what is found.
    #[test]
    fn it_finds_what_the_engine_finds() {
        let long = format!("{}\nab\r\nñb", "a".repeat(3000));
        for pattern in [r"a[^b]*c", r"a[^\n]*?\nab", r"(?<=\n)ñ", r"a+$", r"b", r"(?:a+)+b", r"z*"] {
            for may_be_empty in [false, true] {
                let regex = syntect::parsing::Regex::new(pattern.into());
                let stoppable = Stoppable::new(pattern, may_be_empty).unwrap();
                for from in [0, 1500, long.len() - 3, long.len()] {
                    let mut region = syntect::parsing::Region::new();
                    let is_found = regex.search(&long, from, long.len(), Some(&mut region), may_be_empty);
                    let expected = is_found.then(|| region.pos(0).unwrap().0);
                    for slice in [Duration::from_millis(1), Duration::from_secs(60)] {
                        assert_eq!(stoppable.first_within(&long, from, (slice, slice), &|| true), expected, "{pattern} from {from}");
                    }
                }
            }
        }
    }

    #[test]
    fn it_stops_when_it_is_told_to() {
        let text = "ab".repeat(400_000);
        let stoppable = Stoppable::new(r"(?m)a.*c", false).unwrap();
        let began = Instant::now();
        let is_wanted = || began.elapsed() < Duration::from_millis(50);
        assert_eq!(stoppable.first(&text, 0, &is_wanted), None);
        assert!(began.elapsed() < Duration::from_secs(10), "{:?}", began.elapsed());
    }
}
