//! The frame loop, and the only place the three phases meet.
//!
//! 1. drain worker replies
//! 2. render — a pure function of state, returning intents
//! 3. apply the intents
//!
//! Nothing else in the program mutates `AppState`, and the UI thread never
//! takes a lock or touches the filesystem.

use crossbeam_channel::Receiver;

use crate::state::action::{Action, ClipOp};
use crate::state::{AppState, ClipboardJob};
use crate::ui;
use crate::user::session::Session;
use crate::workers::Workers;

pub struct App {
    state: AppState,
    workers: Workers,
    inbox: Receiver<Action>,
    /// Last zoom pushed into egui, so we only push it when it changes.
    applied_zoom: f32,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let (workers, inbox) = Workers::new();
        let state = AppState::default();
        state.theme.apply(&cc.egui_ctx);

        let mut app = App {
            state,
            workers,
            inbox,
            applied_zoom: 1.0,
        };

        // The user's maps, layered over the built-in ones.
        app.state.apply(Action::ReloadSettings, &app.workers);

        let args: Vec<std::path::PathBuf> = std::env::args()
            .skip(1)
            .map(std::path::PathBuf::from)
            .filter(|p| p.exists())
            .collect();
        let files: Vec<_> = args.iter().filter(|p| p.is_file()).cloned().collect();
        let explicit_root = args.iter().find(|p| p.is_dir()).cloned();

        // Arguments beat the session: asking for something specific should not
        // also drag along whatever happened to be open last time.
        let session = if explicit_root.is_none() && files.is_empty() {
            Session::load()
        } else {
            None
        };

        if let Some(session) = session {
            let empty = session.files.is_empty();
            app.state
                .apply(Action::RestoreSession(Box::new(session)), &app.workers);
            if empty {
                app.state.open_welcome();
            }
            return app;
        }

        // A workspace root first: the file tree and every language server need
        // one, and a bare file argument should still land inside a project.
        let root = explicit_root.or_else(|| std::env::current_dir().ok());
        if let Some(root) = root {
            app.state.apply(Action::SetWorkspace(root), &app.workers);
        }

        if files.is_empty() {
            app.state.open_welcome();
        } else {
            for path in files {
                app.state.apply(Action::OpenPath(path), &app.workers);
            }
        }

        app
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let App {
            state,
            workers,
            inbox,
            applied_zoom,
        } = self;

        // 1. Worker replies. Bounded per frame so a flood of diagnostics can
        //    never stretch a frame; the rest waits one more frame.
        let mut drained = 0;
        while let Ok(action) = inbox.try_recv() {
            state.apply(action, workers);
            drained += 1;
            if drained >= 256 {
                ctx.request_repaint();
                break;
            }
        }

        // 2. Render. `state` is borrowed immutably for the whole pass, which is
        //    what makes it impossible for a widget to mutate mid-frame.
        let actions = ui::render(state, ui);

        // 3. Apply.
        let dirty = !actions.is_empty();
        for action in actions {
            state.apply(action, workers);
        }
        if dirty {
            ctx.request_repaint();
        }

        // The clipboard belongs to egui, so `apply` can only queue the work.
        // Cut/copy/paste requests come back as events the editor already
        // handles, which is why a menu entry needs no second code path.
        for job in state.clipboard.drain(..) {
            match job {
                ClipboardJob::Text(text) => ctx.copy_text(text),
                ClipboardJob::Request(op) => ctx.send_viewport_cmd(match op {
                    ClipOp::Cut => egui::ViewportCommand::RequestCut,
                    ClipOp::Copy => egui::ViewportCommand::RequestCopy,
                    ClipOp::Paste => egui::ViewportCommand::RequestPaste,
                }),
            }
            ctx.request_repaint();
        }

        // Zoom is the one piece of state egui owns rather than us; push it
        // across only when it actually moved (it rebuilds the font atlas).
        if state.zoom != *applied_zoom {
            *applied_zoom = state.zoom;
            ctx.set_zoom_factor(state.zoom);
        }

        // Another window sent us a file it would otherwise have duplicated.
        // Showing it is not enough if the user is looking somewhere else.
        if state.should_raise {
            state.should_raise = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }

        if state.should_quit {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn on_exit(&mut self) {
        // Written here, synchronously, rather than handed to the fs worker:
        // there is no frame left to miss, and a worker racing process exit
        // would lose the file it was asked to write.
        if let Err(err) = self.state.session().save() {
            eprintln!("session: {err}");
        }
        // Preferences changed with a chord (zoom, font size, word wrap) are
        // still preferences, so they go back to the file they came from.
        if let Err(err) = self.state.settings().save() {
            eprintln!("settings: {err}");
        }
        self.workers.lsp.shutdown();
        // Same reason: the files this window held are nobody's now, and a
        // claim left behind costs the next window a failed connect to clear.
        self.workers.ipc.shutdown();
    }
}
