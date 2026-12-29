//! `.editorconfig`: what a project says of its own files, whichever editor
//! opens them.

use std::path::{Path, PathBuf};

use super::settings::SyntaxIndent;
use crate::state::document::LineEnding;
use crate::state::encoding::{self, Enc};

pub const NAME: &str = ".editorconfig";

/// What the files above one say of it. Nothing, where they do not.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EditorConfig {
    pub indent: SyntaxIndent,
    pub ending: Option<LineEnding>,
    pub charset: Option<Enc>,
    pub trim: Option<bool>,
    pub final_newline: Option<bool>,
    /// The column no line should go past, where a ruler is drawn.
    pub max_line_length: Option<usize>,
    /// The files that were read for it, whatever they said.
    pub files: Vec<PathBuf>,
}

impl EditorConfig {
    /// What is said of `path`. A few small reads, for a worker: one a folder
    /// above it, up to the one that says it is the last.
    pub fn of(path: &Path) -> EditorConfig {
        let mut found = Vec::new();
        for folder in path.ancestors().skip(1) {
            let file = folder.join(NAME);
            let Ok(bytes) = std::fs::read(&file) else { continue };
            let text = readable(&String::from_utf8_lossy(&bytes));
            let Ok(parser) = ec4rs::ConfigParser::new(text.as_bytes()) else { continue };
            let is_root = parser.is_root;
            found.push((folder, file, parser.flatten().collect::<Vec<_>>()));
            if is_root {
                break;
            }
        }
        // The nearest is read last, and has the last word.
        let mut said = ec4rs::Properties::new();
        for (folder, _, sections) in found.iter().rev() {
            let Ok(below) = path.strip_prefix(folder) else { continue };
            for section in sections.iter().filter(|section| section.applies_to(below)) {
                for (key, value) in section.props().iter() {
                    said.insert_raw_for_key(key, value.clone());
                }
            }
        }
        EditorConfig { files: found.into_iter().map(|(_, file, _)| file).collect(), ..EditorConfig::from(&said) }
    }

    pub fn is_silent(&self) -> bool {
        *self == EditorConfig { files: self.files.clone(), ..Default::default() }
    }
}

/// The lines the parser takes. It stops at one it does not, where the standard
/// says to pass it over.
fn readable(text: &str) -> String {
    let lines = text.trim_start_matches(crate::state::document::BYTE_ORDER_MARK).lines();
    lines.filter(|line| ec4rs::ConfigParser::new(line.as_bytes()).is_ok()).flat_map(|line| [line, "\n"]).collect()
}

