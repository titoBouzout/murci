//! Git, as the menus and the commit buffer ask for it.

use super::*;

/// The line of git's output that says why it failed.
fn complaint(text: &str) -> &str {
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let says_why = |line: &&str| line.starts_with("fatal:") || line.starts_with("error:");
    lines.clone().find(says_why).or_else(|| lines.next_back()).unwrap_or_default()
}

/// Where a move goes as git is told it, from the root of its repository. The
/// desktop answers with real names, and `root` may be a link to one. A place
/// outside is told whole, for git to refuse.
fn moved_to(root: &Path, to: &Path) -> String {
    let inside = to.strip_prefix(root).ok().or_else(|| to.strip_prefix(crate::disk::real(root).ok()?).ok());
    inside.unwrap_or(to).to_string_lossy().into_owned()
}

impl AppState {
    /// Ask which branch a file's repository is on.
    ///
    /// Asked when a file arrives, when it is written, and when it moves —
    /// which is when the answer can have changed for a reason the editor knows
    /// about. A branch switched from outside while the file sits open is not
    /// news that reaches here, and the next save picks it up.
    pub(super) fn ask_git(&mut self, path: &Path, w: &Workers) {
        let Some(dir) = path.parent().map(Path::to_path_buf) else {
            return;
        };
        if self.git_asks.insert(dir.clone()) {
            w.fs.git_head(dir);
        }
    }

    /// Do something to the repositories a selection touches.
    ///
    /// The one door into git, whether the ask came from a chord, the palette, a
    /// right-click in the tree or an answer to one of its own questions. It
    /// runs in three passes, and each of them can send it away and be re-entered
    /// with the answer: confirm what destroys work, ask for what is missing,
    /// then run — once per repository the selection touched.
    ///
    /// Cost is the selection: `repos` walks up from the paths that were
    /// pointed at, and nothing here lists or descends anything.
    pub(super) fn git_run(
        &mut self,
        op: crate::git::Op,
        paths: Vec<PathBuf>,
        confirmed: bool,
        from: Option<DocId>,
        w: &Workers,
    ) {
        // Whatever asked is answered: a message typed into the field, a branch
        // picked out of the list. It goes down *first*, because an operation
        // that still wants something puts another one up below, and closing
        // afterwards would take that one with it.
        self.win_mut().palette = None;

        // Nowhere was pointed at: asked for after the address.
        if matches!(op, crate::git::Op::Clone(_)) && paths.is_empty() {
            if op.missing().is_some() {
                self.win_mut().palette = Some(palette::Palette::git_text(op, paths));
                return;
            }
            let (tx, start) = (w.actions.clone(), self.cwd());
            ask_the_desktop(&w.actions, move || {
                if let Some(folder) = super::sidebar::dialog_in(start).set_title("Clone into").pick_folder() {
                    let _ = tx.send(Action::GitRun { op, paths: vec![folder], confirmed });
                }
            });
            return;
        }

        let (tx, window) = (w.actions.clone(), self.window);
        std::thread::spawn(move || { let _task = progress::Work::new("Looking for the repository").passing().start(&tx);
            let repos = crate::git::places(&op, &paths);
            let _ = tx.send(Action::GitRunIn { op, paths, repos, confirmed, from, window });
        });
    }

