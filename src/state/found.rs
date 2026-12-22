//! What a find in files found, as the walk reports it, and the lines that
//! frame the tab it answers into. The tab itself, and how its lines stay the
//! lines of their files, is `state::linked`.

use std::path::PathBuf;

/// One line of a file, as the search found it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    /// Zero-based, as everything inside the editor counts lines.
    pub line: usize,
    pub text: String,
    /// Where the first match on it starts, in characters; `None` for a line of
    /// context, which holds no match.
    pub col: Option<usize>,
}

/// Every line one file contributes, in order: its matches, and the context
/// around them when context was asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileHits {
    pub path: PathBuf,
    pub lines: Vec<Line>,
    /// Matches, not lines: a line can hold several.
    pub matches: usize,
}

/// The question a tab of results answers. Replace All compares it with the
/// row before it rewrites anything, so it never acts on hits for another query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asked {
    pub query: String,
    pub regex: bool,
    pub case: bool,
    pub whole_word: bool,
    pub include: String,
    pub roots: Vec<PathBuf>,
}

/// The first line of the tab: what is being looked for, and where.
pub fn head(query: &str, scope: &str) -> String {
    format!("Searching for \"{query}\" in {scope}\n")
}

/// The last line of the tab, once the walk is over.
pub fn foot(matches: usize, files: usize) -> String {
    let plural = |n: usize, one: &str, many: &str| match n {
        1 => format!("1 {one}"),
        n => format!("{n} {many}"),
    };
    format!("\n{} in {}\n", plural(matches, "match", "matches"), plural(files, "file", "files"))
}

#[cfg(test)]
mod tests {
    use crate::state::needle::{replaced, Pattern};

    #[test]
    fn a_replacement_keeps_the_rest_of_the_line() {
        let plain = Pattern::new("needle", false, false, false, " ").unwrap();
        assert_eq!(
            replaced("Needle and needle", &plain, &plain.replacement("pin", true)).as_deref(),
            Some("Pin and pin")
        );
        assert_eq!(replaced("nothing", &plain, &plain.replacement("pin", false)), None);
    }

    /// A regex matches with its own groups, and a replacement names them as
    /// `$1` or `\1`; spans are characters, whatever the bytes are.
    #[test]
    fn a_regex_matches_and_replaces_with_its_groups() {
        let regex = Pattern::new(r"(\w+)=(\d+)", true, true, false, " ").unwrap();
        assert_eq!(regex.spans("é a=1 b=22"), [(2, 5), (6, 10)]);
        assert_eq!(
            replaced("a=1 b=22", &regex, &regex.replacement("$2=\\1", false)).as_deref(),
            Some("1=a 22=b")
        );
        let words = Pattern::new("ne+dle", true, false, true, " ").unwrap();
        assert_eq!(words.spans("NEEDLE needles needle"), [(0, 6), (15, 21)]);
        assert!(Pattern::new("(", true, true, false, " ").is_err());
    }
}
