//! Work that reports into a tab: installing a server, fetching syntaxes.

use super::*;
use crate::workers::lsp::Pick;
use std::collections::BTreeMap;

/// An install under way with no tab to report into: what one that fails is
/// told with.
pub(super) struct UntabbedInstall {
    plan: crate::workers::lsp::Plan,
    output: String,
}

impl UntabbedInstall {
    pub(super) fn new(plan: crate::workers::lsp::Plan) -> UntabbedInstall {
        UntabbedInstall { plan, output: String::new() }
    }
}

impl AppState {
    /// The tab a job is reporting into, if it still has one.
    ///
    /// By the shelf, which is what says what a tab is *about*: the document
    /// under it is only output. Bounded by the shelves there are, which is at
    /// most one per open tab and in practice none.
    pub(super) fn job_view(&self, job: shelf::Job) -> Option<TabId> {
        self.shelves
            .iter()
            .find(|(_, s)| s.job() == Some(job))
            .map(|(id, _)| *id)
    }

    /// The shelf of the tab in front, when it has one. What a command aimed at
    /// "the shelf" means, and the one lookup the frame does to find out whether
    /// there is a row to draw at all.
    pub fn active_shelf(&self) -> Option<TabId> {
        let view = self
            .win()
            .active_tab
            .and_then(|i| self.win().tabs.get(i))
            .map(|tab| tab.id)?;
        self.shelves.contains_key(&view).then_some(view)
    }

    /// Open a tab holding a job's output, with the row that says what can be
    /// done about it — or, when that job already has a tab, put the new output
    /// in the one that exists and bring it to the front.
    ///
    /// One tab per job, for the reason there is one buffer per file: two tabs
    /// reporting the same install would be two accounts of one thing, and a
    /// reply would have to pick between them. A find-files search is the other
    /// case and does not come through here — see `find_files_named` for why a
    /// question asked twice is two tabs. Asking again refills the buffer
    /// exactly as re-running a git command does — the answer is new, the place
    /// you read it is not.
    pub(super) fn open_job_tab(&mut self, document: Document, shelf: shelf::Shelf, w: &Workers) {
        let doc = match shelf.job().and_then(|job| self.job_view(job)).and_then(|view| {
            self.views.get(&view).map(|v| v.doc).map(|doc| (view, doc))
        }) {
            Some((view, doc)) => {
                self.refill(doc, document.text);
                if let Some(existing) = self.docs.get_mut(doc) {
                    existing.segments = document.segments;
                    existing.label = document.label;
                }
                // Back to the top, not merely clamped. A git re-run keeps
                // where you were reading because the answer is the same
                // question asked again; this buffer is a *different* text —
                // the offer, twenty lines of it, where three hundred lines of
                // the last run's output used to be — and a view left scrolled
                // past the end of it shows a blank tab that nothing arrives to
                // correct.
                for view in self.views.values_mut().filter(|v| v.doc == doc) {
                    view.scroll_y = 0.0;
                    view.scroll_row = 0;
                }
                self.focus_view(view);
                doc
            }
            None => {
                let doc = self.docs.insert(document);
                self.open_doc_tab(doc);
                doc
            }
        };
        // Whichever tab it landed in — the one just opened is the active one,
        // and so is the one just brought to the front.
        if let Some(view) = self.win().active_tab.and_then(|i| self.win().tabs.get(i)).map(|t| t.id)
        {
            self.shelves.insert(view, shelf);
        }
        self.request_highlight(doc, w);
    }

    /// Bring the tab showing a view to the front, in whichever window has it.
    ///
    /// And raise that window when it is not this one: a job answered in the
    /// window that already had the tab, with nothing said in the window that
    /// asked, is a command that looks like it did nothing — its output *and*
    /// its status line are over there.
    pub(super) fn focus_view(&mut self, view: TabId) {
        let found = self.windows.iter().find_map(|win| {
            win.tabs
                .iter()
                .position(|tab| tab.id == view)
                .map(|index| (win.id, index))
        });
        if let Some((window, index)) = found {
            if window != self.window {
                self.should_raise = Some(window);
            }
            self.window = window;
            self.win_mut().active_tab = Some(index);
        }
    }

    // ---- offering to install a missing server ------------------------------