    /// [`AppState::git_run`], with the repositories found.
    pub(super) fn git_run_in(
        &mut self,
        op: crate::git::Op,
        paths: Vec<PathBuf>,
        repos: Vec<crate::git::Repo>,
        confirmed: bool,
        from: Option<DocId>,
        w: &Workers,
    ) {
        let Some(first) = repos.first() else {
            self.set_status(match &op {
                // The one that fails for a reason of its own: a diff is
                // between two things, and any other number of them is a
                // selection to fix rather than a repository to look for.
                crate::git::Op::Compare => format!(
                    "Compare needs two files: {} selected",
                    paths.len()
                ),
                op if op.needs_repo() => "no git repository here".to_string(),
                _ => "nothing here to do that to".to_string(),
            });
            return;
        };

        // Some of them mean one repository or nothing: the branch to switch to
        // exists in this checkout and not that one, and the path to move to is
        // relative to *this* root. Rather than pick one and be wrong, it says
        // so and does nothing.
        if op.one_repo() && repos.len() > 1 {
            self.set_status(format!(
                "{} works on one repository at a time: {} are selected",
                op.caption().trim_end_matches('…'),
                repos.len()
            ));
            return;
        }

        // Asked once for the whole selection rather than once per repository:
        // one question with one answer is what pressing a menu entry means.
        if !confirmed
            && let Some(question) = op.confirm(&repos) {
                let yes = op.caption().trim_end_matches('…').to_string();
                self.ask(dialog::Dialog::confirm(
                    "Git",
                    question,
                    dialog::Button::new(
                        yes,
                        Action::GitRun {
                            op,
                            paths,
                            confirmed: true,
                        },
                    ),
                ));
                return;
            }

        // Whatever it still wants, asked for once — and asked again after the
        // answer, because an operation can want two things (a name, then the
        // branch to grow it from) and each answer is the same trip round.
        if let Some(need) = op.missing() {
            match need {
                crate::git::Need::Text(_) => {
                    self.win_mut().palette = Some(palette::Palette::git_text(op, paths));
                }
                crate::git::Need::Place => match first.rel.first() {
                    Some(rel) => {
                        let root = first.root.clone();
                        super::sidebar::ask_for_place(w, root.join(rel), "Rename", str::to_string, move |_, to| Action::GitRun {
                            op: crate::git::Op::Move(moved_to(&root, &to)),
                            paths,
                            confirmed: true,
                        });
                    }
                    None => self.set_status("the repository itself is not git's to rename"),
                },
                // A message is written, not typed into a box: a buffer, with
                // the instructions at the top of it, and Save is the commit.
                crate::git::Need::Message => self.git_message_buffer(op, paths, &repos, w),
                // The list is one repository's — the first, when several were
                // picked — because there is one palette and one pick. The
                // branch it answers with is then applied to all of them, which
                // is what switching a group of checkouts to the same branch
                // means.
                crate::git::Need::Branch { remotes } => {
                    let root = first.root.clone();
                    let req = self.next_git;
                    self.next_git += 1;
                    let window = self.window;
                    let task = progress::Work::new("Listing branches").passing().start(&w.actions);
                    self.git_jobs
                        .insert(req, GitJob::Branches { op, paths, window, task });
                    crate::workers::git::branches(&w.actions, req, root, remotes);
                }
            }
            return;
        }

        // One clone of the handle for the whole run: `git_dispatch` takes
        // `&mut self`, and the argv it is being handed came out of state.
        let cfg = self.git_settings.clone();
        for repo in &repos {
            let run = op.plan(repo, &cfg);
            self.git_dispatch(run, None, from, true, w);
        }
        // Read from the disk, where what was typed since is not.
        if matches!(op, crate::git::Op::Compare)
            && let Some(name) = self.docs.values().filter(|doc| doc.edited()).filter_map(|doc| doc.path.as_ref()).find(|path| paths.contains(path)).and_then(|path| path.file_name())
        {
            self.set_status(format!("{} is compared as it was saved, without your changes since", name.to_string_lossy()));
        }
    }

    /// Compare two, and ask for whichever of them were not picked: a folder for
    /// a folder, and otherwise a file.
    pub(super) fn compare_with(&mut self, paths: Vec<PathBuf>, w: &Workers) {
        // Two are compared, and what is wrong with more is said there.
        if paths.len() > 1 {
            return self.git_run(crate::git::Op::Compare, paths, false, None, w);
        }
        let (tx, start, first) = (w.actions.clone(), self.cwd(), paths.into_iter().next());
        ask_the_desktop(&w.actions, move || {
            let Some(first) = first.or_else(|| super::sidebar::dialog_in(start).set_title("Compare").pick_file()) else { return };
            let name = first.file_name().unwrap_or(first.as_os_str()).to_string_lossy();
            let dialog = super::sidebar::dialog_in(first.parent().map(PathBuf::from)).set_title(format!("Compare {name} with"));
            let second = if first.is_dir() { dialog.pick_folder() } else { dialog.pick_file() };
            if let Some(second) = second {
                let _ = tx.send(Action::GitRun { op: crate::git::Op::Compare, paths: vec![first, second], confirmed: false });
            }
        });
    }

