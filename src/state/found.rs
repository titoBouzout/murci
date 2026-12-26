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

/// What a search did not show, for the end of what it says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LeftOut {
    /// Files too large, or that the disk would not give.
    pub unread: usize,
    /// Minified files that hold a match.
    pub minified: usize,
    /// Lines that hold one, too long to show, of files that are not minified.
    pub long_lines: usize,
}

impl std::ops::AddAssign for LeftOut {
    fn add_assign(&mut self, more: LeftOut) {
        self.unread += more.unread;
        self.minified += more.minified;
        self.long_lines += more.long_lines;
    }
}

impl LeftOut {
    /// Empty when nothing was.
    pub fn said(self) -> String {
        let mut said = String::new();
        let long = [(self.minified, "minified file", "minified files"), (self.long_lines, "very long line", "very long lines")]
            .into_iter()
            .filter(|(n, ..)| *n > 0)
            .map(|(n, one, many)| plural(n, one, many))
            .collect::<Vec<_>>();
        if !long.is_empty() {
            said.push_str(&format!(" (matches in {} not shown: tick Minified to see them)", long.join(" and ")));
        }
        match self.unread {
            0 => {}
            1 => said.push_str(" (1 file is too large or could not be read)"),
            n => said.push_str(&format!(" ({n} files are too large or could not be read)")),
        }
        said
    }
}

pub fn plural(n: usize, one: &str, many: &str) -> String {
    match n {
        1 => format!("1 {one}"),
        n => format!("{n} {many}"),
    }
}

/// The question a tab of results answers. Replace All compares it with the
/// row before it rewrites anything, so it never acts on hits for another query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asked {
    pub query: String,
    pub how: super::needle::Matching,
    pub without: bool,
    pub reach: super::shelf::Reach,
    pub include: String,
    pub roots: Vec<PathBuf>,
}

/// How much was found: the first line of the tab, and what the window says.
pub fn count(matches: usize, files: usize) -> String {
    format!("{} in {}", plural(matches, "match", "matches"), plural(files, "file", "files"))
}

#[cfg(test)]
mod tests {
    use super::LeftOut;

    #[test]
    fn what_was_left_out_is_said() {
        assert_eq!(LeftOut::default().said(), "");
        let said = LeftOut { unread: 1, minified: 2, long_lines: 1 }.said();
        assert!(said.contains("2 minified files and 1 very long line not shown"), "{said}");
        assert!(said.contains("1 file is too large"), "{said}");
    }
}
