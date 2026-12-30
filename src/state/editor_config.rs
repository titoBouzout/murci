//! What a project's `.editorconfig` has a say in, and where: how a file is
//! indented as it is typed, and how it is written when it is saved.

use std::path::{Path, PathBuf};

use super::document::{self, LineEnding};
use super::encoding::{self, Enc};
use super::tab::TabId;
use super::{AppState, DocId};
use crate::user::editor_config::{self, EditorConfig};
use crate::user::settings::{AutoEdits, SyntaxIndent};
use crate::workers::Workers;

impl AppState {
    /// What the project says of this file, where it is followed.
    pub(super) fn config_of<'a>(&self, doc: &'a document::Document) -> Option<&'a EditorConfig> {
        self.settings().editorconfig.then_some(&doc.config)
    }

    /// What this file says it is indented with: whoever chose by hand, then the
    /// project, then its own lines.
    pub fn indent_said(&self, doc: &document::Document) -> SyntaxIndent {
        let config = self.config_of(doc).map(|config| config.indent).unwrap_or_default();
        doc.chosen.indent.or(config).or(doc.indent)
    }

    /// What a keystroke or a save may do by itself in this file.
    pub(super) fn auto_edits(&self, doc: &document::Document) -> AutoEdits {
        let auto = self.settings_for(doc.syntax.as_deref()).auto_edits();
        let config = self.config_of(doc);
        AutoEdits {
            trim: config.and_then(|config| config.trim).unwrap_or(auto.trim),
            final_newline: config.and_then(|config| config.final_newline).unwrap_or(auto.final_newline),
            ..auto
        }
    }

    /// Ask what is said of the files open under a folder.
    pub(super) fn ask_configs(&self, under: &Path, w: &Workers) {
        let paths: Vec<PathBuf> = self.docs.values().filter_map(|doc| doc.path.clone()).filter(|path| path.starts_with(under)).collect();
        if !paths.is_empty() {
            w.fs.read_configs(paths);
        }
    }

    /// A `.editorconfig` was written, made or taken away.
    pub(super) fn config_touched(&self, path: &Path, w: &Workers) {
        if path.file_name().is_some_and(|name| name == editor_config::NAME)
            && let Some(folder) = path.parent()
        {
            self.ask_configs(folder, w);
        }
    }

    pub(super) fn config_read(&mut self, path: PathBuf, config: EditorConfig) {
        match self.doc_by_path(&path) {
            Some(doc) => self.set_config(doc, config),
            // Its text is right behind, and takes it from here.
            None => {
                self.configs_wanted.insert(path, config);
            }
        }
    }

    pub(super) fn set_config(&mut self, doc: DocId, config: EditorConfig) {
        let is_followed = self.settings().editorconfig;
        let Some(doc) = self.docs.get_mut(doc) else { return };
        self.doc_watches_due |= doc.config.files != config.files;
        if let Some(ending) = config.ending.filter(|_| is_followed && !doc.chosen.ending)
            && LineEnding::detect(&doc.text).is_none()
        {
            doc.line_ending = ending;
        }
        doc.config = config;
    }

    /// Have a file end its lines as the project says and, the first time there
    /// is something in it, be written in what the project says. One with text
    /// on disk keeps its encoding: other programs read it already.
    pub(super) fn follow_config(&mut self, view: TabId, doc_id: DocId, w: &Workers) {
        let Some(doc) = self.docs.get(doc_id).filter(|doc| !doc.read_only && doc.linked.is_none()) else { return };
        let Some(config) = self.config_of(doc) else { return };
        let ending = config.ending.filter(|ending| !doc.chosen.ending && *ending != doc.line_ending);
        let is_first = doc.disk.is_none_or(|mark| mark == crate::workers::fs::mark_rope(&ropey::Rope::new()));
        let is_open = is_first && doc.encoding.is_none() && !doc.chosen.encoding && doc.text.len_chars() > 0;
        let charset = config.charset.filter(|_| is_open);
        if let Some(ending) = ending {
            self.set_line_ending(view, ending, w);
        }
        if let Some(charset) = charset.filter(|charset| *charset != Enc::UTF_8) {
            self.write_in(doc_id, charset, w);
        }
    }

    /// Have a document written in `enc` from now on, its text with a byte
    /// order mark only where that is where the encoding has it.
    pub(super) fn write_in(&mut self, doc_id: DocId, enc: Enc, w: &Workers) {
        let Some(doc) = self.docs.get_mut(doc_id) else { return };
        doc.encoding = encoding::stored(enc);
        match (doc.is_marked(), enc == Enc::UTF_8_MARKED) {
            (false, true) => self.replace_runs(doc_id, vec![(0, 0, document::BYTE_ORDER_MARK.to_string())], w),
            (true, false) => self.replace_runs(doc_id, vec![(0, 1, String::new())], w),
            _ => return,
        };
    }
}
