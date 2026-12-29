//! What the user has said about how the editor looks and behaves: reading the
//! files of the user folder, keeping them, and writing back what changes here.

use super::*;
use crate::user::session::ViewPrefs;
use crate::user::settings::Appearance;

impl AppState {
    /// Every one of the user's files, read here and now: startup, before the
    /// first frame, which has nothing to draw until they are in. `settings` were
    /// read already, to make the window with.
    pub fn load_settings(&mut self, settings: crate::user::settings::Read, w: &Workers) {
        use crate::user::{Read, UserFile};
        for kind in UserFile::ALL.into_iter().filter(|kind| *kind != UserFile::Settings) {
            if let Some(last) = self.in_force(kind) {
                self.put_user_read(last.again(), w);
            }
        }
        self.put_user_read(Read::Settings(settings), w);
        self.settings_reloaded(None, w);
        // The one watch on the user folder is armed here.
        self.sync_user_watches(w);
    }

    /// Every file read again, off this thread; `say` is said once they are
    /// all in, in place of what the reload found.
    pub(super) fn reload_settings(&mut self, say: Option<String>, w: &Workers) {
        self.reload_asked = Some(say);
        for kind in crate::user::UserFile::ALL {
            self.reload_user_file(kind, w);
        }
    }

    /// A whole reload is in: what it says, and what it changes about files
    /// already open.
    pub(super) fn settings_reloaded(&mut self, say: Option<String>, w: &Workers) {
        // `syntax_by_extension` is among what was just re-read, and a pin that
        // changed says a different thing about files already open. Bounded by
        // the documents, and only on a reload.
        self.recolour_all(w);
        let message = match (say, self.first_settings_error()) {
            (Some(say), _) => say,
            (None, Some(first)) => format!("settings: {first}"),
            (None, None) => format!("settings: {} bindings", self.keymaps.get(Layer::Main).bindings().len()),
        };
        self.set_status(message);
    }