    /// Restart, stop or read the log of the server a view's file talks to.
    pub(super) fn lsp_server(&mut self, view: TabId, op: ServerOp, w: &Workers) {
        let servers = self.served(view);
        if servers.is_empty() {
            self.set_status("no language server reads this");
            return;
        }
        let names = servers.iter().map(|by| self.name_of_server(by)).collect::<Vec<_>>().join(" and ");
        for by in servers {
            w.lsp.server(op, by);
        }
        if op == ServerOp::Restart {
            // And its projects are looked at afresh: what was installed since
            // may be why it is being restarted.
            let known: Vec<(PathBuf, Language)> = self.projects.keys().cloned().collect();
            for (path, language) in known {
                self.find_project(&path, language, w);
            }
            self.set_status(format!("restarting {names}"));
        }
        if op == ServerOp::Stop {
            self.set_status(format!("stopped {names}, until restarted"));
        }
    }

    /// A server's question, as a dialog whose buttons are its answers and a
    /// Dismiss, which starts with the keyboard: what a server offers may
    /// be a reload or a download, and Enter must not be how it was agreed to.
    pub(super) fn ask_for_server(
        &mut self,
        asked: ServerQuestion,
        message: String,
        choices: Vec<String>,
        w: &Workers,
    ) {
        // One dialog at a time: a question arriving while another is up waits
        // its turn, and a server asking faster than anyone answers is told no
        // about its oldest rather than queueing forever.
        self.server_questions.push_back((asked, message, choices));
        while self.server_questions.len() > SERVER_QUESTIONS {
            if let Some((oldest, _, _)) = self.server_questions.pop_front() {
                w.lsp.answer(oldest, None);
            }
        }
        self.ask_server_questions();
    }

    /// Take back what a process that has gone asked: waiting, or up in a
    /// window, where answering it would answer nobody.
    pub(super) fn forget_server_questions(&mut self, pid: u32) {
        self.server_questions.retain(|(asked, _, _)| !asked.asked_by(pid));
        for win in &mut self.windows {
            if win.dialog.as_ref().and_then(|d| d.server_question()).is_some_and(|asked| asked.asked_by(pid)) {
                win.dialog = win.questions.pop_front();
            }
        }
        self.ask_server_questions();
    }

    /// Put the waiting server questions up, oldest first, each in a window its
    /// server's files are in, where no dialog is up there.
    pub(super) fn ask_server_questions(&mut self) {
        let here = self.window;
        let mut waiting = std::mem::take(&mut self.server_questions);
        while let Some(question) = waiting.pop_front() {
            self.window = self.window_of_server(&question.0.by());
            match self.win().dialog.is_some() {
                true => self.server_questions.push_back(question),
                false => self.ask_server_question(question),
            }
        }
        self.window = here;
    }

    /// What a server wants known, where its files are.
    pub(super) fn lsp_said(&mut self, by: &crate::workers::lsp::Key, text: String) {
        let about = self.window_of_server(by);
        let here = std::mem::replace(&mut self.window, about);
        self.set_status(text);
        self.window = here;
    }

    fn ask_server_question(&mut self, (asked, message, choices): (ServerQuestion, String, Vec<String>)) {
        let answer = |choice: Option<String>| Action::LspAnswer { asked: asked.clone(), choice };
        let mut buttons: Vec<dialog::Button> = choices
            .iter()
            .map(|title| dialog::Button::new(title.clone(), answer(Some(title.clone()))))
            .collect();
        buttons.push(dialog::Button::new("Dismiss", answer(None)));
        let dismiss = buttons.len() - 1;
        let title = asked.command.clone();
        self.ask(dialog::Dialog {
            title,
            message,
            buttons,
            paths: Vec::new(),
            default: dismiss,
            cancel: dismiss,
        });
    }

    /// A server's log, in a tab of its own.
    /// Asking again refreshes the tab already showing it rather than opening
    /// another.
    pub(super) fn show_lsp_log(&mut self, by: Key, server: String, log: Option<String>, w: &Workers) {
        let Some(log) = log else {
            self.set_status(format!("{server} has not run here"));
            return;
        };
        let text = match log.trim().is_empty() {
            true => Rope::from_str("It has written nothing.\n"),
            false => Rope::from_str(&log),
        };
        // Named by the server, which several languages may share, and by its
        // project: two projects run two servers, and one's log is not the other's.
        let title = match by.1.as_deref().and_then(|r| r.file_name()) {
            Some(project) => format!("{server} log: {}", project.to_string_lossy()),
            None => format!("{server} log"),
        };
        let showing = self
            .docs
            .iter()
            .find(|(_, d)| d.server_log.as_ref().is_some_and(|(s, whose)| *s == server && whose.1 == by.1))
            .map(|(id, _)| id);
        let id = match showing {
            Some(id) => {
                self.refill(id, text);
                self.focus_doc(id);
                id
            }
            None => {
                let mut document = Document::composed(title, text, Language::PlainText, Vec::new());
                document.server_log = Some((server, by));
                let id = self.docs.insert(document);
                self.open_doc_tab(id);
                id
            }
        };
        self.request_highlight(id, w);
    }

