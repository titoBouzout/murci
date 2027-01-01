//! What is seen, a scene at a time.

use super::*;
use crate::state::filetree::SelectMode;
use crate::state::tab::EditOp;

/// The made-up project they are all about, in a folder of this run.
fn project() -> PathBuf {
    let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("tools/film/tides");
    let to = crate::testing::temp_path("film").join("tides");
    for name in ["Cargo.toml", "README.md", "notes.md", "src/main.rs", "src/harbor.rs", "src/forecast.rs", "web/chart.ts", "web/types.ts"] {
        let file = to.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::copy(from.join(name), file).unwrap();
    }
    crate::disk::real(&to).unwrap()
}

type Scene = fn(&mut Film, &Path);

impl Film {
    /// The project beside these files of it, the last in front.
    fn open(&mut self, root: &Path, names: &[&str]) {
        self.stage.apply(Action::AddTreeRoot(root.to_owned()));
        for name in names {
            let had = self.stage.state.win().tabs.len();
            self.stage.apply(Action::OpenPath(root.join(name)));
            self.stage.until(name, |stage| stage.state.win().tabs.len() > had);
        }
        self.stage.coloured();
    }

    /// Where the pages are: what the sidebar and the bars leave.
    fn page(&self) -> Rect {
        let metrics = self.stage.state.metrics();
        let sidebar = if self.stage.state.sidebar_visible() { self.stage.state.sidebar_width() } else { 0.0 };
        let (left, right) = match self.stage.state.settings().sidebar_side {
            super::action::Side::Left => (sidebar, 0.0),
            super::action::Side::Right => (0.0, sidebar),
        };
        Rect::from_min_max(pos2(left, metrics.tabbar_height), pos2(self.stage.size.x - right, self.stage.size.y - metrics.statusbar_height))
    }

    /// Only the code: no sidebar, and no diagram of the file.
    fn plain(&mut self) {
        self.stage.state.settings_mut().minimap = false;
        if self.stage.state.sidebar_visible() {
            self.stage.apply(Action::ToggleSidebar);
        }
    }

    /// No server either: one may make folders, which move the rows of the sidebar.
    fn alone(&mut self) {
        let lsp = crate::user::lsp::Lsp { chosen: ["rust", "typescript", "markdown"].map(|language| (language.to_string(), Vec::new())).into(), ..Default::default() };
        self.stage.state.set_lsp_settings(lsp, &self.stage.workers);
    }

    /// Two clicks where a word is, which select it.
    fn pick(&mut self, word: Pos2, seconds: f64) {
        self.go(word, seconds);
        self.wait(0.2);
        self.click();
        self.click();
    }

    fn everywhere(&self) -> Rect {
        Rect::from_min_size(Pos2::ZERO, self.stage.size)
    }

    fn tab_of(&self, name: &str) -> Pos2 {
        let bar = Rect::from_min_size(Pos2::ZERO, vec2(self.page().right(), self.stage.state.metrics().tabbar_height));
        self.stage.find(name, bar, 0).center()
    }

    /// Rest on a word until its server says what it is.
    fn ask(&mut self, word: Pos2, popups: usize) {
        self.go(word, 0.8);
        self.wait(0.6);
        self.stage.until("an answer", |stage| stage.state.win().popups.len() >= popups);
        self.stage.until("its size", |_| true);
        self.stage.until("its colours", |stage| stage.state.win().popups.iter().filter_map(|popup| stage.state.doc_of(popup.id)).all(|doc| !doc.highlights.inflight));
    }

    fn popup(&self, nth: usize) -> Rect {
        let id = self.stage.state.win().popups[nth].id;
        self.stage.ctx.memory(|memory| memory.area_rect(egui::Id::unique(("popup", id)))).expect("it is on screen")
    }

    fn carets(&mut self, root: &Path) {
        self.open(root, &["src/main.rs", "src/harbor.rs", "src/forecast.rs"]);
        let tab = self.stage.state.active_tab_id().unwrap();
        self.stage.apply(Action::ScrollTo { tab, y: 43.0, x: 0.0, follow: false });
        self.stage.coloured();
        self.wait(2.2);
        self.stage.caption = "Type once. Change it everywhere.".into();
        let word = self.stage.find("windows", self.page(), 1);
        self.pick(word.center(), 0.9);
        // Out of the way, before it is asked what the word is.
        self.go(self.page().center() + vec2(120.0, 90.0), 0.4);
        for _ in 0..3 {
            self.stage.command("select_next_occurrence");
            self.wait(0.3);
        }
        self.wait(0.3);
        self.write("departures");
        self.wait(1.5);
    }