    /// Re-read one of the editor's own files, because that file changed.
    ///
    /// Narrow on purpose. Some of these the editor writes itself — ignoring a
    /// word rewrites `language-tool.json` — and some of what is in memory has
    /// been changed since the file it came from was last written: the zoom is
    /// a chord, and `settings.json` only learns about it on the way out. A
    /// reload that re-read everything therefore *undid* the user's zoom every
    /// time they ignored a word. Read back exactly what changed.
    ///
    /// Read on a worker, one read per file: a change while it is out is read
    /// once more when it lands (`user_file_read`).
    pub(super) fn reload_user_file(&mut self, kind: crate::user::UserFile, w: &Workers) {
        // Not the geometry, and not the interface's colours: a scheme edited on
        // disk is a statement about the code and about nothing else — the one
        // read that re-colours every document.
        if kind == crate::user::UserFile::ColorScheme {
            self.reload_scheme();
            return;
        }
        if kind == crate::user::UserFile::Syntaxes {
            self.reload_syntaxes();
            return;
        }
        let Some(last) = self.in_force(kind) else { return };
        if let Some(reading) = self.user_reads.get_mut(&kind) {
            reading.again = true;
            return;
        }
        self.user_reads.insert(kind, UserReading { held: self.held(kind), again: false });
        let tx = w.actions.clone();
        std::thread::spawn(move || { let _task = crate::state::progress::Work::new("Reading the settings").passing().start(&tx);
            // A read that panics must still answer, or that file would never be
            // read again.
            let read = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| last.again())).ok().map(Box::new);
            let _ = tx.send(Action::UserFileRead { kind, read });
        });
    }

    /// A file's answers as they stand, for a read of it to start from: what
    /// cannot be read stays as it is. `None` for a scheme, which is read by name,
    /// and for the definitions, which are the colourer's.
    fn in_force(&self, kind: crate::user::UserFile) -> Option<crate::user::Read> {
        use crate::user::{Read, UserFile};
        let none = Vec::new;
        Some(match kind {
            UserFile::Settings => {
                Read::Settings(crate::user::settings::Read { settings: self.settings.clone(), errors: none(), unreadable: Vec::new() })
            }
            UserFile::Theme => Read::Theme(self.theme.metrics.clone(), none()),
            UserFile::Colors(shade) => Read::Colors(shade, self.theme.colors(shade).clone(), none()),
            UserFile::Keymap => Read::Keymap(self.keymaps.clone()),
            UserFile::Menus => Read::Menus(self.menus.clone()),
            UserFile::LanguageTool => Read::LanguageTool((*self.language_tool).clone(), none()),
            UserFile::Lsp => Read::Lsp((*self.lsp_settings).clone(), none()),
            UserFile::Git => Read::Git((*self.git_settings).clone(), none()),
            UserFile::Find => Read::Find((*self.find_settings).clone(), none()),
            UserFile::Format => Read::Format((*self.format_settings).clone(), none()),
            UserFile::External => Read::External((*self.external).clone(), none()),
            UserFile::Folders => Read::Folders(self.folders.clone(), none()),
            UserFile::ColorScheme | UserFile::Syntaxes => return None,
        })
    }

    /// What a read of `kind` would replace, as it stands now.
    pub(super) fn held(&self, kind: crate::user::UserFile) -> Held {
        use crate::user::UserFile;
        match kind {
            UserFile::Settings => Held::Settings(self.settings.clone()),
            UserFile::Theme => Held::Metrics(self.theme.metrics.clone()),
            UserFile::Colors(shade) => Held::Colors(self.theme.colors(shade).clone()),
            UserFile::LanguageTool => Held::LanguageTool(self.language_tool.clone()),
            UserFile::Lsp => Held::Lsp(self.lsp_settings.clone()),
            UserFile::Git => Held::Git(self.git_settings.clone()),
            UserFile::Find => Held::Find(self.find_settings.clone()),
            UserFile::Format => Held::Format(self.format_settings.clone()),
            UserFile::External => Held::External(self.external.clone()),
            UserFile::Folders => Held::Folders(self.folders.clone()),
            UserFile::Keymap | UserFile::Menus | UserFile::ColorScheme | UserFile::Syntaxes => Held::Fixed,
        }
    }

    /// A read of one of the user's files is in. Put on, unless the file
    /// changed again while it was out — it is read once more — or the user
    /// changed what it replaces meanwhile: theirs is the newer answer, and is
    /// on its way to the file (`sync_settings`).
    pub(super) fn user_file_read(
        &mut self,
        kind: crate::user::UserFile,
        read: Option<Box<crate::user::Read>>,
        w: &Workers,
    ) {
        let Some(reading) = self.user_reads.remove(&kind) else {
            return;
        };
        if reading.again {
            self.reload_user_file(kind, w);
        } else {
            match read {
                Some(read) => {
                    if let Some(read) = self.unmoved(kind, *read, reading.held) {
                        self.put_user_read(read, w);
                        // Only a complaint is worth the status line here: this
                        // runs on a file being saved, and "settings: 214
                        // bindings" over the top of what the user was told a
                        // moment ago is noise.
                        if let Some(first) = self.first_settings_error() {
                            self.set_status(format!("settings: {first}"));
                        }
                    }
                }
                None => self.set_status(format!("settings: reading {kind:?} failed")),
            }
        }
        if self.user_reads.is_empty()
            && let Some(say) = self.reload_asked.take()
        {
            self.settings_reloaded(say, w);
        }
    }

    /// A read as it may be put on. Whole, when what it replaces has not moved
    /// since it was asked for. When it has, the user's change is newer and on
    /// its way to the file, so the read is dropped — except the checker's,
    /// whose kind is three files written apart: only the parts that moved stay.
    pub(super) fn unmoved(&self, kind: crate::user::UserFile, read: crate::user::Read, held: Held) -> Option<crate::user::Read> {
        use crate::user::Read;
        let now = self.held(kind);
        if held == now {
            return Some(read);
        }
        match (read, held, now) {
            (Read::LanguageTool(read, errors), Held::LanguageTool(held), Held::LanguageTool(now)) => {
                Some(Read::LanguageTool(read.over(&held, &now), errors))
            }
            _ => None,
        }
    }

    /// Put a file as read in force.
    pub(super) fn put_user_read(&mut self, read: crate::user::Read, w: &Workers) {
        use crate::user::{Read, UserFile};
        // What is wrong with each of the files whose reading is one struct.
        let said = match &read {
            Read::LanguageTool(_, errors) => Some((UserFile::LanguageTool, errors)),
            Read::Lsp(_, errors) => Some((UserFile::Lsp, errors)),
            Read::Git(_, errors) => Some((UserFile::Git, errors)),
            Read::Find(_, errors) => Some((UserFile::Find, errors)),
            Read::Format(_, errors) => Some((UserFile::Format, errors)),
            Read::External(_, errors) => Some((UserFile::External, errors)),
            Read::Folders(_, errors) => Some((UserFile::Folders, errors)),
            _ => None,
        };
        if let Some((kind, errors)) = said {
            self.answers_errors.insert(kind, errors.clone());
        }
        match read {
            Read::Settings(read) => {
                self.settings_errors = read.errors;
                self.settings_unreadable = read.unreadable;
                let was = self.settings.clone();
                self.apply_settings(read.settings);
                self.recolour_since(&was, w);
            }
            Read::Theme(metrics, errors) => self.put_metrics(metrics, errors),
            Read::Colors(shade, colors, errors) => self.put_colors(shade, colors, errors),
            Read::Keymap(keymaps) => self.keymaps = keymaps,
            Read::Menus(menus) => self.menus = menus,
            Read::LanguageTool(config, _) => self.set_language_tool(config, w),
            Read::Lsp(config, _) => self.set_lsp_settings(config, w),
            // Nothing is derived from it and nothing is in flight because of
            // it: the next run reads it, and a run already going was the
            // command line the user meant when they started it.
            Read::Git(git, _) => self.git_settings = std::sync::Arc::new(git),
            // Read by the next walk, and by nothing else: a search already
            // out there is the question the user asked, and re-scoping it
            // half way through would answer neither.
            Read::Find(find, _) => self.find_settings = std::sync::Arc::new(find),
            // Read when the next file is saved, and by nothing else: a format
            // already out there is a subprocess that was started with what the
            // file said at the time, and re-deciding it half way through would
            // apply one tool's answer under another tool's name.
            Read::Format(format, _) => self.format_settings = std::sync::Arc::new(format),
            Read::External(external, _) => self.external = std::sync::Arc::new(external),
            Read::Folders(folders, _) => self.folders_changed(folders, w),
        }
    }

    pub(super) fn first_settings_error(&self) -> Option<String> {
        self.keymaps
            .errors()
            .next()
            .or_else(|| self.menus.errors.first())
            .or_else(|| self.settings_errors.first())
            .or_else(|| self.metrics_errors.first())
            .or_else(|| self.scheme_errors.first())
            .or_else(|| self.answers_errors.values().flatten().next())
            .cloned()
    }

    /// The geometry and the colours: `theme.json`, `colors.json` and the
    /// syntax scheme code is coloured with. All three are watched, and all
    /// three have to reach the screen without a restart.
    ///
    /// What the file says is what the editor lays out with — including the
    /// three numbers a drag can change, which the drag has already written
    /// back by the time any read of the file can happen (`sync_settings`).
    pub(super) fn put_metrics(&mut self, metrics: crate::user::theme::Metrics, errors: Vec<String>) {
        self.metrics_known = metrics.clone();
        self.theme.metrics = metrics;
        self.metrics_errors = errors;
        // The parts egui draws for itself are laid out from these numbers.
        self.theme_rev += 1;
        // The file has just spoken, so a read must not come back round as a
        // write — the same reason `apply_settings` clears its own clock.
        self.metrics_touched = None;
    }

    /// What the *interface* is drawn in: `colors.json` over the table of
    /// defaults.
    ///
    /// It says nothing about what code is coloured with, so nothing here
    /// touches the scheme and nothing re-colours a document. That separation
    /// is the point: these are two files that do not talk to each other, and
    /// reading one of them used to re-parse the other's `.tmTheme` and run its
    /// seventy selectors over every window of highlights in every open
    /// document — for a change to the colour of the status line.
    pub(super) fn put_colors(&mut self, shade: Shade, colors: crate::user::colors::Colors, errors: Vec<String>) {
        // The file has just spoken, so the baseline is what it said and the
        // clock stops: a read must not come back round as a write, or a
        // hand-edited `colors.json` would be rewritten in our own order a
        // moment after the user saved it (the sixth rule).
        self.colors_known[shade as usize] = colors.clone();
        self.colors_touched[shade as usize] = None;
        *self.theme.colors_mut(shade) = colors;
        self.answers_errors.insert(crate::user::UserFile::Colors(shade), errors);
        self.theme_rev += 1;
    }

    /// What *code* is coloured with: the `.tmTheme` the settings name.
    ///
    /// The one place a scheme is read, and the one place every open document
    /// is re-coloured — so the cost is paid when the answer to "what colour is
    /// this scope" actually changed, and at no other read of any other file.
    pub(super) fn reload_scheme(&mut self) {
        let name = self.settings.scheme(self.theme.shade).to_string();
        self.show_scheme(&name);
    }

    /// Have the user's definitions read again: one of them changed, came or went.
    pub(super) fn reload_syntaxes(&mut self) {
        self.syntaxes_due = true;
    }

    /// Send the colourer to read them, once a frame and one read at a time: a
    /// folder of them dropped in is a read or two, not one for each.
    pub fn sync_syntaxes(&mut self, w: &Workers) {
        if self.syntaxes_loading || !std::mem::take(&mut self.syntaxes_due) {
            return;
        }
        self.syntaxes_loading = true;
        w.highlight.reload();
        self.recolour_all(w);
    }

    /// Put a named scheme on the editor, whether the settings name it yet or
    /// not — which is what a preview in the palette is. Asked for here and read
    /// off the UI thread by `sync_scheme`; the last one asked for wins.
    pub(super) fn show_scheme(&mut self, name: &str) {
        let announce = self.scheme_wanted.as_ref().is_some_and(|(_, say)| *say);
        self.scheme_wanted = Some((name.to_string(), announce));
    }

    /// Read the scheme asked for, if one is and none is being read: one load in
    /// flight, and whatever is asked for meanwhile waits for it and is read
    /// next. Once a frame, from the frame loop.
    pub fn sync_scheme(&mut self, w: &Workers) {
        if self.scheme_loading {
            return;
        }
        let Some((name, announce)) = self.scheme_wanted.take() else {
            return;
        };
        // A picked colour still on its clock belongs to the scheme being let
        // go of: it is written first, in the same job, since reading the file
        // back before it is written would lose it.
        let flush = self
            .user_files_touched
            .remove(&crate::user::UserFile::ColorScheme)
            .then(|| (self.scheme.custom_name().to_string(), self.scheme.custom.clone()));
        self.scheme_flushing = flush.clone();
        self.scheme_rev += 1;
        let rev = self.scheme_rev;
        self.scheme_loading = true;
        let tx = w.actions.clone();
        let last = self.scheme.clone();
        std::thread::spawn(move || { let mut task = crate::state::progress::Work::new("Reading the color scheme").passing().start(&tx);
            if let Some((was, file)) = flush {
                match file.save(&was) {
                    Ok((path, text)) => wrote_user_file(&tx, Some(path), &text),
                    Err(err) => {
                        task.fail(format!("{was}: {err}"));
                    }
                }
            }
            // A load that panics must still answer, or none would ever be
            // read again: it answers with the default, and says why.
            let (scheme, errors) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| ColorScheme::load(&name, rev, Some(&last))))
                .unwrap_or_else(|_| (ColorScheme::default(), vec![format!("{name}: reading it failed")]));
            let _ = tx.send(Action::SchemeLoaded { asked: name, scheme: Box::new(scheme), errors, announce });
        });
    }

    /// A scheme read: put on, unless something newer was asked for while it
    /// was being read — or a colour was picked on the one in force meanwhile,
    /// which has to be written before anything is read back.
    pub(super) fn scheme_loaded(&mut self, asked: String, scheme: ColorScheme, errors: Vec<String>, announce: bool) {
        self.scheme_loading = false;
        self.scheme_flushing = None;
        if self.scheme_wanted.is_some() {
            return;
        }
        if self.user_files_touched.contains(&crate::user::UserFile::ColorScheme) {
            self.scheme_wanted = Some((asked, announce));
            return;
        }
        self.scheme = scheme;
        self.scheme_errors = errors;
        self.repaint_highlights();
        // Chosen, it is said either way; read again, only a complaint is worth
        // the status line, as for every other file of the user's.
        match (self.scheme_errors.first(), announce) {
            (Some(first), _) => self.set_status(format!("color scheme: {first}")),
            (None, true) => self.set_status(format!("color scheme: {}", self.scheme.name)),
            (None, false) => {}
        }
    }

    /// What the parts egui draws for itself — menus, tooltips, the shadow
    /// under a popup — were last dressed from: the scheme code is coloured
    /// with, and the revision the interface's own colours and geometry were
    /// read (or edited) at. Two numbers rather than one because they move for
    /// different reasons: picking a scheme changes the first, and picking a
    /// colour in the settings window changes the second.
    /// And whether the desktop decides, which egui is told with them.
    pub fn style_key(&self) -> (u64, u64, bool) {
        (self.scheme.key, self.theme_rev, self.follows_system())
    }

    /// Put back the scheme the settings name.
    ///
    /// The way back from a preview, which is the one thing that puts a scheme
    /// on the editor without it having been asked for: the settings were never
    /// touched, so they still say what the answer is. It is also what a scheme
    /// being *chosen* comes to, since the settings hold the new name by then.
    ///
    /// One file read; `colors.json` is not re-read, because the interface's
    /// colours are not what changed (`put_colors` is that).
    pub(super) fn show_own_colors(&mut self) {
        self.reload_scheme();
    }

    /// Say what every window of highlights on screen comes to under the
    /// colours in force.
    ///
    /// A map says what each run of text *is* — its scope stack — and the
    /// scheme says what that comes to. The second half is worked out here,
    /// once per map per distinct palette, rather than while painting: a frame
    /// is not the place to run a scheme's seventy selectors over a scope
    /// stack, sixty times a second.
    ///
    /// Bounded by what is on screen twice over: a map is a viewport's worth of
    /// lines, and a viewport's worth of lines holds a few dozen distinct
    /// stacks.
    pub(super) fn repaint_highlights(&mut self) {
        // The columns that are here were worked out from the scheme as it was
        // before this read, whatever it says now.
        for doc in self.docs.values_mut() {
            if let Some(map) = doc.highlights.get_mut() {
                map.forget_palettes();
                map.resolve(self.scheme.key, |stacks| self.scheme.palette(&mut self.stack_colors, stacks));
            }
        }
    }

    /// Where the colourer looks for swatches. A document is one rope in as
    /// many windows as have it open, and the map is the document's — so the
    /// swatches are looked for when *any* window is showing them, and each
    /// window paints its own answer. The selector itself is the file's rather
    /// than this window's: it says what a colour is in a language, which is not
    /// a thing two windows can hold different opinions about (see
    /// `Settings::color_scopes`).
    pub(super) fn color_scopes(&self) -> String {
        match self.settings.color_preview {
            true => self.settings.color_scopes.clone(),
            false => String::new(),
        }
    }

    /// Draw the colours kept from the last run for every open file that has
    /// some. Called whenever one of the three things it needs arrives — the
    /// kept colours, the set's identity, the file — since nothing orders them.
    pub(super) fn adopt_saved_highlights(&mut self) {
        let waiting: Vec<DocId> = self
            .saved_highlights
            .paths()
            .iter()
            .filter_map(|path| self.doc_by_path(path))
            .collect();
        for doc in waiting {
            self.adopt_saved_highlight(doc);
        }
    }

    /// The kept colours for one file, if they were made from exactly this text
    /// by exactly this set (see `user::highlights`).
    ///
    /// Current, since they are exact for this text, and so kept again on exit
    /// if the colourer has not answered by then. It is asked all the same
    /// (`Document::colourer_answered`), and told it need not hurry.
    pub(super) fn adopt_saved_highlight(&mut self, doc: DocId) {
        let Some(syntaxes) = self.syntaxes_identity else {
            return;
        };
        let choice = self.syntax_choice_for(doc);
        let color_scopes = self.color_scopes();
        let Some(document) = self.docs.get_mut(doc) else {
            return;
        };
        let Some(saved) = document.path.as_deref().and_then(|path| self.saved_highlights.take(path)) else {
            return;
        };
        let fits = saved.syntaxes == syntaxes
            && document.disk == Some(saved.mark)
            && !document.is_dirty()
            && document.segments.is_empty()
            && document.highlights.get().is_none()
            && saved.choice.as_deref() == choice.as_deref()
            && saved.color_scopes == color_scopes
            && saved.embeds == self.settings.embeds();
        if !fits {
            return;
        }
        let mut map = saved.map;
        // What each swatch says is read back out of the text it is over.
        map.colors = saved
            .swatches
            .iter()
            .filter(|(line, ..)| *line < document.text.len_lines())
            .filter_map(|&(line, start, end)| {
                let text = document.text.line(line);
                let (from, to) = (start as usize, (end as usize).min(text.len_chars()));
                let value = crate::syntax::color::parse(&text.slice(from.min(to)..to).to_string())?;
                Some(crate::syntax::Colored { line, start, end, value })
            })
            .collect();
        document.highlights.accept(document.version, map);
        self.paint_highlights(doc);
    }

    /// The colours worth keeping for the next run, encoded: every file whose
    /// map is about the text it holds and that text is its file's, the ones on
    /// screen first so the file's ceiling spares them. `None` when that is
    /// what was read at start, so nothing needs writing.
    pub fn highlights_to_write(&self) -> Option<Vec<u8>> {
        use crate::user::highlights::{Saved, encode};
        let syntaxes = self.syntaxes_identity?;
        let color_scopes = self.color_scopes();
        let mut order: Vec<DocId> = Vec::new();
        for doc in self.showing().map(|(doc, _)| doc).chain(self.docs.keys()) {
            if !order.contains(&doc) {
                order.push(doc);
            }
        }
        let bytes = encode(order.into_iter().filter_map(|doc| {
            let document = self.docs.get(doc)?;
            let map = document.highlights.get()?;
            let kept = !document.is_dirty()
                && document.segments.is_empty()
                && !document.highlights.is_stale(document.version);
            kept.then_some(())?;
            Some((
                document.path.as_deref()?,
                Saved {
                    mark: document.disk?,
                    syntaxes,
                    choice: self.syntax_choice_for(doc),
                    color_scopes: color_scopes.clone(),
                    embeds: self.settings.embeds(),
                    swatches: map.colors.iter().map(|c| (c.line, c.start, c.end)).collect(),
                    map,
                },
            ))
        }));
        (!self.saved_highlights.was_read_from(&bytes)).then_some(bytes)
    }

    /// The same for one document, on the frame its map arrives.
    pub(super) fn paint_highlights(&mut self, doc: DocId) {
        let Some(map) = self.docs.get_mut(doc).and_then(|d| d.highlights.get_mut()) else {
            return;
        };
        map.resolve(self.scheme.key, |stacks| self.scheme.palette(&mut self.stack_colors, stacks));
    }

    /// The faces in force and what was asked for them, or `None` until the
    /// first answer: how the frame loop knows whether the atlas it built is
    /// still the one the settings ask for.
    pub fn font_faces(&self) -> Option<&(crate::workers::fonts::Wanted, crate::workers::fonts::Faces)> {
        self.font_faces.as_ref()
    }

    /// The fonts found for characters nothing else could draw, in the order
    /// they go at the end of the font chains.
    pub fn glyph_fonts(&self) -> &[egui::epaint::text::FontInsert] {
        &self.glyph_fonts
    }

    /// Ask for the font when what is in hand is not about the name the
    /// settings give. Once a frame, and one read in flight at a time — the
    /// name is typed, so this is asked about every keystroke and must not
    /// queue one read per letter.
    pub fn sync_font(&mut self, w: &Workers) {
        // Compared before anything is built: this runs every frame, and every
        // frame the answer is "the faces in hand are the ones asked for".
        if self.font_faces.as_ref().is_some_and(|(wanted, _)| wanted.is_of(&self.settings)) {
            return;
        }
        let wanted = crate::workers::fonts::Wanted::of(&self.settings);
        // The ordinary case, nobody having asked for a font, needs no worker.
        if wanted.is_none() {
            self.font_faces = Some((wanted, Default::default()));
            return;
        }
        if self.font_inflight {
            return;
        }
        self.font_inflight = true;
        crate::workers::fonts::read(&w.actions, wanted);
    }

    /// Whether the desktop decides which look is worn.
    pub fn follows_system(&self) -> bool {
        self.settings.appearance == Appearance::System
    }

    #[cfg(not(target_os = "linux"))]
    pub fn system_is_light(&self) -> Option<bool> {
        self.system_is_light
    }

    /// The scale everything is drawn at: what was chosen here, of the size the
    /// desktop has text.
    pub fn zoom(&self) -> f32 {
        self.settings.zoom * self.system_text_scale
    }

    /// Wear the look the settings ask for. Once a frame, before anything is
    /// drawn, so every way it can change is covered. A desktop that says
    /// nothing is a dark one.
    pub fn sync_appearance(&mut self) {
        let shade = match (self.settings.appearance, self.system_is_light) {
            (Appearance::Light, _) | (Appearance::System, Some(true)) => Shade::Light,
            _ => Shade::Dark,
        };
        if shade != self.theme.shade {
            self.theme.shade = shade;
            self.theme_rev += 1;
            self.reload_scheme();
        }
    }

    /// Open the palette a list was asked for, if its window still waits for it.
    pub(super) fn list_arrived(&mut self, palette: palette::Palette) {
        if let Some((_, window)) = self.list_asked.take_if(|(kind, _)| *kind == palette.kind)
            && let Some(win) = self.win_by_mut(window)
        {
            win.palette = Some(palette);
        }
    }

    /// The preference files the last read could not parse, which must be left
    /// exactly as the user has them. Handed to `Settings::save` by everything
    /// that writes them, the exit path included — that one especially, since
    /// it happens without the user asking for anything at all.
    pub fn settings_unreadable(&self) -> &[PathBuf] {
        &self.settings_unreadable
    }

    /// Colour every document again where what the colourer is asked has changed
    /// since `was`: nothing about their text did, so nothing else would.
    pub(super) fn recolour_since(&mut self, was: &Settings, w: &Workers) {
        let asked = |s: &Settings| (s.embeds(), s.color_preview, s.color_scopes.clone());
        if asked(was) != asked(&self.settings) {
            self.recolour_all(w);
        }
    }

    /// The file has been read (or read again): this is what the editor is.
    ///
    /// One set of preferences for the program, so there is nothing to merge
    /// and nothing to rebase — the file says what it says. What survives a
    /// read is what a *view* has said for itself (`EditorView::prefs`), which
    /// is not in this file at all: a tab you wrapped by hand stays wrapped
    /// when the default changes underneath it, and a tab that never disagreed
    /// follows the new answer without being told.
    pub(super) fn apply_settings(&mut self, settings: Settings) {
        // Nothing has been read yet, so this read is where the scheme is first
        // asked for.
        let first = !self.settings_read;
        let settings = settings.clamped();
        let was = std::mem::replace(&mut self.settings, settings.clone());
        self.settings_known = settings.clone();
        // Two of these are decided when a window is made, so the running
        // process has nowhere to put a new answer: what it can do is be a new
        // process. Nothing is lost by it — the exit path writes the session,
        // the unsaved buffers, the undo stacks and the preferences, and the
        // start path reads them back — so the user sees the window they asked
        // for instead of a file saying one thing and a window doing another
        // until they next start the editor themselves.
        if self.settings_read && crate::user::settings::needs_restart(&was, &settings) {
            self.set_status("restarting: that setting is decided when a window is made");
            self.quit(true);
        }
        self.settings_read = true;
        // Colours and geometry come from files of their own: `theme.json`,
        // `colors.json`, and a scheme in `color-schemes/`. This file has one
        // thing to say about them — *which* scheme — so the scheme is re-read
        // when that answer moved and the other two are left alone. A read of
        // `settings.json` is not news about `theme.json`.
        if first || was.scheme(self.theme.shade) != self.settings.scheme(self.theme.shade) {
            self.reload_scheme();
        }
        // Nothing to push at the views: they read the answer through `pref`,
        // which falls back to this the moment they have not overridden it.
        //
        // The file has just spoken, so this is what it says: a read must never
        // come back round as a write, or hand-editing `settings.json` would
        // have the editor rewrite it — comments, order and all — a moment
        // later.
        self.settings_touched = None;
    }

    /// Keep `settings.json` saying what the editor is actually doing.
    ///
    /// Preferences change from chords and menus as well as from the file — a
    /// zoom step, a scheme picked in the palette — and until this existed the
    /// file only learned about it on the way out. Anything that re-read the
    /// file in between (saving it, a watcher event, another of the editor's
    /// own files changing) put the file's stale answer back over the user's
    /// live one, which is how ignoring a word used to reset the zoom.
    ///
    /// Called once a frame with a fixed-size comparison — nothing here scales
    /// with the document, the project or the tabs — so *every* way a
    /// preference can change is covered, including the ones added later.
    /// Returns how long until a pending write is due, for the frame loop to
    /// come back on.
    pub fn sync_settings(&mut self, w: &Workers) -> Option<std::time::Duration> {
        // Compared before it is copied: this runs every frame, and every frame
        // the answer is "nothing moved".
        if self.settings != self.settings_known {
            self.settings_known = self.settings.clone();
            self.settings_touched = Some(std::time::Instant::now());
        }
        // `theme.json` the same way, because three of the numbers in it are
        // dragged rather than typed. Its clock is its own, so a zoom step does
        // not rewrite the geometry and a sidebar drag does not rewrite the
        // preferences.
        if self.theme.metrics != self.metrics_known {
            self.metrics_known = self.theme.metrics.clone();
            self.metrics_touched = Some(std::time::Instant::now());
        }
        // And the colours, which the settings window drags a wheel through:
        // the same shape again, so a hue being dragged is one write when the
        // hand stops rather than one per frame.
        for shade in Shade::ALL {
            let known = &mut self.colors_known[shade as usize];
            if self.theme.colors(shade) != known {
                *known = self.theme.colors(shade).clone();
                self.colors_touched[shade as usize] = Some(std::time::Instant::now());
            }
        }
        // A zoom is a stream of steps and a drag on the sidebar is a stream of
        // widths; one write per frame each would be both files rewritten sixty
        // times a second. What is returned is whichever write is due first, so
        // the frame loop comes back once for the pair.
        let settings_left = self
            .settings_touched
            .and_then(|at| SETTINGS_SETTLE.checked_sub(at.elapsed()));
        if self.settings_touched.is_some() && settings_left.is_none() {
            self.settings_touched = None;
            self.save_settings(w);
        }
        let metrics_left = self
            .metrics_touched
            .and_then(|at| SETTINGS_SETTLE.checked_sub(at.elapsed()));
        if self.metrics_touched.is_some() && metrics_left.is_none() {
            self.metrics_touched = None;
            self.save_metrics(w);
        }
        let colors_left = Shade::ALL.map(|shade| {
            let left = SETTINGS_SETTLE.checked_sub(self.colors_touched[shade as usize]?.elapsed());
            if left.is_none() {
                self.colors_touched[shade as usize] = None;
                self.save_colors(shade, w);
            }
            left
        });
        // And the four the settings window edits that nothing else writes on a
        // stream. One clock for the set, because a drag is in one of them at a
        // time; each is written once, and only if it is in the set.
        let user_left = self
            .user_files_at
            .and_then(|at| SETTINGS_SETTLE.checked_sub(at.elapsed()));
        if self.user_files_at.is_some() && user_left.is_none() {
            self.user_files_at = None;
            for file in std::mem::take(&mut self.user_files_touched) {
                self.save_user_file(file, w);
            }
        }
        [settings_left, metrics_left, user_left]
            .into_iter()
            .chain(colors_left)
            .flatten()
            .min()
    }

    /// Write one of the four back, off the UI thread, saying afterwards what
    /// was written so the watcher's report of it is recognised as ours.
    pub(super) fn save_user_file(&mut self, file: crate::user::UserFile, w: &Workers) {
        use crate::user::UserFile;
        let tx = w.actions.clone();
        // Owned copies, because a worker never reads state (and never mutates
        // it): what is sent is what was true when the clock ran out.
        let lsp = self.lsp_settings.clone();
        let prose = self.language_tool.clone();
        let git = self.git_settings.clone();
        let find = self.find_settings.clone();
        let format = self.format_settings.clone();
        let external = self.external.clone();
        let scheme = (self.scheme.custom_name().to_string(), self.scheme.custom.clone());
        std::thread::spawn(move || { let mut task = crate::state::progress::Work::new("Saving the settings").passing().start(&tx);
            let (name, path, written) = match file {
                UserFile::ColorScheme => {
                    match scheme.1.save(&scheme.0) {
                        Ok((path, text)) => wrote_user_file(&tx, Some(path), &text),
                        Err(err) => {
                            task.fail(format!("{}: {err}", scheme.0));
                        }
                    }
                    return;
                }
                UserFile::Lsp => ("lsp.json", crate::user::lsp_path(), lsp.save()),
                UserFile::LanguageTool => (
                    "language-tool.json",
                    crate::user::language_tool_path(),
                    prose.save(),
                ),
                UserFile::Git => ("git.json", crate::user::git_settings_path(), git.save()),
                UserFile::Find => {
                    ("find.json", crate::user::find_settings_path(), find.save())
                }
                UserFile::Format => (
                    "format.json",
                    crate::user::format_settings_path(),
                    format.save(),
                ),
                UserFile::External => ("external.json", crate::user::external_path(), external.save()),
                // Nothing else is ever put in the set: the files above are the
                // ones the settings window and the colour wheel edit.
                _ => return,
            };
            match written {
                Ok(text) => wrote_user_file(&tx, path, &text),
                Err(err) => {
                    task.fail(format!("{name}: {err}"));
                }
            }
        });
    }

    /// What `sync_settings` has not got round to writing yet: the geometry and
    /// the colours, each with its own clock and half a second to settle.
    ///
    /// Asked on the way out, where there is no next frame for the clock to run
    /// out in — a colour picked and the editor closed a moment later is a
    /// colour that would otherwise never reach the file. The preferences are
    /// not here because `App::on_exit` writes those whatever happened.
    pub fn unwritten(&self) -> (bool, Vec<Shade>) {
        (
            self.metrics_touched.is_some(),
            Shade::ALL.into_iter().filter(|shade| self.colors_touched[*shade as usize].is_some()).collect(),
        )
    }

    /// The same question for the four the settings window edits: which of them
    /// were moved and have not reached disk yet. Written on the way out by
    /// `App::on_exit`, in the thread that is closing the editor, because there
    /// is no next frame for the clock to run out in.
    /// A colour picked on the scheme last left, which the load reading the next
    /// one has not yet answered for having written. Written on the way out.
    pub fn unwritten_scheme(&self) -> Option<&(String, crate::user::color_scheme::SchemeFile)> {
        self.scheme_flushing.as_ref()
    }

    pub fn unwritten_user_files(&self) -> Vec<crate::user::UserFile> {
        self.user_files_touched.iter().copied().collect()
    }

    /// Write one of them here and now, on the thread that is asking. Only the
    /// way out has any business doing that — everywhere else it is a worker's
    /// job (`save_user_file`), because it touches the filesystem.
    pub fn write_user_file_now(
        &self,
        file: crate::user::UserFile,
    ) -> Option<Result<String, String>> {
        use crate::user::UserFile;
        Some(match file {
            UserFile::Lsp => self.lsp_settings.save(),
            UserFile::LanguageTool => self.language_tool.save(),
            UserFile::Git => self.git_settings.save(),
            UserFile::Find => self.find_settings.save(),
            UserFile::Format => self.format_settings.save(),
            UserFile::External => self.external.save(),
            UserFile::ColorScheme => self.scheme.custom.save(self.scheme.custom_name()).map(|(_, text)| text),
            _ => return None,
        })
    }

    /// Write the preferences back, off the UI thread, saying afterwards what
    /// was written so the watcher's report of it is recognised as ours.
    ///
    /// Two files — `settings.json` and `editor.json` — and each is marked as
    /// ours by what it holds, so the pair of notifications they cause are both
    /// dropped rather than read back over the answers that caused them.
    pub(super) fn save_settings(&mut self, w: &Workers) {
        let settings = self.settings.clone();
        let keep = self.settings_unreadable.clone();
        let tx = w.actions.clone();
        std::thread::spawn(move || { let mut task = crate::state::progress::Work::new("Saving the settings").passing().start(&tx); match settings.save(&keep) {
            Ok(written) => {
                for (path, text) in written {
                    wrote_user_file(&tx, Some(path), &text);
                }
            }
            Err(err) => {
                task.fail(format!("settings: {err}"));
            }
        } });
    }

    /// The same for `theme.json`. Its mark matters just as much: re-reading a
    /// file we just wrote throws away every colour and every layout derived
    /// from it to arrive back where we already were, and the screen flashes on
    /// the way.
    /// The interface's colours, off the UI thread and marked as ours, exactly
    /// as the geometry beside it is.
    pub(super) fn save_colors(&mut self, shade: Shade, w: &Workers) {
        let colors = self.theme.colors(shade).clone();
        let tx = w.actions.clone();
        std::thread::spawn(move || { let mut task = crate::state::progress::Work::new("Saving the settings").passing().start(&tx); match colors.save(shade) {
            Ok((path, text)) => wrote_user_file(&tx, Some(path), &text),
            Err(err) => {
                task.fail(format!("{}: {err}", shade.file()));
            }
        } });
    }

    /// The icon the windows wear.
    pub fn app_icon(&self) -> std::sync::Arc<egui::IconData> {
        self.icon.as_ref().map_or_else(crate::ui::icon::default_app_icon, |(_, icon)| icon.clone())
    }

    /// Keep the icon on the plate `colors.json` names, in the windows and in
    /// the file the launcher shows. One drawing in flight, and none while the
    /// colour is still being dragged. The first frame asks too: an install
    /// puts the default file back.
    pub fn sync_icon(&mut self, w: &Workers) {
        let plate = self.theme.icon;
        if self.icon_drawing || self.colors_touched[self.theme.shade as usize].is_some() || self.icon.as_ref().is_some_and(|(drawn, _)| *drawn == plate) {
            return;
        }
        self.icon_drawing = true;
        let tx = w.actions.clone();
        std::thread::spawn(move || { let mut task = crate::state::progress::Work::new("Drawing the icon").passing().start(&tx);
            let _ = tx.send(Action::IconDrawn { plate, icon: crate::ui::icon::app_icon(plate) });
            if let Err(err) = crate::user::save_icon(plate) {
                task.fail(format!("icon: {err}"));
            }
        });
    }

    pub(super) fn save_metrics(&mut self, w: &Workers) {
        let metrics = self.theme.metrics.clone();
        let tx = w.actions.clone();
        std::thread::spawn(move || { let mut task = crate::state::progress::Work::new("Saving the settings").passing().start(&tx); match metrics.save() {
            Ok(text) => wrote_user_file(&tx, crate::user::theme_path(), &text),
            Err(err) => {
                task.fail(format!("theme.json: {err}"));
            }
        } });
    }

    /// Where the user is, as a folder: what a dialog opens on, and what an
    /// unsaved buffer is offered to be saved into.
    ///
    /// A project root is where the *project* is, which is rarely where the
    /// person is — a file five folders down, or a folder they just picked in
    /// the sidebar. So: what the sidebar is pointing at when that is the half
    /// being worked in, else the folder of the last file on disk the editor
    /// showed.
    /// Whether this row is on its way somewhere else: it was cut, or a folder
    /// that was cut holds it. Drawn faded, the way a file manager does it, so
    /// what a paste will move is on screen rather than remembered.
    ///
    /// One binary search per visible row, over the handful of paths that were
    /// cut — the sorted order puts a folder immediately before everything under
    /// it, so the nearest entry at or before the path is the only one that can
    /// contain it. The same trick [`crate::state::filetree::FileTree::targets`]
    /// is sorted for.
    pub fn is_unsaved(&self, path: &Path) -> bool {
        self.docs.values().any(|doc| doc.path.as_deref() == Some(path) && doc.is_dirty())
    }

    pub fn is_cut(&self, path: &Path) -> bool {
        let at = self.cut.partition_point(|cut| cut.as_path() <= path);
        self.cut
            .get(at.wrapping_sub(1))
            .is_some_and(|cut| path.starts_with(cut))
    }

    /// Whether a keystroke means the file tree.
    ///
    /// The one question the sidebar's map is dispatched on, and the one every
    /// command about a row is gated on — the same answer in both places, so a
    /// chord and the command it fires can never disagree about where the user
    /// is. It takes a visible tree in the half the user is working in, with
    /// nothing over the top of it: a palette and a dialog are their own
    /// keyboards, and they are in front.
    pub fn tree_has_keyboard(&self) -> bool {
        self.win().pane == Pane::Sidebar
            && self.sidebar_visible()
            && self.win().palette.is_none()
            && self.win().dialog.is_none()
    }

    pub fn cwd(&self) -> Option<PathBuf> {
        if self.win().pane == Pane::Sidebar {
            // The row last clicked, not the first of the selection: with
            // several rows picked, the one the pointer is on is the one meant.
            let picked = self
                .tree()
                .anchor()
                .map(|place| place.path.as_path())
                .or_else(|| self.tree().first_selected());
            if let Some(path) = picked {
                // A folder is where things go; a file means the folder it is in.
                let dir = match self.tree_cache.is_dir(path) {
                    true => Some(path.to_path_buf()),
                    false => path.parent().map(|p| p.to_path_buf()),
                };
                if dir.is_some() {
                    return dir;
                }
            }
        }
        self.win()
            .last_dir
            .clone()
            // The folder most recently asked for, which is the top of the
            // sidebar: a folder arriving goes to row zero, so "first on show"
            // and "most recent" are the same row and there is no second
            // ordering to keep.
            .or_else(|| self.folders().into_iter().next())
            // And when there is no folder at all, ours: a save has to land
            // somewhere, and somewhere that survives a reboot. Named here,
            // made by whoever uses it — this runs on the UI thread.
            .or_else(crate::user::scratch_dir)
    }

    /// What the keyboard's modifiers were when this pass's input was read.
    pub fn modifiers(&self) -> egui::Modifiers {
        self.modifiers
    }
}