    /// The language whose servers a view is about: of the code the caret is in,
    /// or of the *file*, which is not always the view the keyboard is in. A list
    /// of servers already on screen is a composed document with no file behind
    /// it: the same fallback the status line reports through, `reported_doc_id`.
    pub fn language_served(&self, view: TabId) -> Option<Language> {
        let block = self.block_under(view).map(|(block, _)| block.language);
        block.or_else(|| self.served_doc(view).and_then(|d| self.docs.get(d)).map(|d| d.spoken()))
    }

    /// The command: install the server this view's file is missing. Asked for by
    /// name where none is missing, it may be another one that is wanted, so
    /// that shows the ones there are to pick from.
    pub(super) fn offer_install(&mut self, view: TabId, w: &Workers) {
        let Some(language) = self.language_served(view) else { return };
        let missing = self.served(view).into_iter().map(|by| self.lsp_status(&by)).find(|status| matches!(status, LspStatus::NotInstalled { .. }));
        match missing {
            Some(LspStatus::NotInstalled { offer, .. }) => self.install_server(language, offer.as_deref(), w),
            _ => self.show_servers(language, None, w),
        }
    }

    /// Install the server offered for a language, with no tab unless it fails:
    /// whoever asked has said yes already. With none to offer, a tab says how
    /// to get one.
    pub(super) fn install_server(&mut self, language: Language, offer: Option<&str>, w: &Workers) {
        if self.installing(language) {
            self.set_status(format!("already installing the {} language server", language.name()));
            return;
        }
        let offered = |plan: &crate::workers::lsp::Plan| Some(plan.command.as_str()) == offer;
        match crate::workers::lsp::install_plans(language, &self.external).into_iter().find(offered) {
            Some(plan) => self.start_install(language, plan, w),
            None => self.show_servers(language, None, w),
        }
    }

    /// Use a server for a language, or what else was picked, and say so in
    /// `lsp.json`. One that is not installed is offered, in the tab that says
    /// what that runs.
    pub(super) fn pick_language_server(&mut self, language: Language, pick: &Pick, missing: bool, w: &Workers) {
        self.win_mut().palette = None;
        self.use_servers(crate::workers::lsp::picked(&self.lsp_settings, language, pick), w);
        if let Pick::Server(name) = pick
            && missing
        {
            self.servers_tab(language, None, Some(name), w);
        }
    }

    fn use_servers(&mut self, chosen: BTreeMap<String, Vec<String>>, w: &Workers) {
        if chosen != self.lsp_settings.chosen {
            self.set_lsp_settings(crate::user::lsp::Lsp { chosen, ..(*self.lsp_settings).clone() }, w);
            self.user_file_touched(crate::user::UserFile::Lsp);
        }
    }

    /// Have what was just installed be what is used, where it would not be by
    /// itself: another that Murci likes better may be there.
    pub(super) fn use_installed(&mut self, language: Language, name: &str, w: &Workers) {
        let would = match self.lsp_settings.chosen_for(language) {
            // What is left to Murci in a list is looked at as in none.
            Some(names) => names.iter().any(|other| other == name) || names.iter().any(|other| other == crate::workers::lsp::REST) && self.servers.runs_first(language, name),
            None => self.servers.runs_first(language, name),
        };
        if !would {
            self.use_servers(crate::workers::lsp::picked(&self.lsp_settings, language, &Pick::Server(name.to_string())), w);
        }
    }

    /// Whether a server is one of these, or would be were it installed.
    fn may_be(&self, by: &Key, names: &HashSet<&str>) -> bool {
        self.servers.specs(&by.0).iter().any(|spec| names.contains(spec.name.as_str()))
    }

    fn start_install(&mut self, language: Language, plan: crate::workers::lsp::Plan, w: &Workers) {
        let job = shelf::Job::Server(language);
        self.running_jobs.insert(job);
        match self.job_view(job) {
            Some(view) => {
                let shelf = self.install_shelf(language, Some(plan.clone()), None);
                self.shelves.insert(view, shelf);
            }
            None => {
                self.untabbed_installs.insert(language, UntabbedInstall::new(plan.clone()));
            }
        }
        self.set_status(format!("installing {}", plan.command));
        let brought = plan.servers();
        let running = self
            .lsp
            .iter()
            .filter(|(_, status)| matches!(status, LspStatus::Starting(_) | LspStatus::Running(_)))
            .filter(|(by, _)| self.may_be(by, &brought))
            .map(|(by, _)| by.clone())
            .collect();
        crate::workers::install::run(&w.actions, &w.fs, &w.lsp, language, plan, running);
    }