    /// Open the buffer a commit message is written in.
    ///
    /// A real buffer, not the composed kind the output goes in: it is text the
    /// user is writing, so it edits, undoes and spell-checks like anything
    /// else, and the caret starts under the instructions ready to type. It has
    /// no file — saving it is the commit, and closing it is abandoning one —
    /// so nothing about it is written to disk or carried across a restart.
    ///
    /// One at a time per selection: asking again while one is open goes back to
    /// it rather than starting a second message for the same commit.
    pub(super) fn git_message_buffer(
        &mut self,
        op: crate::git::Op,
        paths: Vec<PathBuf>,
        repos: &[crate::git::Repo],
        w: &Workers,
    ) {
        let pending = crate::git::Pending {
            op: op.clone(),
            paths,
        };
        if let Some(id) = self
            .docs
            .iter()
            .find(|(_, doc)| doc.commit.as_deref() == Some(&pending))
            .map(|(id, _)| id)
        {
            self.focus_doc(id);
            self.set_status("the message for this commit is already open");
            return;
        }

        let text = crate::git::message_template(repos);
        let end = text.chars().count();
        let title = repos
            .first()
            .map(|repo| op.title(repo))
            .unwrap_or_else(|| "Commit".to_string());
        let mut document = Document::new(None, Rope::from_str(&text));
        document.label = Some(title);
        // The syntax git's own editor uses for this: the instructions read as
        // comments because that is what they are.
        document.syntax_choice = Some(std::sync::Arc::from("Git Commit"));
        document.commit = Some(Box::new(pending));
        let id = self.docs.insert(document);
        self.open_doc_tab(id);
        // Below the instructions, where the message goes. Read first, typed
        // second, in that order down the buffer.
        if let Some(tab) = self.win().active_tab_id()
            && let Some(view) = self.views.get_mut(&tab) {
                view.set_cursor(end, false);
            }
        self.request_highlight(id, w);
    }

    /// Save on a commit-message buffer: strip the comments, and commit.
    ///
    /// There is no file to write — the save *is* the operation, which is what
    /// makes the gesture the same one it is everywhere else: this text is
    /// finished, do something with it. The buffer stays until the commit lands,
    /// so a commit git refuses leaves the message where it was written rather
    /// than making you type it again.
    pub(super) fn git_commit_buffer(&mut self, doc: DocId, w: &Workers) {
        let Some(document) = self.docs.get(doc) else {
            return;
        };
        let Some(pending) = document.commit.clone() else {
            return;
        };
        // The whole buffer, which is a commit message: bounded by what a person
        // typed, and read once, when they say they have finished.
        let message = crate::git::message_from(&document.text.to_string());
        if message.is_empty() {
            self.set_status("nothing to commit: the message is empty");
            return;
        }
        self.git_run(
            pending.op.with_text(&message),
            pending.paths.clone(),
            true,
            Some(doc),
            w,
        );
    }

    /// The commit landed: the message it was written from has done its job.
    ///
    /// Every view of it, in whichever window — the buffer is one thing and the
    /// tabs onto it are another, which is the fourth rule holding here as it
    /// does for files.
    pub(super) fn git_close_message(&mut self, doc: DocId, w: &Workers) {
        let views: Vec<TabId> = self
            .views
            .iter()
            .filter(|(_, view)| view.doc == doc)
            .map(|(id, _)| *id)
            .collect();
        for view in views {
            self.apply(Action::CloseView(view), w);
        }
    }