impl AppState {
    pub(super) fn toggle_smooth_scrolling(&mut self) {
                self.settings_mut().smooth_scrolling = !self.settings().smooth_scrolling;
                let on = self.settings().smooth_scrolling;
                self.set_status(format!(
                    "smooth scrolling {}",
                    if on { "on" } else { "off" }
                ));
                // Off, a view parked between two rows by the last glide would
                // stay there: every scroll from here rounds, so the one it is
                // sitting at has to be rounded too.
                // Rounded as rows: wrapped, rounding the line would land on
                // the next line rather than the next row.
                if !on {
                    let tabs: Vec<TabId> = self.views.keys().copied().collect();
                    for tab in tabs {
                        let Some(view) = self.views.get_mut(&tab) else { continue };
                        let up = view.scroll_y.max(0.0).fract() >= 0.5;
                        view.scroll_y = view.scroll_y.max(0.0).floor();
                        view.scroll_x = view.scroll_x.round();
                        if up {
                            let (y, row) = self.stepped(tab, 1.0);
                            if let Some(view) = self.views.get_mut(&tab) {
                                (view.scroll_y, view.scroll_row) = (y, row);
                            }
                        }
                        self.clamp_scroll(tab);
                    }
                }
    }

    pub(super) fn toggle_word_wrap(&mut self) {
                if let Some((id, true)) =
                    self.toggle_pref(|p| &mut p.word_wrap, crate::user::session::ViewPrefs::word_wrap, "word wrap")
                {
                    // Nothing is left scrolled sideways under a wrapped layout.
                    if let Some(view) = self.views.get_mut(&id) {
                        view.scroll_x = 0.0;
                    }
                }
    }