    /// A tab saying which servers there are for a language and the command that
    /// installs each, with the shelf above to run one — or, after an install
    /// that `failed`, why it did, what it printed, and the way to try again.
    pub(super) fn show_servers(&mut self, language: Language, failed: Option<(UntabbedInstall, &str)>, w: &Workers) {
        self.servers_tab(language, failed, None, w);
    }

    /// The same, with the one that is `wanted` picked of them.
    fn servers_tab(&mut self, language: Language, failed: Option<(UntabbedInstall, &str)>, wanted: Option<&str>, w: &Workers) {
        let named = self.lsp_settings.chosen_for(language).into_iter().flatten().filter_map(|name| crate::workers::lsp::by_name(name));
        let mut servers: Vec<_> = crate::workers::lsp::known_for(language).collect();
        servers.extend(named.filter(|known| !crate::workers::lsp::known_for(language).any(|other| other.command == known.command)));
        if servers.is_empty() {
            self.set_status(format!("no language server exists for {}", language.name()));
            return;
        }
        let mut plans = self.offered_installs(language);
        // The first is the one picked.
        plans.sort_by_key(|plan| wanted != Some(plan.command.as_str()));
        let served = self.lsp.iter().any(|(by, status)| matches!(status, LspStatus::Running(_)) && self.servers.languages(&by.0).any(|of| of == language));
        let title = match served {
            true => format!("Language servers for {}", language.name()),
            false => format!("No language server for {}", language.name()),
        };

        let mut text = String::new();
        let mut segments: Vec<Segment> = Vec::new();
        let mut part = |language: Language, words: &str| {
            let start_line = text.lines().count();
            text.push_str(words);
            let end_line = text.lines().count();
            match segments.last_mut() {
                Some(last) if last.language == language => last.end_line = end_line,
                _ => segments.push(Segment { start_line, end_line, language, ..Default::default() }),
            }
        };
        part(Language::Markdown, &format!("# {title}\n\n"));
        if let Some((install, why)) = &failed {
            part(Language::Markdown, &format!("Installing {} failed: {why}\n\n", install.plan.command));
            part(Language::Markdown, "What is downloaded, and from where, is under External Downloads in the settings.\n\n");
        }
        let told = self.lsp_settings.chosen_for(language).map(|names| names.join(", "));
        if let Some(told) = &told {
            let has_rest = self.lsp_settings.chosen_for(language).is_some_and(|names| names.iter().any(|name| name == crate::workers::lsp::REST));
            let told = if told.is_empty() { "none" } else { told };
            let rest = if has_rest { "`...` is what Murci chooses beside those" } else { "No other is used" };
            part(Language::Markdown, &format!("Chosen in lsp.json, under `use`: {told}. {rest}.\n\n"));
        }
        part(Language::Markdown, if served || told.is_some() { "Known, in order:\n\n" } else { "Tried, in order:\n\n" });
        for server in servers {
            part(Language::Markdown, &format!("- {} — {}\n", server.command, server.hint));
        }
        match plans.first() {
            Some(plan) => {
                part(
                    Language::Markdown,
                    &match plan.is_ours() {
                        true => format!("\nAn install goes into the editor's own folder\n{}\n", plan.root.display()),
                        false => format!("\nAn install {}\n", plan.needs),
                    },
                );
                part(Language::Markdown, &format!("\n# Install language server for {}\n", language.name()));
                for plan in &plans {
                    part(Language::Markdown, &format!("\nInstalling {} runs\n\n", plan.command));
                    // The commands are shell, and read as shell.
                    for step in &plan.steps {
                        let env: String = step.env.iter().map(|(key, value)| format!("{key}={value} ")).collect();
                        part(Language::Bash, &format!("{env}{}\n", step.argv.join(" ")));
                    }
                    if let Some(folder) = &plan.folder {
                        part(Language::Markdown, &format!("\nand moves what that leaves to {}\n", folder.display()));
                    }
                }
                part(
                    Language::Markdown,
                    match plans.len() {
                        1 if !plan.is_ours() => "\nThe button above runs it.\n",
                        1 => "\nThe button above runs it. Nothing else on this machine is\ntouched, and removing that folder undoes it.\n",
                        _ => "\nPick one above, and run it from there. Nothing else on this machine is\ntouched, and removing that folder undoes it.\n",
                    },
                );
            }
            None => part(
                Language::Markdown,
                "\nNone of these can be installed from here: get one by hand, or say where you have it, under `servers` in lsp.json.\n",
            ),
        }
        if let Some((install, _)) = &failed {
            part(Language::Markdown, "\n# Output\n");
            part(Language::PlainText, &install.output);
        }

        let document = Document::composed(title, Rope::from_str(&text), Language::Markdown, segments);
        let outcome = failed.is_some().then_some(false);
        let plan = failed.map(|(install, _)| install.plan).or_else(|| plans.into_iter().next());
        let shelf = self.install_shelf(language, plan, outcome);
        self.open_job_tab(document, shelf, w);
    }