    /// Send one planned run to the worker.
    ///
    /// One run per view in flight: an identical run already going is this run,
    /// so holding F5 down on a `status` tab is one `git status` after another
    /// and never a queue of them. `doc` is the buffer the answer goes back
    /// into — passed in by a re-run, and worked out here for a fresh ask, so
    /// that "Status" on a folder lands in the tab already showing its status.
    pub(super) fn git_dispatch(
        &mut self,
        run: crate::git::Run,
        doc: Option<DocId>,
        from: Option<DocId>,
        focus: bool,
        w: &Workers,
    ) {
        if run.steps.is_empty() {
            self.set_status("nothing to run");
            return;
        }
        let doc = doc.or_else(|| self.git_doc_showing(&run));
        if self.git_jobs.values().any(|job| {
            matches!(job, GitJob::Run { run: other, .. } if other.same_view(&run))
        }) || self.git_queue.iter().any(|pending| pending.run.same_view(&run))
        {
            return;
        }
        // One write at a time per repository. Git locks the index to write, so
        // a commit sent off while a pull is going does not wait its turn — it
        // fails on `index.lock`, and the failure reads as the editor's rather
        // than as two things having been asked for at once.
        if run.op.writes() && self.git_busy(&run.root) {
            self.set_status(format!("{}: waiting for git…", run.title));
            let req = self.next_git;
            self.next_git += 1;
            let actions = w.actions.clone();
            let task = progress::Work::new(format!("{}: waiting for git", run.title))
                .stopped_by(move || {
                    // Nobody left to tell: the editor is going.
                    let _ = actions.send(Action::GitUnqueue { req });
                })
                .start(&w.actions);
            self.git_queue.push(GitPending {
                req,
                task,
                run,
                doc,
                from,
                window: self.window,
            });
            return;
        }
        // Something to read gets its buffer now, not when the command ends:
        // the tab appears with what is being run at the top of it and fills as
        // the answer arrives, so a slow one looks like work happening rather
        // than like nothing happening. The ones that report to the status line
        // get no tab unless what they say turns out to deserve one.
        let doc = match run.tab {
            true => Some(self.git_buffer(&run, doc, w)),
            false => doc,
        };
        let req = self.next_git;
        self.next_git += 1;
        let window = self.window;
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.set_status(format!("{}…", run.title));
        self.git_jobs.insert(
            req,
            GitJob::Run {
                run: Box::new(run.clone()),
                doc,
                window,
                text: String::new(),
                cancel: std::sync::Arc::clone(&cancel),
                task: progress::Work::new(run.title.clone()).stopped_at(&cancel).start(&w.actions),
                from,
                focus,
            },
        );
        crate::workers::git::run(&w.actions, w.fs.quiet(), req, run, cancel);
    }

    /// Is something already writing to this repository?
    ///
    /// Bounded by what is running, which is a handful at the very most.
    pub(super) fn git_busy(&self, root: &Path) -> bool {
        self.git_jobs.values().any(|job| {
            matches!(job, GitJob::Run { run, .. } if run.op.writes() && run.root == root)
        })
    }

    /// A repository has come free: send off the first thing that was waiting
    /// for it, if anything was.
    ///
    /// One at a time, in the order they were asked for — the queue is a line,
    /// not a burst held back — and only the first, because dispatching it makes
    /// the repository busy again for whatever is behind it.
    pub(super) fn git_next_in_line(&mut self, root: &Path, w: &Workers) {
        if self.git_busy(root) {
            return;
        }
        let Some(at) = self.git_queue.iter().position(|p| p.run.root == root) else {
            return;
        };
        let pending = self.git_queue.remove(at);
        pending.task.withdraw();
        let window = self.window;
        // Sent from the window that asked for it, so its tab opens there and
        // its answer lands there, however long the wait was.
        if self.win_by(pending.window).is_some() {
            self.window = pending.window;
        }
        self.git_dispatch(pending.run, pending.doc, pending.from, true, w);
        if self.win_by(window).is_some() {
            self.window = window;
        }
    }

    /// Something a run printed, on its way to where it is being read.
    ///
    /// Kept as well as shown: a run with no tab of its own — a `push`, a
    /// `pull` — is a line on the status line if that is all it says, and a
    /// report if it turns out to be more, and neither is known until it ends.
    pub(super) fn git_output(&mut self, req: u64, chunk: String, w: &Workers) {
        let Some(GitJob::Run { doc, text, .. }) = self.git_jobs.get_mut(&req) else {
            return;
        };
        text.push_str(&chunk);
        let Some(doc) = *doc else { return };
        self.git_append(doc, &chunk, w);
    }

    /// Add to the end of a git buffer.
    ///
    /// Straight onto the rope rather than through `apply_edit`: this is the
    /// program writing what a command said into a read-only buffer, not an
    /// edit, and it has no business in anybody's undo history. The colours are
    /// asked for from the line the text was added at — the lines above it did
    /// not change — and the request coalesces, so a hundred chunks are not a
    /// hundred colouring passes.
    pub(super) fn git_append(&mut self, doc: DocId, chunk: &str, w: &Workers) {
        let Some(document) = self.docs.get_mut(doc) else {
            return;
        };
        let at = document.len_chars();
        let from = document.text.char_to_line(at);
        let lines = document.len_lines();
        document.text.insert(at, chunk);
        document.version += 1;
        document.dirty.edited(from, 0, document.len_lines() - lines);
        self.request_highlight(doc, w);
    }