    pub(super) fn set_color_scheme(&mut self, name: String) {
                self.list_asked = None;
                // Through the settings, not around them: the scheme in force
                // *is* `editor.json`'s answer, and writing it anywhere else
                // would leave the file disagreeing with the window.
                self.win_mut().palette = None;
                let shade = self.theme.shade;
                self.settings_mut().set_scheme(shade, name.clone());
                // Said once it is read, by `SchemeLoaded`.
                self.scheme_wanted = Some((name, true));
    }

    pub(super) fn preview_color_scheme(&mut self, name: String) {
                // A look, not an answer: nothing is written, so `editor.json`
                // never hears about the schemes passed on the way to the one
                // that is kept, and the scheme goes back to what the settings
                // name the moment this palette is answered or dismissed.
                //
                // What is showing is remembered on the palette, so a frame that
                // lands on the row already on screen asks for nothing — a
                // scheme is a file read and seventy selectors run over every
                // window of highlights.
                let showing = self.win().palette.as_ref().and_then(|p| p.preview.clone());
                if showing.as_deref() != Some(name.as_str()) {
                    if let Some(preview) =
                        self.win_mut().palette.as_mut().and_then(|p| p.preview.as_mut())
                    {
                        *preview = name.clone();
                    }
                    self.show_scheme(&name);
                }
    }

