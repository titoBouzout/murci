//! What is seen, a scene at a time.

use super::*;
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

    fn folders(&mut self, root: &Path) {
        let everything = root.parent().unwrap().join("everything");
        for name in ["archive", "dotfiles", "harbor-site", "letters", "node_modules", "photos", "recipes", "weather"] {
            std::fs::create_dir_all(everything.join(name)).unwrap();
        }
        for package in ["acorn", "argparse", "async", "braces", "chalk", "commander", "debug"] {
            std::fs::create_dir_all(everything.join("node_modules").join(package)).unwrap();
        }
        let everything = crate::disk::real(&everything).unwrap();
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

    /// Take what it suggests.
    fn corrected(&mut self) {
        let under = Rect::from_min_max(pos2(0.0, self.stage.pointer.y + 4.0), self.stage.size.to_pos2());
        let answer = self.stage.button("There", under);
        self.go(answer.center(), 0.6);
        self.click();
        self.wait(1.2);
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
        let session = serde_json::to_string(&self.stage.state.session()).unwrap();
        let caption = self.stage.caption.clone();
        self.scene(&caption);
        self.stage.canvas.pixels.fill(egui::Color32::from_rgb(0x10, 0x11, 0x14));
        self.blank(0.9);
        self.stage.state.settings_mut().minimap = false;
        self.stage.state.restore_session(serde_json::from_str(&session).unwrap(), &self.stage.workers);
        self.stage.until("the session", |stage| stage.state.win().tabs.len() == 3 && stage.state.win().pending_order.is_empty());
        self.stage.coloured();
        self.wait(1.8);
    }
}

fn only(name: &str) -> bool {
    std::env::var("ONLY").map_or(true, |only| name.contains(&only))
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
    let scenes: [(&str, Scene); 11] = [
        ("Murci, a native code editor", Film::carets),
        ("Drag a tab to a side, and the page splits there", Film::splits),
        ("Hold a tab and go over others, and they move together", Film::several),
        ("One file is one buffer, wherever it is open", Film::one_buffer),
        ("Search results are the files themselves", Film::results),
        ("Popups are editors: point at a word in one, and on it goes", Film::popups),
        ("Add any folder: it is read when you open it, and no deeper", Film::folders),
        ("Grammar, not only spelling, checked on your computer", |film, root| {
            film.grammar(root);
            film.corrected();
        }),
        ("Every command is in the palette", Film::palette),
        ("Every setting has a row, and changes as you watch", Film::settings),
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
    let queue = std::sync::Mutex::new(scenes.into_iter().zip(&clips).filter(|((caption, _), _)| only(caption)));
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