    /// Stop whatever git is doing for this window.
    ///
    /// A store into an atomic and nothing else: the worker notices, kills its
    /// child and replies as it would have anyway, so the job is cleared by the
    /// reply rather than by anyone guessing here that it has stopped.
    pub(super) fn git_cancel(&mut self, w: &Workers) {
        let window = self.window;
        // What has not started yet simply goes: there is no child to kill and
        // nothing has happened, so it is dropped rather than run and stopped.
        let mut stopped = 0;
        for pending in self.git_queue.extract_if(.., |pending| pending.window == window) {
            pending.task.finish(progress::Ended::Stopped);
            stopped += 1;
        }
        for job in self.git_jobs.values() {
            if let GitJob::Run { cancel, window: at, .. } = job
                && *at == window {
                    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                    stopped += 1;
                }
        }
        let _ = w;
        if stopped > 0 {
            self.set_status("stopping…");
        }
    }

    /// Whether git has something running or waiting that this window asked for.
    pub fn git_running(&self) -> bool {
        self.git_queue.iter().any(|pending| pending.window == self.window)
            || self.git_jobs.values().any(|job| matches!(job, GitJob::Run { window, .. } if *window == self.window))
    }

    /// What is taking time, for the status line's indicator and the list behind
    /// it. Read-only: a task is opened, advanced and closed by the worker
    /// doing the work, through `Action::Task` like every other reply.
    pub fn tasks(&self) -> &progress::Tasks {
        &self.tasks
    }

    /// The buffer already showing this exact run, if one is open. Bounded by
    /// the documents that exist, which is what is open — never a search of
    /// anything on disk.
    pub(super) fn git_doc_showing(&self, run: &crate::git::Run) -> Option<DocId> {
        self.docs
            .iter()
            .find(|(_, doc)| doc.git.as_deref().is_some_and(|other| other.same_view(run)))
            .map(|(id, _)| id)
    }

    /// What a run said.
    pub(super) fn git_finished(&mut self, req: u64, outcome: crate::git::Outcome, w: &Workers) {
        let Some(GitJob::Run {
            run,
            doc,
            window,
            text,
            from,
            focus,
            task,
            ..
        }) = self.git_jobs.remove(&req)
        else {
            return;
        };
        self.doubt_changes();
        task.finish(match outcome {
            crate::git::Outcome::Done => progress::Ended::Done,
            crate::git::Outcome::Cancelled => progress::Ended::Stopped,
            crate::git::Outcome::Failed => progress::Ended::Failed(complaint(&text).to_string()),
        });
        // Back where it was asked, however long it took and wherever the user
        // has moved to since. A window closed in the meantime leaves the reply
        // in the one that is current, which is the only place left to put it.
        if self.win_by(window).is_some() {
            self.window = window;
        }
        let run = *run;
        let text = text.trim().to_string();
        let doc = doc.filter(|id| self.docs.contains_key(*id));

        match outcome {
            // Stopped on purpose: not a failure, and not a report. What did
            // arrive stays in the tab that was filling with it, marked so that
            // half an answer is not read as the whole of one.
            crate::git::Outcome::Cancelled => {
                if let Some(doc) = doc {
                    self.git_append(doc, "\n… stopped\n", w);
                }
                self.set_status(format!("{}: stopped", run.title));
                self.git_next_in_line(&run.root, w);
                return;
            }
            // What went wrong is *output*, and output goes where output goes:
            // a rejected push and a merge conflict are several lines you want
            // to scroll, select and copy, and a modal box gives you none of
            // that. So it lands in a tab like any other answer, and the status
            // line says which operation it was.
            crate::git::Outcome::Failed => {
                let said = match text.is_empty() {
                    true => "it failed, and said nothing about why".to_string(),
                    false => text.clone(),
                };
                match doc {
                    Some(doc) if focus => self.focus_doc(doc),
                    Some(_) => {}
                    None => {
                        let doc = self.git_buffer(&run, None, w);
                        self.git_append(doc, &format!("{said}\n"), w);
                    }
                }
                self.set_status(format!(
                    "{} failed",
                    run.op.caption().trim_end_matches('…')
                ));
                self.git_next_in_line(&run.root, w);
                return;
            }
            crate::git::Outcome::Done => {}
        }

        // What it was written from has done its job.
        if let Some(from) = from {
            self.git_close_message(from, w);
        }

        // A comparison that printed nothing found nothing, and an empty tab
        // under a `--no-index` command line does not say so: the answer to
        // "are these the same file" is worth a sentence.
        if matches!(run.op, crate::git::Op::Compare) && text.is_empty()
            && let Some(doc) = doc {
                self.git_append(doc, "the two files are identical\n", w);
            }

        match doc {
            // Already read as it arrived; there is nothing left to place.
            Some(doc) if focus => self.focus_doc(doc),
            Some(_) => {}
            // A short operation that turned out to have plenty to say — a
            // `pull` that merged twelve files — is a report, not a line.
            None if text.chars().count() > GIT_STATUS_MAX => {
                let doc = self.git_buffer(&run, None, w);
                self.git_append(doc, &format!("{text}\n"), w);
            }
            None => {
                // One line: a status line is one line, and git writes its
                // answers as sentences across two or three.
                let said: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
                self.set_status(match said.is_empty() {
                    true => format!("{}: nothing to report", run.title),
                    false => said,
                });
            }
        }

        // A move is a retarget, and `PathMoved` is the only thing allowed to
        // do one: the buffer, its history and its carets stay, and the tabs
        // above and below it follow the name. Doing the bookkeeping here would
        // be the fifth rule broken in the one place most likely to break it.
        if let crate::git::Op::Move(to) = &run.op
            && let Some(from) = run.rel.first() {
                let from = run.root.join(from);
                let to = run.root.join(to);
                self.apply(Action::PathMoved { from, to }, w);
            }
        if run.op.changes_branch() {
            self.git_reask_branch(&run.root, w);
        }
        if run.op == crate::git::Op::Revert {
            self.git_reverted(&run, w);
        }
        // Whatever was waiting on this repository can go now.
        self.git_next_in_line(&run.root, w);
    }