    pub(super) fn open_user_file(&mut self, name: &'static str, w: &Workers) {
                // Creating the folder is filesystem work; not on this thread.
                let tx = w.actions.clone();
                std::thread::spawn(move || { let mut task = crate::state::progress::Work::new("Opening the user folder").passing().start(&tx);
                    let _ = tx.send(match crate::user::ensure_file(name) {
                        Ok(path) => Action::OpenPath(path),
                        Err(err) => return task.fail(err),
                    });
                });
    }

    pub(super) fn open_user_folder(&mut self, w: &Workers) {
                // Show the tree straight away; the folder arrives as an action.
                self.show_sidebar();
                let tx = w.actions.clone();
                std::thread::spawn(move || { let mut task = crate::state::progress::Work::new("Opening the user folder").passing().start(&tx);
                    let _ = tx.send(match crate::user::ensure() {
                        Ok(dir) => Action::AddTreeRoot(dir),
                        Err(err) => return task.fail(err),
                    });
                });
    }

    pub(super) fn restore_default_config(&mut self) {
                // The confirmation names the folder, because "restore
                // defaults" is only reassuring when you can see which folder
                // is about to be rewritten.
                let what = match crate::user::dir() {
                    Some(dir) => format!(
                        "Remove your settings, shortcuts and menus from {}, so the \
                         built-in defaults apply?\n\nYour edits to them are lost. \
                         Everything else there — your schemes, your syntaxes, your \
                         session — is left alone.",
                        dir.display()
                    ),
                    None => "Restore the built-in defaults?".to_string(),
                };
                self.ask(dialog::Dialog::confirm(
                    "Restore Default Config",
                    what,
                    dialog::Button::new("Restore", Action::RestoreDefaultConfigNow),
                ));
    }