    /// What the install shelf says, at each of the three moments it has: the
    /// offer, the run, and how it ended. One place, so the three cannot drift
    /// into three different sentences about the same thing.
    ///
    /// `outcome` is `None` while nothing has been tried. The plan travels
    /// through all three because it is what the run button runs, and it is the
    /// one the document is showing.
    pub(super) fn install_shelf(
        &self,
        language: Language,
        plan: Option<crate::workers::lsp::Plan>,
        outcome: Option<bool>,
    ) -> shelf::Shelf {
        let running = plan.is_some() && outcome.is_none() && self.installing(language);
        let message = match (outcome, &plan) {
            (Some(true), _) => format!("installed the {} language server", language.name()),
            (Some(false), _) => format!("the {} install failed", language.name()),
            (None, _) if running => format!("installing the {} language server…", language.name()),
            (None, Some(plan)) => format!("nothing runs until you say so: {}", plan.command),
            (None, None) => format!("no {} server can be installed from here", language.name()),
        };
        // A run offered while one is going would be the same install twice
        // into the same folder; a run offered after one succeeded would be it
        // for a third time. What is left after a failure is the retry, which
        // is the one case where pressing it again is the point.
        let offer = plan.is_some() && !running && outcome != Some(true);
        let mut buttons = Vec::new();
        // Which server to install, when there is more than one to pick from.
        let choices = self.offered_installs(language);
        if offer && choices.len() > 1 {
            for (index, choice) in choices.iter().enumerate() {
                let picked = plan.as_ref().is_some_and(|plan| plan.command == choice.command);
                buttons.push(
                    shelf::Button::new(choice.command.clone(), Command::PickServer(index))
                        .on(picked)
                        .hinted(choice.needs),
                );
            }
        }
        if offer {
            let caption = match outcome {
                Some(false) => "Try Again",
                _ => "Install",
            };
            let mut button = shelf::Button::new(caption, Command::RunShelf);
            if let Some(plan) = &plan {
                button = button.hinted(match plan.is_ours() {
                    true => format!("into {}", plan.root.display()),
                    false => plan.needs.to_string(),
                });
            }
            buttons.push(button);
        }
        shelf::Shelf {
            kind: shelf::Kind::Job {
                job: shelf::Job::Server(language),
                plan,
            },
            field: None,
            replace: None,
            message,
            buttons,
            busy: running,
            history: None,
        }
    }

    /// Make the server at `index` of the install offer the one Install runs.
    pub(super) fn pick_server(&mut self, view: TabId, index: usize) {
        let Some(shelf::Job::Server(language)) = self.shelves.get(&view).and_then(|s| s.job()) else {
            return;
        };
        if self.installing(language) {
            return;
        }
        let Some(plan) = self.offered_installs(language).into_iter().nth(index) else {
            return;
        };
        let shelf = self.install_shelf(language, Some(plan), None);
        self.shelves.insert(view, shelf);
    }

    /// Whether an install of this language is running: the shelf that would
    /// know is the one being rebuilt, so the answer comes from the job list.
    ///
    /// Any install of a server this language could use counts: one server may
    /// answer several languages, and installing it from a JavaScript file is
    /// installing TypeScript's too — a second run into the same folder at once
    /// is two package managers writing over each other.
    pub fn installing(&self, language: Language) -> bool {
        use crate::workers::lsp::candidates;
        self.running_jobs.iter().any(|job| match job {
            shelf::Job::Server(other) => match self.install_of(*other) {
                Some(plan) => plan.languages().contains(&language),
                // Its tab was closed: whatever it may be of.
                None => other == &language || candidates(*other).iter().any(|a| !a.install.is_empty() && candidates(language).iter().any(|b| a.install == b.install)),
            },
            _ => false,
        })
    }