    fn splits(&mut self, root: &Path) {
        self.plain();
        self.open(root, &["web/chart.ts", "src/harbor.rs", "src/forecast.rs", "src/main.rs"]);
        self.wait(0.7);
        let page = self.page();
        self.drag(self.tab_of("forecast.rs"), page.right_center() - vec2(90.0, 0.0), 1.1);
        self.stage.coloured();
        self.wait(0.5);
        let page = self.page();
        self.drag(self.tab_of("harbor.rs"), page.right_bottom() - vec2(page.width() * 0.25, 45.0), 1.1);
        self.stage.coloured();
        self.wait(1.3);
    }

    /// Several tabs chosen at once, and carried to the other column.
    fn several(&mut self, root: &Path) {
        self.plain();
        self.open(root, &["src/main.rs", "src/harbor.rs", "web/chart.ts", "web/types.ts", "src/forecast.rs"]);
        let win = self.stage.state.win();
        let (tabs, beside) = (vec![win.tabs[4].id], win.group());
        self.stage.apply(Action::SplitTabs { tabs, beside, edge: groups::Edge::Right });
        self.stage.coloured();
        self.wait(0.9);
        self.go(self.tab_of("harbor.rs"), 0.7);
        self.press(true);
        self.wait(0.8);
        self.go(self.tab_of("types.ts"), 0.9);
        self.wait(0.3);
        self.press(false);
        self.wait(1.2);
        assert!(self.stage.state.menu.is_some(), "the menu of them all");
        let chosen = self.stage.state.win().chosen.len();
        assert_eq!(chosen, 3, "harbor.rs, chart.ts and types.ts");
        // What is asked of them all is not asked this time.
        self.frame(vec![Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }]);
        self.wait(0.5);
        assert_eq!(self.stage.state.win().chosen.len(), chosen, "they stay chosen without their menu");
        let (_, right) = self.page().split_left_right_at_fraction(0.5);
        self.drag(self.tab_of("chart.ts"), right.center(), 1.2);
        self.stage.coloured();
        let there = self.stage.state.win().group();
        assert_eq!(self.stage.state.win().tabs_in(there).len(), chosen + 1, "all of them went");
        self.wait(1.5);
    }

    /// Typed in one view, it is in the other, and so is taking it back.
    fn one_buffer(&mut self, root: &Path) {
        self.plain();
        self.open(root, &["src/harbor.rs"]);
        self.stage.command("split_right");
        self.stage.coloured();
        self.wait(0.8);
        let page = self.page();
        let (left, right) = page.split_left_right_at_fraction(0.5);
        let line = self.stage.find("depth", left, 0);
        self.go(line.right_center() + vec2(120.0, 0.0), 0.8);
        self.click();
        self.wait(0.3);
        let tab = self.stage.state.active_tab_id().unwrap();
        self.stage.apply(Action::Edit { tab, op: EditOp::Insert("\n    ".into()) });
        self.wait(0.2);
        self.write("pub tide: f32,");
        self.wait(1.0);
        self.stage.caption = "One undo history, too".into();
        let line = self.stage.find("tide", right, 1);
        self.go(line.right_center() + vec2(120.0, 0.0), 0.9);
        self.click();
        self.wait(0.3);
        while self.stage.state.active_doc().is_some_and(|doc| doc.is_dirty()) {
            self.stage.command("undo");
            self.wait(0.35);
        }
        self.wait(1.0);
    }

    /// Press the arrow of the block that starts on the line saying this.
    fn fold(&mut self, text: &str) {
        let line = self.stage.find(text, self.page(), 0);
        // The arrows are there for a pointer that is among them.
        self.go(pos2(self.page().left() + 30.0, line.center().y), 0.6);
        let is_beside = |at: Pos2| line.y_range().contains(at.y) && at.x < line.left();
        let arrows = [crate::ui::icon::CHEVRON_DOWN, crate::ui::icon::CHEVRON_RIGHT];
        let mut places = self.stage.texts.iter().filter(|(galley, _, _)| arrows.contains(&galley.text())).map(|(galley, at, _)| galley.rect.translate(at.to_vec2()).center());
        let arrow = places.find(|at| is_beside(*at)).unwrap_or_else(|| panic!("no arrow beside {text:?}"));
        self.go(arrow, 0.2);
        self.wait(0.15);
        self.click();
        self.wait(0.5);
    }

    /// A block opened again has the blocks inside it as they were.
    fn folds(&mut self, root: &Path) {
        self.plain();
        self.open(root, &["src/forecast.rs"]);
        let tab = self.stage.state.active_tab_id().unwrap();
        self.stage.apply(Action::ScrollTo { tab, y: 31.0, x: 0.0, follow: false });
        self.stage.coloured();
        self.wait(0.8);
        for line in ["for_day", "tide_at", "minute", "windows"] {
            self.fold(line);
        }
        self.fold("impl");
        self.wait(0.5);
        self.stage.caption = "Open it again, and what was folded inside still is".into();
        self.fold("impl");
        self.wait(0.9);
        self.fold("windows");
        self.wait(1.6);
    }

    /// A file closed and opened from the sidebar, which comes back as it was left.
    fn reopened(&mut self, root: &Path) {
        self.alone();
        self.stage.state.format_settings = crate::user::format::Format { on_save: false, ..Default::default() }.into();
        self.stage.state.settings_mut().minimap = false;
        self.open(root, &["src/main.rs", "src/forecast.rs"]);
        let side = Rect::from_min_max(pos2(self.page().right(), 0.0), self.stage.size.to_pos2());
        let is_listed = |film: &Film| film.stage.texts.iter().any(|(galley, at, _)| galley.text() == "forecast.rs" && side.contains(*at));
        if !is_listed(self) {
            self.pick(self.stage.find("src", side, 0).center(), 0.6);
        }
        self.stage.until("the files", |stage| stage.texts.iter().any(|(galley, at, _)| galley.text() == "forecast.rs" && side.contains(*at)));
        let tab = self.stage.state.active_tab_id().unwrap();
        self.stage.apply(Action::ScrollTo { tab, y: 38.0, x: 0.0, follow: false });
        self.stage.coloured();
        self.wait(0.5);
        let line = self.stage.find("false", self.page(), 0);
        self.go(line.right_center() + vec2(60.0, 0.0), 0.7);
        self.click();
        self.write(" // no water yet");
        self.stage.command("save");
        self.stage.until("it to be saved", |stage| stage.state.active_doc().is_some_and(|doc| !doc.is_dirty()));
        self.stage.state.set_status("");
        self.wait(0.4);
        for line in ["tide_at", "match"] {
            self.fold(line);
        }
        self.pick(self.stage.find("windows", self.page(), 1).center(), 0.8);
        self.wait(0.3);
        self.stage.command("select_next_occurrence");
        self.wait(0.9);
        let left = self.kept();
        assert!(left.1.len() == 2 && left.2.len() == 2 && left.0 > 0.0, "{left:?}");

        self.stage.caption = "Close a file and open it again".into();
        let tab = self.tab_of("forecast.rs");
        self.go(tab, 0.8);
        let bar = Rect::from_min_max(pos2(tab.x, 0.0), pos2(self.page().right(), self.stage.state.metrics().tabbar_height));
        self.go(self.stage.button(crate::ui::icon::CLOSE, bar).center(), 0.3);
        self.click();
        self.wait(1.0);
        assert_eq!(self.stage.state.win().tabs.len(), 1, "it is closed");
        self.pick(self.stage.find("forecast.rs", side, 0).center(), 0.8);
        self.stage.until("it to be open again", |stage| stage.state.win().tabs.len() == 2);
        self.stage.coloured();
        self.stage.caption = "Its selections, its folds and where you were are kept".into();
        self.wait(2.2);
        assert_eq!(self.kept(), left, "it is as it was left");
        self.stage.caption = "And so is what you can undo".into();
        self.wait(0.7);
        while self.stage.state.active_doc().is_some_and(|doc| doc.text.to_string().contains("// no water")) {
            self.stage.command("undo");
            self.wait(0.5);
        }
        self.wait(1.4);
    }

    /// Where the view in front is, its selections and the folds in it.
    fn kept(&self) -> (f64, Vec<(usize, usize)>, Vec<usize>) {
        let view = self.stage.state.view(self.stage.state.active_tab_id().unwrap()).unwrap();
        (view.scroll_y, view.carets().iter().map(|caret| caret.range()).collect(), view.folds.heads())
    }

    /// The list behind the indicator, while there is something in it.
    fn tasks(&mut self, root: &Path) {
        self.stage.state.settings_mut().background_tasks = crate::user::settings::Background::Always;
        self.open(root, &["notes.md", "web/chart.ts", "src/harbor.rs", "src/main.rs"]);
        // Done at its own pace, and not at that of the frames, which would be in the times it shows.
        let quiet = std::cell::Cell::new(Instant::now());
        self.stage.until("the servers", |stage| {
            if stage.state.tasks().running(Instant::now(), crate::user::settings::Background::Always).next().is_some() {
                quiet.set(Instant::now());
            }
            quiet.get().elapsed() > Duration::from_secs(4)
        });
        self.stage.sharpen(2.0);
        self.wait(0.3);
        let line = Rect::from_min_max(pos2(0.0, self.page().bottom()), self.stage.size.to_pos2());
        let marks = [crate::ui::icon::PROGRESS, crate::ui::icon::PROGRESS_REST];
        // What is beside it on the line comes and goes, and moves it.
        for seconds in [0.8, 0.1] {
            let mark = self.stage.texts.iter().find(|(galley, at, _)| marks.contains(&galley.text()) && line.contains(*at));
            let mark = mark.map(|(galley, at, _)| galley.rect.translate(at.to_vec2()).center()).expect("the indicator");
            self.go(mark, seconds);
        }
        self.click();
        self.wait(1.6);
        for name in ["harbor.rs", "notes.md", "main.rs"] {
            self.go(self.tab_of(name), 0.7);
            self.click();
            self.wait(1.1);
        }
        self.stage.caption = "What ran, how often and how long it took".into();
        let last = self.stage.button("Open Log", self.everywhere());
        let rows = self.stage.texts.iter().filter(|(galley, _, _)| galley.text().starts_with("rust-analyzer: "));
        let list = rows.fold(last, |list, (galley, at, _)| list.union(galley.rect.translate(at.to_vec2())));
        let across = self.stage.state.metrics().progress_row_width;
        self.look(Rect::from_min_size(list.min, vec2(across, list.height())).expand(12.0), 0.9);
        self.wait(2.6);
    }

    fn results(&mut self, root: &Path) {
        self.plain();
        self.open(root, &["src/harbor.rs"]);
        let tab = self.stage.state.active_tab_id().unwrap();
        self.stage.apply(Action::ScrollTo { tab, y: 9.0, x: 0.0, follow: false });
        self.stage.apply(Action::StartSearch { scopes: vec![root.to_owned()] });
        self.stage.command("split_right");
        self.wait(0.8);
        self.write("SPARE");
        let view = self.stage.state.active_shelf().expect("a search");
        self.stage.apply(Action::RunShelf { view });
        self.stage.until("the results", |stage| !stage.state.shelves[&view].busy && stage.state.active_doc().is_some_and(|doc| doc.text.to_string().contains("SPARE")));
        self.stage.coloured();
        self.wait(1.0);
        self.stage.caption = "Edit them there, and the file changes".into();
        let (_, right) = self.page().split_left_right_at_fraction(0.5);
        let word = self.stage.find("SPARE", Rect::from_min_max(right.min + vec2(0.0, 110.0), right.max), 0);
        self.pick(word.center(), 0.9);
        self.wait(0.3);
        self.stage.command("select_next_occurrence");
        self.wait(0.4);
        self.write("MARGIN");
        self.wait(1.6);
    }

    fn popups(&mut self, root: &Path) {
        self.plain();
        self.open(root, &["src/harbor.rs", "src/forecast.rs", "src/main.rs"]);
        self.stage.until("rust-analyzer", |stage| {
            let view = stage.state.active_tab_id().unwrap();
            stage.state.has_server(view) && stage.state.able(view).is_some()
        });
        // It answers before it knows the project, and then knows little of it.
        let ready = Instant::now() + Duration::from_secs(12);
        self.stage.until("the project to be read", |_| Instant::now() > ready);
        let word = self.stage.find("windows", self.page(), 0);
        self.ask(word.center(), 1);
        self.wait(0.8);
        let word = self.stage.find("Window", self.popup(0), 0);
        self.ask(word.center(), 2);
        self.wait(0.8);
        let word = self.stage.find("Time", self.popup(1), 0);
        self.ask(word.center(), 3);
        self.wait(1.5);
    }

    /// Another folder of somebody's, with many in it.
    fn everything(root: &Path) -> PathBuf {
        let everything = root.parent().unwrap().join("everything");
        for name in ["archive", "dotfiles", "harbor-site", "letters", "node_modules", "photos", "recipes", "weather"] {
            std::fs::create_dir_all(everything.join(name)).unwrap();
        }
        for package in ["acorn", "argparse", "async", "braces", "chalk", "commander", "debug"] {
            std::fs::create_dir_all(everything.join("node_modules").join(package)).unwrap();
        }
        crate::disk::real(&everything).unwrap()
    }

    fn side(&self) -> Rect {
        let (page, metrics) = (self.page(), self.stage.state.metrics());
        let (left, right) = if page.left() > 0.0 { (0.0, page.left()) } else { (page.right(), self.stage.size.x) };
        Rect::from_min_max(pos2(left, metrics.tabbar_height), pos2(right, page.bottom()))
    }

    /// What the sidebar is left like, whatever happens beside it.
    fn sidebar(&mut self, root: &Path) {
        let everything = Self::everything(root);
        self.alone();
        self.open(root, &["src/main.rs"]);
        self.stage.state.settings_mut().minimap = false;
        self.wait(0.6);
        for (folder, inside) in [("web", "chart.ts"), ("src", "harbor.rs")] {
            let side = self.side();
            let is_open = |stage: &Stage| stage.texts.iter().any(|(galley, at, _)| galley.text() == inside && side.contains(*at));
            if !is_open(&self.stage) {
                self.pick(self.stage.find(folder, side, 0).center(), 0.6);
                self.stage.until(inside, is_open);
                self.wait(0.4);
            }
        }
        for (name, mode) in [("forecast.rs", SelectMode::Replace), ("harbor.rs", SelectMode::Toggle), ("chart.ts", SelectMode::Toggle)] {
            self.go(self.stage.find(name, self.side(), 0).center(), 0.5);
            let folder = if name == "chart.ts" { "web" } else { "src" };
            self.stage.apply(Action::SelectPath { root: Some(root.to_owned()), path: root.join(folder).join(name), mode });
            self.wait(0.3);
        }
        let picked = self.stage.state.tree().selection();
        assert_eq!(picked.len(), 3);
        self.wait(0.5);
        self.stage.caption = "Add a folder, and nothing in it is lost".into();
        self.wait(0.5);
        self.stage.apply(Action::AddTreeRoot(everything));
        self.stage.until("the folder", |stage| stage.state.tree().roots().len() == 2);
        self.stage.state.set_status("");
        self.wait(1.6);
        assert_eq!(self.stage.state.tree().selection(), picked, "adding a folder keeps what is picked");

        self.start_again("Nor when you close Murci and start it again");
        self.stage.until("the tree", |stage| ["harbor.rs", "chart.ts", "recipes"].iter().all(|name| stage.texts.iter().any(|(galley, _, _)| galley.text() == *name)));
        self.stage.coloured();
        self.wait(1.8);
        assert_eq!(self.stage.state.tree().selection(), picked, "starting again keeps what is picked");

        self.stage.caption = "On the side you like".into();
        self.wait(0.6);
        self.stage.apply(Action::SetSidebarSide(super::action::Side::Left));
        self.wait(2.0);
    }

    fn folders(&mut self, root: &Path) {
        self.alone();
        let everything = Self::everything(root);
        self.open(root, &["src/main.rs"]);
        self.wait(0.9);
        self.stage.apply(Action::AddTreeRoot(everything.clone()));
        self.stage.state.set_status("");
        self.stage.until("the folder", |stage| stage.state.tree().roots().len() == 2);
        self.stage.state.set_status("");
        self.wait(0.6);
        for name in ["src", "node_modules"] {
            let side = Rect::from_min_max(pos2(self.page().right(), 0.0), self.stage.size.to_pos2());
            if !self.stage.texts.iter().any(|(galley, at, _)| galley.text() == name && side.contains(*at)) {
                let row = self.stage.find("everything", side, 0);
                self.pick(row.center(), 0.7);
                self.wait(0.6);
            }
            let row = self.stage.find(name, side, 0);
            self.pick(row.center(), 0.7);
            self.wait(0.7);
        }
        self.wait(0.9);
    }

    fn grammar(&mut self, root: &Path) {
        self.plain();
        self.open(root, &["notes.md"]);
        self.stage.until("LanguageTool", |stage| stage.state.active_doc().and_then(|doc| doc.corrections.get()).is_some_and(|items| !items.is_empty()));
        self.stage.state.set_status("");
        self.wait(1.2);
        let word = self.stage.find("Their", self.page(), 0);
        self.go(word.center(), 0.9);
        self.click();
        self.stage.until("the report", |stage| stage.state.win().report.is_some());
        self.wait(1.3);
    }

    /// Read what is said of the word, and take what it suggests.
    fn corrected(&mut self) {
        let report = self.stage.state.win().report.as_ref().map(|report| egui::Id::unique(("report", report.view, report.at))).expect("a report");
        let report = self.stage.ctx.memory(|memory| memory.area_rect(report)).expect("it is on screen");
        self.stage.caption = "It says what is wrong and why, and what to put there".into();
        self.look(report.expand(24.0), 0.9);
        self.wait(2.6);
        let under = Rect::from_min_max(pos2(0.0, self.stage.pointer.y + 4.0), self.stage.size.to_pos2());
        let answer = self.stage.button("There", under);
        self.go(answer.center(), 0.6);
        self.wait(0.3);
        self.click();
        self.wait(0.4);
        self.look(self.everywhere(), 0.8);
        self.wait(1.0);
    }

    fn palette(&mut self, root: &Path) {
        self.open(root, &["web/chart.ts", "src/forecast.rs"]);
        self.stage.is_pointer_shown = false;
        self.wait(0.6);
        self.stage.command("command_palette");
        self.wait(0.9);
        self.write("color sch");
        self.wait(0.7);
        self.stage.apply(Action::AcceptPalette(None));
        self.stage.until("the schemes", |stage| stage.state.win().palette.as_ref().is_some_and(|palette| palette.kind == palette::Kind::ColorScheme && palette.rows().len() > 1));
        self.stage.caption = "Dozens of color schemes, each on your code as you go by".into();
        self.wait(0.8);
        for _ in 0..9 {
            self.stage.apply(Action::MovePaletteSelection { by: 1 });
            self.wait(0.5);
        }
        self.stage.apply(Action::AcceptPalette(None));
        self.wait(1.3);
    }

    fn settings(&mut self, root: &Path) {
        self.open(root, &["web/chart.ts", "src/forecast.rs"]);
        self.wait(0.7);
        let bar = Rect::from_min_size(Pos2::ZERO, vec2(self.stage.size.x, self.stage.state.metrics().tabbar_height));
        self.go(self.stage.button("\u{e8b8}", bar).center(), 0.8);
        self.click();
        self.wait(1.4);
        self.write("appearance");
        self.wait(0.8);
        let choice = self.stage.button("Follow the System", self.everywhere());
        self.go(choice.center(), 0.8);
        self.click();
        self.wait(0.7);
        self.go(self.stage.button("Light", self.everywhere()).center(), 0.5);
        self.click();
        self.wait(1.2);
        self.go(self.stage.button("Save", self.everywhere()).center(), 0.8);
        self.click();
        self.wait(1.5);
    }

    /// Another editor, with what this one leaves in its session.
    fn start_again(&mut self, caption: &str) {
        let tabs = self.stage.state.win().tabs.len();
        let session = serde_json::to_string(&self.stage.state.session()).unwrap();
        self.scene(caption);
        self.alone();
        self.blank(0.9);
        self.stage.state.settings_mut().minimap = false;
        self.stage.state.restore_session(serde_json::from_str(&session).unwrap(), &self.stage.workers);
        self.stage.until("the session", |stage| stage.state.win().tabs.len() == tabs && stage.state.win().pending_order.is_empty());
    }

    /// Closed with work that is not saved, and started again.
    fn restart(&mut self, root: &Path) {
        self.plain();
        self.open(root, &["web/chart.ts", "src/main.rs", "src/harbor.rs"]);
        self.stage.command("split_right");
        self.stage.coloured();
        let line = self.stage.find("/// What wants to leave.", self.page(), 0);
        self.go(line.right_center() + vec2(20.0, 0.0), 0.8);
        self.click();
        self.write(" Not saved yet.");
        self.wait(0.6);
        let caption = self.stage.caption.clone();
        self.start_again(&caption);
        self.stage.coloured();
        self.wait(1.8);
    }
}