    /// What was typed and not saved goes too: git put back the files, and a
    /// buffer edited since reads its own again. Undo brings the text back.
    fn git_reverted(&mut self, run: &crate::git::Run, w: &Workers) {
        let picked: Vec<PathBuf> = match run.rel.is_empty() {
            true => vec![run.root.clone()],
            false => run.rel.iter().map(|rel| run.root.join(rel)).collect(),
        };
        let edited: Vec<PathBuf> = self
            .docs
            .values()
            .filter(|doc| doc.edited())
            .filter_map(|doc| doc.path.clone())
            .filter(|path| picked.iter().any(|under| path.starts_with(under)))
            .collect();
        for path in edited {
            self.apply(Action::ReloadPath(path), w);
        }
    }

    /// A repository's `HEAD` was written: ask again what branch the open files
    /// are on. Which of them are in *that* repository is for the disk to say,
    /// so every folder with a file open is asked about, off this thread.
    pub(super) fn git_head_changed(&mut self, w: &Workers) {
        self.git_reask_branch(Path::new(""), w);
    }

    /// The branch on the status line, asked for again after something that can
    /// have changed it.
    ///
    /// Bounded by the documents that are open under that repository, and one
    /// question per folder however many of them are in it — the same shape
    /// `ask_git` uses, which is why it answers by folder.
    pub(super) fn git_reask_branch(&mut self, root: &Path, w: &Workers) {
        let dirs: HashSet<PathBuf> = self
            .docs
            .values()
            .filter_map(|doc| doc.path.as_deref())
            .filter(|path| path.starts_with(root))
            .filter_map(|path| path.parent().map(Path::to_path_buf))
            .collect();
        for dir in dirs {
            // Out first: a question already in flight was asked before the
            // branch moved, and its answer is about where we were.
            self.git_asks.remove(&dir);
            self.git_asks.insert(dir.clone());
            w.fs.git_head(dir);
        }
    }