    /// The install offered or run for a language.
    fn install_of(&self, language: Language) -> Option<&crate::workers::lsp::Plan> {
        let shown = self.job_view(shelf::Job::Server(language)).and_then(|view| self.shelves.get(&view)).and_then(|shelf| shelf.plan());
        shown.or_else(|| self.untabbed_installs.get(&language).map(|install| &install.plan))
    }

    /// What can be installed for a language: its main servers, those the user
    /// names for it, and those that a project is set up for and misses.
    fn offered_installs(&self, language: Language) -> Vec<crate::workers::lsp::Plan> {
        let missing = |name: &str| self.lsp.iter().any(|(by, status)| matches!(status, LspStatus::NotInstalled { .. }) && *by.0 == *name);
        let is_main = |name: &str| crate::workers::lsp::candidates(language).iter().any(|known| known.command == name);
        let plans = crate::workers::lsp::install_plans(language, &self.external);
        let named = self.lsp_settings.chosen_for(language).map_or(&[][..], Vec::as_slice);
        let mut offered: Vec<_> = plans.into_iter().filter(|plan| is_main(&plan.command) || missing(&plan.command)).collect();
        for plan in named.iter().filter_map(|name| crate::workers::lsp::install_plan_of(name, &self.external)) {
            if !offered.iter().any(|other| other.command == plan.command) {
                offered.push(plan);
            }
        }
        offered
    }

    /// Run what the shelf on this view is offering.
    ///
    /// The plan comes from the shelf, so what runs is what the tab under it
    /// showed. Pressing it twice runs it once: the shelf that offered it is
    /// replaced by the one that says it is running, and that one has no button.
    pub(super) fn run_shelf(&mut self, view: TabId, w: &Workers) {
        let Some(shelf) = self.shelves.get(&view) else {
            return;
        };
        // The buttons *are* the offer, so a shelf with none is offering
        // nothing — one that is already running, and one whose install
        // succeeded. This is the guard for both, and it is what makes the
        // command mean exactly what the row on screen says: reached from the
        // palette rather than by pressing a button, it still cannot do
        // something the shelf is not offering.
        if shelf.buttons.is_empty() {
            return;
        }
        match shelf.job() {
            // Enter in the query box. On the two rows that ask a *walk*, that
            // is the walk; on the row about this file the search has already
            // happened as it was typed, so what is left to mean is "the next
            // one".
            None if shelf.buffer().is_some() => self.find_step(view, true, w),
            None => match shelf.find().is_some() {
                true => self.run_find_in_files(view, w),
                false => self.run_find_files(view, w),
            },
            Some(shelf::Job::Server(language)) => {
                // Enter on an offer whose server is already being installed —
                // from here, or from another language it serves.
                let Some(plan) = shelf.plan().cloned().filter(|_| !self.installing(language)) else {
                    return;
                };
                self.start_install(language, plan, w);
            }
            Some(shelf::Job::Syntaxes) => self.update_syntaxes(w),
            Some(shelf::Job::LanguageTool) => self.install_language_tool(w),
        }
    }