impl From<&ec4rs::Properties> for EditorConfig {
    fn from(said: &ec4rs::Properties) -> EditorConfig {
        let value = |key: &str| said.get_raw_for_key(key).into_option().map(|value| value.trim().to_ascii_lowercase());
        let flag = |key: &str| value(key)?.parse::<bool>().ok();
        let width = |key: &str| value(key)?.parse::<usize>().ok().filter(|width| *width > 0).map(|width| width.min(16));
        let tabs = value("indent_style").and_then(|style| match style.as_str() {
            "tab" => Some(true),
            "space" => Some(false),
            _ => None,
        });
        // One width here is both a step in and a tab: what is typed decides.
        let (step, tab) = (width("indent_size"), width("tab_width"));
        let width = if tabs == Some(true) { tab.or(step) } else { step.or(tab) };
        EditorConfig {
            indent: SyntaxIndent { tabs, width },
            ending: value("end_of_line").and_then(|ending| match ending.as_str() {
                "lf" => Some(LineEnding::Lf),
                "crlf" => Some(LineEnding::Crlf),
                "cr" => Some(LineEnding::Cr),
                _ => None,
            }),
            charset: value("charset").and_then(|charset| encoding::named(&charset)),
            trim: flag("trim_trailing_whitespace"),
            final_newline: flag("insert_final_newline"),
            max_line_length: value("max_line_length").and_then(|length| length.parse().ok()).filter(|length| *length > 0),
            files: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a tree of `.editorconfig` files says of a file in it.
    fn said(files: &[(&str, &str)], of: &str) -> EditorConfig {
        let root = crate::testing::temp_path("said");
        for (folder, text) in [("", "root = true\n")].iter().chain(files) {
            let folder = root.join(folder);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join(NAME), text).unwrap();
        }
        let config = EditorConfig::of(&root.join(of));
        crate::workers::delete::dir_all(&root).unwrap();
        config
    }

    fn indent(tabs: impl Into<Option<bool>>, width: impl Into<Option<usize>>) -> SyntaxIndent {
        SyntaxIndent { tabs: tabs.into(), width: width.into() }
    }

    #[test]
    fn everything_it_can_say_is_read() {
        let text = "\u{feff}root=true\r\n# a comment\r\n[*]\r\nIndent_Style = SPACE\r\nindent_size=2\r\nend_of_line = CRLF\r\n\
            charset = UTF-8-BOM\r\ntrim_trailing_whitespace = False\r\ninsert_final_newline = true\r\nmax_line_length = 80\r\n";
        let config = said(&[("", text)], "a.txt");
        assert_eq!(config.indent, indent(false, 2));
        assert_eq!((config.ending, config.charset), (Some(LineEnding::Crlf), Some(Enc::UTF_8_MARKED)));
        assert_eq!((config.trim, config.final_newline), (Some(false), Some(true)));
        assert_eq!(config.files.len(), 1);
        assert!(said(&[], "a.txt").is_silent());
    }

    #[test]
    fn the_nearest_file_and_the_last_section_have_the_last_word() {
        let above = "root = true\n[*]\nindent_style = tab\nend_of_line = lf\n[*.rs]\nindent_size = 4\nindent_style = space\n[a.rs]\nindent_size = 3\n";
        let files = [("", above), ("in", "[*.rs]\nindent_size = 8\nend_of_line = unset\n")];
        assert_eq!(said(&files, "a.rs").indent, indent(false, 3));
        assert_eq!(said(&files, "b.rs").indent, indent(false, 4));
        assert_eq!(said(&files, "b.txt").indent, indent(true, None));
        let within = said(&files, "in/deep/a.rs");
        assert_eq!((within.indent, within.ending, within.files.len()), (indent(false, 8), None, 2));
        // Nothing above the one that says it is the last.
        let shut = said(&[("", above), ("in", "root = true\n[*]\ncharset = latin1\n")], "in/a.rs");
        assert_eq!((shut.indent, shut.files.len()), (indent(None, None), 1));
        assert_eq!(shut.charset, encoding::named("windows-1252"));
    }

    #[test]
    fn a_width_is_a_step_or_a_tab_by_what_is_typed() {
        for (text, is) in [
            ("indent_style=tab\nindent_size=4\ntab_width=8", indent(true, 8)),
            ("indent_style=space\nindent_size=4\ntab_width=8", indent(false, 4)),
            ("indent_style=tab\nindent_size=tab\ntab_width=3", indent(true, 3)),
            ("indent_size=tab\ntab_width=3", indent(None, 3)),
            ("indent_style=tab\nindent_size=4", indent(true, 4)),
            ("indent_size=0", indent(None, None)),
            ("indent_size=-2\nindent_style=both", indent(None, None)),
            ("indent_size=900", indent(None, 16)),
        ] {
            assert_eq!(said(&[("", &format!("[*]\n{text}\n"))], "a").indent, is, "{text}");
        }
    }

    /// A line that is nothing is passed over, and what is after it is read.
    #[test]
    fn a_line_that_is_wrong_costs_only_itself() {
        let text = "root = true\nwhat\n[*]\nindent_size\nindent_style =\n= 3\n[]\ntab_width = 5\n[*.md]\ntrim_trailing_whitespace = false\n";
        let config = said(&[("", text)], "a.md");
        assert_eq!((config.indent, config.trim), (indent(None, 5), Some(false)));
    }

    #[test]
    fn a_section_is_for_the_files_it_names() {
        for (section, inside, outside) in [
            ("*.{js,ts}", &["a.js", "deep/er/a.ts"][..], &["a.jsx", "js"][..]),
            ("Makefile", &["Makefile", "in/Makefile"], &["Makefile.am"]),
            ("lib/*.js", &["lib/a.js"], &["a.js", "lib/in/a.js", "in/lib/a.js"]),
            ("lib/**.js", &["lib/a.js", "lib/in/a.js"], &["a.js"]),
            ("/a.txt", &["a.txt"], &["in/a.txt"]),
            ("f{1..3}.c", &["f1.c", "f3.c"], &["f4.c", "f.c"]),
            ("[!a-c]?.x", &["dz.x"], &["az.x", "d.x"]),
            ("café *.txt", &["café 1.txt"], &["cafe 1.txt"]),
        ] {
            let text = format!("[{section}]\ntab_width = 7\n");
            let is_for = |path: &str| said(&[("", &text)], path).indent.width == Some(7);
            assert!(inside.iter().all(|path| is_for(path)), "[{section}] is for {inside:?}");
            assert!(!outside.iter().any(|path| is_for(path)), "[{section}] is not for {outside:?}");
        }
    }

    #[test]
    fn a_length_is_a_column_or_nothing() {
        for (said_of_it, column) in [("80", Some(80)), ("off", None), ("0", None), ("unset", None), ("-3", None)] {
            assert_eq!(said(&[("", &format!("root = true\n[*]\nmax_line_length = {said_of_it}\n"))], "a.rs").max_line_length, column, "{said_of_it}");
        }
    }
}