/// The one that shows how long things take, which is made with nothing else going on.
const TIMED: &str = "Everything the editor is doing is in one list";

fn only(name: &str) -> bool {
    std::env::var("ONLY").map_or(true, |only| only.split('|').any(|part| name.contains(part)))
}

#[test]
#[ignore = "draws the pictures of the website: make film"]
fn film_the_pictures() {
    let mut film = Film { stage: Stage::new(vec2(1040.0, 640.0), 0.0), reel: Reel::Picture };
    let scenes: [(&str, Scene, bool); 4] = [("splits", Film::splits, false), ("popups", Film::popups, true), ("folders", Film::folders, false), ("grammar", Film::grammar, true)];
    for (name, scene, is_pointer_shown) in scenes {
        film.scene("");
        if !only(name) {
            continue;
        }
        scene(&mut film, &project());
        film.stage.is_pointer_shown = is_pointer_shown;
        film.picture(name);
    }
}

#[test]
#[ignore = "draws the film of the website: make film"]
fn film_the_film() {
    let scenes: [(&str, Scene); 15] = [
        ("Murci, a native code editor", Film::carets),
        ("Drag a tab to a side, and the page splits there", Film::splits),
        ("Hold a tab and go over others, and they move together", Film::several),
        ("One file is one buffer, wherever it is open", Film::one_buffer),
        ("Search results are the files themselves", Film::results),
        ("Fold a block, and the one around it", Film::folds),
        ("Popups are editors: point at a word in one, and on it goes", Film::popups),
        ("Add any folder: it is read when you open it, and no deeper", Film::folders),
        ("The sidebar stays as you leave it", Film::sidebar),
        ("Grammar, not only spelling, checked on your computer", |film, root| {
            film.stage.sharpen(2.0);
            film.grammar(root);
            film.corrected();
        }),
        ("Every command is in the palette", Film::palette),
        ("Every setting has a row, and changes as you watch", Film::settings),
        (TIMED, Film::tasks),
        ("Every file remembers how you left it", Film::reopened),
        ("Close it, and all of it is there next time", |film, root| {
            film.restart(root);
            film.stage.caption = "Free, for Linux, macOS and Windows: murci.quack.uy".into();
            film.stage.is_pointer_shown = false;
            film.wait(2.5);
        }),
    ];
    let folder = crate::testing::temp_path("clips");
    std::fs::create_dir_all(&folder).unwrap();
    let scenes_count = scenes.len();
    let clips: Vec<PathBuf> = (0..scenes.len()).map(|nth| folder.join(format!("{nth}.mkv"))).collect();
    // A few at a time: each is an editor with its servers and an encoder.
    let (timed, others): (Vec<_>, Vec<_>) = scenes.into_iter().zip(&clips).filter(|((caption, _), _)| only(caption)).partition(|((caption, _), _)| *caption == TIMED);
    for ((caption, scene), clip) in timed {
        Film::shoot(clip, caption, |film| scene(film, &project()));
    }
    let queue = std::sync::Mutex::new(others.into_iter());
    std::thread::scope(|scope| {
        for _ in 0..3 {
            scope.spawn(|| {
                loop {
                    let next = queue.lock().unwrap().next();
                    let Some(((caption, scene), clip)) = next else { return };
                    Film::shoot(clip, caption, |film| scene(film, &project()));
                }
            });
        }
    });
    let shot: Vec<PathBuf> = clips.into_iter().filter(|clip| clip.exists()).collect();
    // A part of it is to be looked at, and is not the website's.
    if shot.len() == scenes_count {
        Film::join(&shot, &site().join("murci.mp4"));
        Film::poster(&shot[1], &site().join("images/film.webp"));
    } else if !shot.is_empty() {
        Film::join(&shot, &Path::new(env!("CARGO_MANIFEST_DIR")).join("target/film.mp4"));
    }
}