    /// The install ended. On success the server is retried straight away —
    /// the whole point was to make it work now, not after a restart.
    /// One that failed with no tab gets it now, unless the user stopped it.
    pub(super) fn install_finished(&mut self, language: Language, ok: bool, stopped: bool, detail: &str, w: &Workers) {
        self.running_jobs.remove(&shelf::Job::Server(language));
        let plan = self.install_of(language).cloned();
        let untabbed = self.untabbed_installs.remove(&language);
        let note = if ok {
            "\ndone — starting the server".to_string()
        } else {
            format!("\nfailed: {detail}")
        };
        self.append_to_job(shelf::Job::Server(language), &note, w);
        let languages = plan.as_ref().map_or_else(|| vec![language], |plan| plan.languages());
        // Every offer this install answered: the one it was run from, and any
        // for a language the same server serves, which waited on it.
        for served in &languages {
            if let Some(view) = self.job_view(shelf::Job::Server(*served)) {
                let plan = self.shelves.get(&view).and_then(|s| s.plan().cloned());
                let shelf = self.install_shelf(*served, plan, Some(ok));
                self.shelves.insert(view, shelf);
            }
        }
        self.set_status(match (ok, stopped) {
            (true, _) => format!("installed the {} language server", language.name()),
            (false, true) => format!("stopped installing the {} language server", language.name()),
            (false, false) => format!("install failed: {detail}"),
        });
        if !ok {
            if let Some(install) = untabbed.filter(|_| !stopped) {
                self.show_servers(language, Some((install, detail)), w);
            }
            return;
        }
        if let Some(plan) = &plan {
            self.use_installed(language, &plan.command, w);
        }
        // Announce every open document the new server answers for again —
        // every language it serves, not only the one it was installed from:
        // the previous `didOpen` went to a server that could not be spawned.
        // One already running has to go for the new one to be looked for, and
        // one given up on has to be forgiven. A restart does both and hands the
        // files back itself: once for the languages sharing the server.
        let brought = plan.as_ref().map_or_else(HashSet::new, |plan| plan.servers());
        let concerned: Vec<(Key, bool)> = self
            .lsp
            .iter()
            .filter(|(by, _)| self.may_be(by, &brought))
            .map(|(by, status)| (by.clone(), matches!(status, LspStatus::NotInstalled { .. } | LspStatus::NotConfigured)))
            .collect();
        for (by, is_missing) in &concerned {
            match is_missing {
                true => drop(self.lsp.remove(by)),
                false => w.lsp.server(ServerOp::Restart, by.clone()),
            }
        }
        // What was told to one that could not start is told again.
        let restarted = |by: &Key| concerned.iter().any(|(other, is_missing)| other == by && !is_missing);
        let waiting: Vec<(DocId, Vec<Key>)> = self
            .docs
            .iter()
            .filter(|(_, doc)| doc.path.is_some())
            .map(|(id, doc)| (id, self.servers_of(doc).into_iter().filter(|by| self.may_be(by, &brought) && !restarted(by)).collect()))
            .filter(|(_, servers): &(DocId, Vec<Key>)| !servers.is_empty())
            .collect();
        for (id, servers) in waiting {
            for by in &servers {
                self.leave_server(id, by, w);
            }
            self.announce_if_shown(id, w);
        }
        // And one that runs may be started with a part of this.
        w.lsp.returned();
    }

    /// Fetch the current Sublime syntax definitions into the user's folder.
    ///
    /// No offer to confirm: it exists only because somebody asked for it by
    /// name, and it writes nowhere but the folder they own.
    pub(super) fn update_syntaxes(&mut self, w: &Workers) {
        let Some(dir) = crate::syntax::sublime::user_syntaxes_dir() else {
            self.set_status("no config directory");
            return;
        };
        if self.running_jobs.contains(&shelf::Job::Syntaxes) {
            self.set_status("already updating syntaxes");
            return;
        }
        let text = format!(
            "# Updating syntax definitions\n\nInto {}\nLayered over the built-in set, so what lands here wins.\n",
            dir.display(),
        );
        let segments = vec![Segment {
            start_line: 0,
            end_line: text.lines().count(),
            language: Language::Markdown,
                    ..Default::default()
        }];
        let document = Document::composed(
            "Sublime syntaxes".to_string(),
            Rope::from_str(&text),
            Language::Markdown,
            segments,
        );
        self.running_jobs.insert(shelf::Job::Syntaxes);
        let shelf = self.syntaxes_shelf(None);
        self.open_job_tab(document, shelf, w);
        self.set_status("updating syntax definitions");
        crate::workers::syntaxes::run(&w.actions, &w.fs, dir, self.external.said("syntaxes").unwrap_or_default());
    }

    /// What the syntax shelf says while it runs, and after it has.
    pub(super) fn syntaxes_shelf(&self, outcome: Option<bool>) -> shelf::Shelf {
        let running = self.running_jobs.contains(&shelf::Job::Syntaxes);
        let message = match outcome {
            None if running => "fetching — a restart is not needed".to_string(),
            None => "nothing is being fetched".to_string(),
            Some(true) => "updated — every open file has been coloured again".to_string(),
            Some(false) => "the update failed".to_string(),
        };
        shelf::Shelf {
            kind: shelf::Kind::Job {
                job: shelf::Job::Syntaxes,
                plan: None,
            },
            field: None,
            replace: None,
            message,
            // Only once it has stopped: asking again mid-fetch is the same
            // fetch into the same folder.
            buttons: match running {
                true => Vec::new(),
                false => vec![shelf::Button::new("Fetch Again", Command::RunShelf)],
            },
            busy: running,
            history: None,
        }
    }