    /// The buffer a run's output goes into: the one already showing that run,
    /// emptied, or a new one — with the command line at the top of it either
    /// way, so a tab says what produced it and two tabs side by side say which
    /// is which.
    ///
    /// Made when the run is *dispatched*, not when it ends: the tab is there
    /// while the command is still going, and fills as the answer arrives. The
    /// buffer is composed, like a hover or an install report — no file under
    /// it, read-only, so it is never dirty, closing it asks nothing and the
    /// session does not try to bring it back. Everything else about it is an
    /// ordinary document: it highlights, scrolls, searches and selects through
    /// exactly the same code, and a patch only has to say which
    /// `.sublime-syntax` to colour it with.
    pub(super) fn git_buffer(
        &mut self,
        run: &crate::git::Run,
        doc: Option<DocId>,
        w: &Workers,
    ) -> DocId {
        let header = format!("{}\n\n", run.command_line());
        let existing = doc
            .filter(|id| self.docs.contains_key(*id))
            .or_else(|| self.git_doc_showing(run));
        let id = match existing {
            Some(id) => {
                // Where you were reading, as far as the new answer reaches: a
                // re-run of `status` after a commit should not throw the view
                // back to the top of a long diff. The scroll is in lines, so
                // it survives the buffer being emptied and refilled.
                self.refill(id, Rope::from_str(&header));
                if let Some(document) = self.docs.get_mut(id) {
                    document.label = Some(run.title.clone());
                    document.syntax_choice = run.syntax.map(std::sync::Arc::from);
                    document.git = Some(Box::new(run.clone()));
                }
                self.focus_doc(id);
                id
            }
            None => {
                let mut document = Document::composed(
                    run.title.clone(),
                    Rope::from_str(&header),
                    Language::PlainText,
                    Vec::new(),
                );
                // A patch is a patch wherever it came from. Named rather than
                // guessed at: there is no file name here for the colourer to
                // read it off.
                document.syntax_choice = run.syntax.map(std::sync::Arc::from);
                // Which run made this, for two reasons: so asking the same
                // question again lands back here rather than in a third tab,
                // and so reload can ask it again. Only a run that *reads* is
                // re-run — see `reload_tab` — so what a keystroke can repeat
                // is never a commit.
                document.git = Some(Box::new(run.clone()));
                let id = self.docs.insert(document);
                self.open_doc_tab(id);
                id
            }
        };
        self.request_highlight(id, w);
        id
    }

    /// Bring the tab showing a document to the front, in whichever window has
    /// it: the answer to a question asked here may be showing over there.
    pub(super) fn focus_doc(&mut self, doc: DocId) {
        let found = self.windows.iter().find_map(|win| {
            win.tabs
                .iter()
                .position(|tab| self.views.get(&tab.id).is_some_and(|v| v.doc == doc))
                .map(|index| (win.id, index))
        });
        if let Some((window, index)) = found {
            self.window = window;
            self.win_mut().active_tab = Some(index);
        }
    }

    /// The branches a repository turned out to have: the list the operation
    /// waiting on one of them is picked out of.
    pub(super) fn git_branches_listed(
        &mut self,
        req: u64,
        branches: Vec<String>,
        ok: bool,
        detail: &str,
    ) {
        let Some(GitJob::Branches { op, paths, window, task }) = self.git_jobs.remove(&req) else {
            return;
        };
        if self.win_by(window).is_some() {
            self.window = window;
        }
        if !ok {
            // One line: git's answer to "what branches are there" fails in a
            // sentence — no repository, no HEAD — and there is no tab to open
            // because nothing was being read.
            let said: String = detail.split_whitespace().collect::<Vec<_>>().join(" ");
            let said = if said.is_empty() { "git could not list the branches".into() } else { said };
            task.finish(progress::Ended::Failed(said.clone()));
            self.set_status(said);
            return;
        }
        drop(task);
        if branches.is_empty() {
            self.set_status("no branches yet: nothing has been committed");
            return;
        }
        self.win_mut().palette = Some(palette::Palette::git_branches(op, paths, &branches));
    }
}

impl AppState {
    pub(super) fn git_branch(&mut self, dir: PathBuf, branch: Option<String>) {
                self.git_asks.remove(&dir);
                self.doubt_changes();
                // Every document in that folder, because the question was
                // about the folder: opening ten files out of one directory is
                // one read and ten answers. Bounded by what is open.
                for doc in self.docs.values_mut() {
                    if doc.path.as_deref().and_then(Path::parent) == Some(dir.as_path()) {
                        doc.git_branch = branch.clone();
                    }
                }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a failed run is said to have failed of is why, not all it said.
    #[test]
    fn a_failure_is_one_line() {
        assert_eq!(complaint("Counting\nfatal: no such remote\nPlease make sure\n"), "fatal: no such remote");
        assert_eq!(complaint("one\n  last word \n\n"), "last word");
        assert_eq!(complaint(""), "");
    }
}