    pub(super) fn restore_default_config_now(&mut self, w: &Workers) {
                // Nothing is marked as ours here, and nothing needs to be: a
                // restore is the user asking for every one of these answers to
                // be read again, which is what the reload below does and what the
                // watcher would do anyway. The mark is for the writes the user
                // did *not* ask to have read back — a zoom step, a word
                // ignored — and this is the opposite of one.
                //
                // The removals touch disk, so they happen off this thread.
                let tx = w.actions.clone();
                std::thread::spawn(move || { let mut task = crate::state::progress::Work::new("Restoring the default settings").passing().start(&tx);
                    match crate::user::restore_defaults() {
                        // Reloading is what makes it visible without a restart:
                        // the maps in memory came from the files just removed.
                        Ok(dir) => {
                            let _ = tx.send(Action::DefaultsRestored(dir));
                        }
                        Err(err) => {
                            task.fail(err);
                        }
                    }
                });
    }

    pub(super) fn acknowledgements(&mut self, w: &Workers) {
                let tx = w.actions.clone();
                std::thread::spawn(move || { let _task = crate::state::progress::Work::new("Gathering the acknowledgements").passing().start(&tx);
                    let _ = tx.send(Action::ShowText {
                        label: "Acknowledgements".to_string(),
                        text: crate::user::color_scheme::acknowledgements(),
                        syntax: Some(std::sync::Arc::from("Markdown")),
                    });
                });
    }