    /// The fetch ended. On success the colourer re-reads the folder and every
    /// open document is coloured again — the point was to see the new
    /// definitions now, not after a restart.
    pub(super) fn syntaxes_finished(&mut self, ok: bool, detail: &str, w: &Workers) {
        self.running_jobs.remove(&shelf::Job::Syntaxes);
        let note = if ok {
            format!("\ndone — {detail}")
        } else {
            format!("\nfailed: {detail}")
        };
        self.append_to_job(shelf::Job::Syntaxes, &note, w);
        if let Some(view) = self.job_view(shelf::Job::Syntaxes) {
            let shelf = self.syntaxes_shelf(Some(ok));
            self.shelves.insert(view, shelf);
        }
        self.set_status(if ok {
            format!("syntax definitions updated — {detail}")
        } else {
            format!("syntax update failed: {detail}")
        });
        if !ok {
            return;
        }
        self.reload_syntaxes();
    }

    pub(super) fn install_language_tool(&mut self, w: &Workers) {
        if !self.running_jobs.insert(shelf::Job::LanguageTool) {
            self.set_status("already installing LanguageTool");
            return;
        }
        self.set_status("downloading LanguageTool, and the Java it runs on");
        crate::workers::languagetool::install::run(&w.actions, &w.fs, &w.prose, &self.external);
    }

    /// Whether this document would be checked if LanguageTool were installed,
    /// and nobody is installing it. Not before its syntax is known, or the
    /// offer would flash over code.
    pub fn wants_language_tool(&self, doc: &Document) -> bool {
        let config = &self.language_tool;
        self.language_tool_missing
            && config.server.is_empty()
            && doc.syntax.is_some()
            && config.checks(doc.path.as_deref(), doc.syntax.as_deref())
            && !self.running_jobs.contains(&shelf::Job::LanguageTool)
    }

    /// Every open document asks again: what it asked before had no answer.
    pub(super) fn language_tool_installed(&mut self, ok: bool, stopped: bool, detail: &str, w: &Workers) {
        self.running_jobs.remove(&shelf::Job::LanguageTool);
        self.set_status(match (ok, stopped) {
            (true, _) if !self.language_tool.enabled => "installed LanguageTool; Language Tool is off".to_string(),
            (true, _) if !self.language_tool.server.is_empty() => {
                format!("installed LanguageTool; {} is used while \"server\" names it", self.language_tool.server)
            }
            (true, _) => "installed LanguageTool".to_string(),
            (false, true) => "stopped installing LanguageTool".to_string(),
            (false, false) => format!("LanguageTool was not installed: {detail} (its address is under External Downloads in the settings)"),
        });
        if !ok {
            return;
        }
        let docs: Vec<DocId> = self.docs.keys().collect();
        for id in docs {
            if let Some(doc) = self.docs.get_mut(id) {
                doc.prose_sent = None;
            }
            self.request_corrections(id, w);
        }
    }

    /// Append a line to the tab a job is reporting into, if it is still open.
    ///
    /// The document is read-only to the *user*; this is the program writing
    /// what it is doing into it, which is the only reason it exists.
    pub(super) fn append_to_job(&mut self, job: shelf::Job, line: &str, w: &Workers) {
        if let shelf::Job::Server(language) = job
            && let Some(install) = self.untabbed_installs.get_mut(&language)
        {
            install.output.push('\n');
            install.output.push_str(line);
            return;
        }
        let Some(id) = self.job_view(job) else {
            return;
        };
        let Some(view) = self.views.get(&id) else {
            return;
        };
        let doc_id = view.doc;
        let Some(doc) = self.docs.get_mut(doc_id) else {
            return;
        };
        let at = doc.len_chars();
        doc.apply_edit(&Edit {
            start: at,
            removed: String::new(),
            inserted: format!("\n{line}"),
        });
        // Output is output: plain, and not pretending to be markdown.
        let from = doc.text.char_to_line(at);
        doc.segments.retain_mut(|s| {
            s.end_line = s.end_line.min(from);
            s.start_line < s.end_line
        });
        let end_line = doc.len_lines();
        match doc.segments.last_mut().filter(|last| last.end_line == from && last.language == Language::PlainText) {
            Some(last) => last.end_line = end_line,
            None => doc.segments.push(Segment { start_line: from, end_line, language: Language::PlainText, ..Default::default() }),
        }
        // Follow the output the way a console does — through the caret, which
        // is what the editor already knows how to scroll to.
        let end = doc.len_chars();
        if let Some(view) = self.views.get_mut(&id) {
            view.set_cursor(end, false);
        }
        self.request_highlight(doc_id, w);
    }
}