    pub(super) fn set_language(&mut self, language: Language, w: &Workers) {
                if let Some(id) = self.active_tab_id().and_then(|t| self.views.get(&t)).map(|v| v.doc)
                {
                    // A server is chosen by language, so the one that has
                    // this file is told it is gone before the name changes.
                    if self.docs.get(id).is_some_and(|doc| doc.language != language) {
                        self.withdraw(id, w);
                    }
                    if let Some(doc) = self.docs.get_mut(id) {
                        doc.language = language;
                        doc.highlights.stale();
                        doc.dirty.everything_from(0);
                    }
                    self.request_highlight(id, w);
                    self.announce_if_shown(id, w);
                }
    }

    pub(super) fn set_syntax(&mut self, name: Option<std::sync::Arc<str>>, w: &Workers) {
                if let Some(id) = self.reported_doc_id() {
                    if let Some(doc) = self.docs.get_mut(id) {
                        doc.syntax_choice = name;
                        doc.chosen.syntax = true;
                        doc.highlights.stale();
                        doc.dirty.everything_from(0);
                    }
                    self.request_highlight(id, w);
                    // Its lines in a tab of results are coloured as it is.
                    for results in self.linking_docs(id) {
                        if let Some(doc) = self.docs.get_mut(results) {
                            doc.highlights.stale();
                        }
                        self.request_highlight(results, w);
                    }
                }
    }

    pub(super) fn pin_syntax(&mut self, name: Option<std::sync::Arc<str>>, w: &Workers) {
                let Some(key) = self.reported_doc_id().and_then(|id| {
                    self.docs.get(id).and_then(|d| pin_key(d.path.as_deref()))
                }) else {
                    self.set_status("nothing to pin: this buffer has no file");
                    return;
                };
                match &name {
                    Some(name) => {
                        let name = name.to_string();
                        self.settings_mut().syntax_by_extension.insert(key.clone(), name.clone());
                        self.set_status(format!("{key} opens as {name}"));
                    }
                    None => {
                        self.settings_mut().syntax_by_extension.remove(&key);
                        self.set_status(format!("{key} opens as whatever it looks like"));
                    }
                }
                // A pin is about an extension, so it is about every file that
                // has it — including, very often, the one that is open in
                // another tab. Bounded by the documents open, and only when
                // somebody sets a pin.
                self.recolour_all(w);
    }

    /// Flip one thing the views of a language's files draw, and say what it
    /// came to: "Markdown files now wrap".
    pub(super) fn toggle_syntax_pref(
        &mut self,
        syntax: String,
        pick: fn(&mut ViewPrefs) -> &mut Option<bool>,
        resolve: fn(&ViewPrefs, &Settings, Option<&str>) -> bool,
        does: &str,
    ) {
                // The resolved answer flipped, and written only where it
                // differs from the settings; an entry left saying nothing goes.
                let unsaid = ViewPrefs::default();
                let on = !resolve(&unsaid, self.settings(), Some(&syntax));
                let said = crate::user::session::opinion(on, resolve(&unsaid, self.settings(), None));
                let entries = &mut self.settings_mut().view_by_syntax;
                *pick(entries.entry(syntax.clone()).or_default()) = said;
                if entries.get(&syntax).is_some_and(|prefs| prefs.is_empty()) {
                    entries.remove(&syntax);
                }
                self.set_status(format!("{syntax} files {} {does}", if on { "now" } else { "no longer" }));
    }

    /// Flip whether a save lays out a language's files.
    pub(super) fn toggle_syntax_format(&mut self, syntax: String, w: &Workers) {
        let was_on = self.format_settings.is_on_save(Some(&syntax));
        let mut off = self.format_settings.not_on_save.clone();
        match was_on {
            true => off.push(syntax.clone()),
            false => off.retain(|name| *name != syntax),
        }
        self.set_setting(super::settings_page::Group::Format, "not_on_save".into(), off.into(), w);
        self.set_status(match (was_on, self.format_settings.on_save) {
            (true, _) => format!("{syntax} files are no longer formatted when saved"),
            (false, true) => format!("{syntax} files are now formatted when saved"),
            (false, false) => "format on save is off for every language".to_string(),
        });
    }

    pub(super) fn toggle_auto_edit(&mut self, syntax: String, setting: String) {
                // A flip of the *resolved* answer, like every other toggle: the
                // language is listed when it should stop doing this and taken
                // out again when it should. Nothing is written down to say a
                // language agrees with the switch — that is the switch's job,
                // and a language that agreed in writing would stop following it
                // the day it moved.
                let on = self.settings().auto_edits(Some(&syntax));
                let Some(currently) = on.get(&setting) else {
                    self.set_status(format!("no such setting: {setting}"));
                    return;
                };
                let off = self.settings_mut().auto_edits_off.entry(syntax.clone()).or_default();
                match currently {
                    true => off.push(setting.clone()),
                    false => off.retain(|entry| entry != &setting),
                }
                // A language with nothing to say about any of them is not an
                // entry: an empty list in the file is a line that says nothing.
                if off.is_empty() {
                    self.settings_mut().auto_edits_off.remove(&syntax);
                }
                let now = match currently {
                    true => "off",
                    false => "on",
                };
                self.set_status(format!("{setting} is {now} in {syntax}"));
    }

    pub(super) fn font_read(&mut self, wanted: crate::workers::fonts::Wanted, faces: crate::workers::fonts::Faces) {
        // The flag first: a way out of here that leaves it standing is a font
        // that can never be asked for again.
        self.font_inflight = false;
        // A reply about a name the user has typed past is not an answer to what
        // the settings now say; the frame asks again.
        if wanted.is_of(&self.settings) {
            self.font_faces = Some((wanted, faces));
        }
    }
}
