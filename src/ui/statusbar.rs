use crate::keymap::command::{Command, Target};
use crate::state::action::Action;
use crate::state::document::{Document, LineEnding, Severity};
use crate::state::AppState;
use crate::syntax::Language;
use crate::workers::lsp::LspStatus;

/// The status line: where the caret is on the left, what the file *is* on the
/// right.
///
/// The right end is read in one direction and belongs to one subject. The
/// syntax has the last word — it is the file's identity, the thing you glance
/// at to check why nothing is coloured — and everything the language server has
/// to say sits immediately to its left, because a server is chosen *by* the
/// language and the two are read together. What is left of the line, on the
/// left, is about the caret: where it is, how much is selected, how many of
/// them there are.
pub fn ui(state: &AppState, ui: &mut egui::Ui) -> Vec<Action> {
    let mut actions = Vec::new();
    let theme = &state.theme;
    let small = |text: String| egui::RichText::new(text).size(11.0).color(theme.text_dim);

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme.metrics.statusbar_gap;
        // The focused view, not the active tab: while a popup is up, that is
        // where the caret the user is moving actually is. Except when the
        // focus is a *composed* document — a hover reply, an install offer —
        // which has no file behind it: reporting "Markdown, no server" for one
        // of those is noise, so the tab underneath keeps the line.
        let focused = match (state.focused_doc(), state.focused_view()) {
            (Some(doc), Some(view)) if doc.path.is_some() => Some((doc, view)),
            _ => None,
        };
        let Some((doc, view)) = focused.or_else(|| state.active_doc().zip(state.active_view()))
        else {
            ui.label(small("no document".into()));
            return;
        };

        let pos = view.cursor().min(doc.len_chars());
        let line = doc.text.char_to_line(pos);
        let col = pos - doc.text.line_to_char(line);
        ui.label(small(format!("Ln {}, Col {}", line + 1, col + 1)));

        // With several carets the total is what matters — one caret's own
        // range says nothing about what Cut is about to take.
        let selected: usize = view
            .carets()
            .iter()
            .map(|c| {
                let (a, b) = c.range();
                b.min(doc.len_chars()) - a.min(doc.len_chars())
            })
            .sum();
        if selected > 0 {
            ui.label(small(format!("({selected} selected)")));
        }
        if view.carets().len() > 1 {
            ui.label(small(format!("{} carets", view.carets().len())));
        }

        ui.separator();
        ui.label(small(format!("{} lines", doc.len_lines())));

        // Whatever the editor last had to say, in the room the two ends leave
        // between them. It used to sit at the right, which is now where the
        // file's identity lives — and a message that comes and goes must not
        // push that around every time it does.
        if !state.win().status.is_empty() {
            ui.separator();
            ui.label(small(state.win().status.clone()));
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            actions.extend(syntax_button(state, ui, doc));
            ui.separator();
            actions.extend(line_ending_button(state, ui, doc));
            ui.separator();
            actions.extend(indent_button(state, ui, doc));
            ui.separator();
            actions.extend(lsp(state, ui, doc, small));
        });
    });

    actions
}

/// What this file ends its lines with, and the menu that changes it.
///
/// Beside the syntax because it belongs to the same subject: both are facts
/// about the file rather than about the caret, and both are things you glance
/// at when something looks wrong. Clicking resolves the same command the
/// palette offers, so it is bindable and there is one code path.
fn line_ending_button(state: &AppState, ui: &mut egui::Ui, doc: &Document) -> Vec<Action> {
    let mut actions = Vec::new();
    let current = doc.line_ending;
    let response = ui.selectable_label(
        false,
        egui::RichText::new(current.caption())
            .size(11.0)
            .color(state.theme.text_dim),
    );
    super::tooltip::on(state, &response, "how this file ends its lines");
    egui::Popup::menu(&response)
        .align(egui::RectAlign::TOP_END)
        .show(|ui| {
            super::menu::scrolled(state, ui, |ui| {
                for ending in LineEnding::ALL {
                    // One of a set: picking one puts the others out, so the mark
                    // is the radio button that means exactly that.
                    let mark = super::menu::Mark::Radio(ending == current);
                    if super::menu::item(state, ui, mark, &ending.caption()).clicked() {
                        ui.close();
                        actions.extend(
                            Command::SetLineEnding(ending).to_action_for(state, &Target::None),
                        );
                    }
                }
            });
        });
    actions
}

/// What this file indents with, and the menu that changes it.
///
/// Beside the line endings because it is the same kind of fact: a property of
/// the file rather than of the caret, glanced at when something looks wrong.
/// Every row resolves a command, so all of it is bindable and none of it is a
/// code path only this button can reach.
///
/// The two switches at the bottom are about indentation as well — whether the
/// whitespace it is made of is drawn, and whether the levels it comes to are
/// ruled — so they are here rather than in a menu of their own. They are
/// switches, not choices: each is independently on or off, which is why they
/// wear boxes where the rows above them wear radio buttons.
fn indent_button(state: &AppState, ui: &mut egui::Ui, doc: &Document) -> Vec<Action> {
    let mut actions = Vec::new();
    let tabs = doc.indent_tabs;
    let width = state.tab_width;
    let caption = if tabs {
        format!("Tab Width: {width}")
    } else {
        format!("Spaces: {width}")
    };
    let response = ui.selectable_label(
        false,
        egui::RichText::new(caption)
            .size(11.0)
            .color(state.theme.text_dim),
    );
    super::tooltip::on(state, &response, "what this file indents with");
    egui::Popup::menu(&response)
        .align(egui::RectAlign::TOP_END)
        .show(|ui| {
            super::menu::scrolled(state, ui, |ui| {
                let mut run = |ui: &mut egui::Ui,
                               mark: super::menu::Mark,
                               label: &str,
                               command: Command| {
                    if super::menu::item(state, ui, mark, label).clicked() {
                        ui.close();
                        actions.extend(command.to_action_for(state, &Target::None));
                    }
                };
                use super::menu::Mark;
                run(ui, Mark::Radio(tabs), "Indent Using Tabs", Command::SetIndent { tabs: true });
                run(ui, Mark::Radio(!tabs), "Indent Using Spaces", Command::SetIndent { tabs: false });
                ui.separator();
                for n in [2usize, 3, 4, 8] {
                    run(ui, Mark::Radio(n == width), &format!("Tab Width: {n}"), Command::SetTabWidth(n));
                }
                ui.separator();
                run(ui, Mark::None, "Convert Indentation to Tabs", Command::ConvertIndent { tabs: true });
                run(ui, Mark::None, "Convert Indentation to Spaces", Command::ConvertIndent { tabs: false });
                ui.separator();
                run(
                    ui,
                    Mark::Check(state.show_whitespace),
                    "Show Whitespace",
                    Command::ToggleWhitespace,
                );
                run(
                    ui,
                    Mark::Check(state.indent_guides),
                    "Show Indentation Guides",
                    Command::ToggleIndentGuides,
                );
            });
        });
    actions
}

/// What is colouring this file, and the menu that changes it.
///
/// The name is the syntax's, not the `Language` enum's: the set is ten times
/// wider than the menu ever was, so a Zig or a Nix file is coloured by a
/// definition the enum has no name for. Saying "Plain Text" over a screenful of
/// colour would be the line contradicting the window it is under.
fn syntax_button(state: &AppState, ui: &mut egui::Ui, doc: &Document) -> Vec<Action> {
    let mut actions = Vec::new();
    let named = match (doc.language, doc.syntax.as_deref()) {
        (Language::PlainText, Some(syntax)) if syntax != "Plain Text" => syntax.to_string(),
        (language, _) => language.name().to_string(),
    };
    let response = ui.selectable_label(
        false,
        egui::RichText::new(named)
            .size(11.0)
            .color(state.theme.text_dim),
    );
    super::tooltip::on(state, &response, "what is colouring this file");
    egui::Popup::menu(&response)
        .align(egui::RectAlign::TOP_END)
        .show(|ui| {
            actions.extend(syntax_menu(state, ui, doc));
        });
    actions
}

/// The menu behind that name: what to colour this one file with, and what to
/// colour every file like it with from now on.
///
/// Two questions with the same list of answers, so the same list is offered
/// twice — the pin first, in a submenu of its own, because it is the answer
/// that outlives this tab and the one you want when you notice that *every*
/// `.json` is being read wrong rather than just this one.
///
/// The list is the definitions the highlight worker actually loaded, the user's
/// own included, which is why it comes from state rather than from the
/// `Language` enum: the enum knows twenty names and the set knows two hundred.
fn syntax_menu(state: &AppState, ui: &mut egui::Ui, doc: &Document) -> Vec<Action> {
    let mut actions = Vec::new();
    let mut run = |ui: &mut egui::Ui, mark: super::menu::Mark, caption: &str, command: Command| {
        if super::menu::item(state, ui, mark, caption).clicked() {
            ui.close();
            actions.extend(command.to_action_for(state, &Target::None));
        }
    };

    let key = crate::state::pin_key(doc.path.as_deref());
    super::menu::scrolled(state, ui, |ui| {
        if let Some(key) = &key {
            let pinned = state.syntax_by_extension.get(key).map(String::as_str);
            super::menu::submenu(state, ui, &format!("Open every {key} as…"), |ui| {
                let caption = match pinned {
                    Some(name) => format!("Automatic (now {name})"),
                    None => "Automatic".to_string(),
                };
                list(state, ui, pinned, &caption, Command::PinSyntax, &mut run);
            });
            ui.separator();
        }
        // This file only. `Automatic` is the way back: without it a file told
        // once what it is could never be told to work it out again.
        list(
            state,
            ui,
            doc.syntax_choice.as_deref(),
            "Automatic",
            Command::SetSyntax,
            &mut run,
        );
    });
    actions
}

/// The same list of syntaxes, offered for whichever of the two questions.
///
/// Drawn a row at a time out of a virtualised scroll area: two hundred
/// definitions is a bounded list, but it is by some way the longest one in the
/// program, and laying out two hundred buttons to show fifteen of them is
/// exactly the shape of work this editor does not do. `show_rows` asks for the
/// rows the pointer can see and nothing else.
fn list(
    state: &AppState,
    ui: &mut egui::Ui,
    current: Option<&str>,
    automatic: &str,
    command: impl Fn(Option<String>) -> Command,
    run: &mut impl FnMut(&mut egui::Ui, super::menu::Mark, &str, Command),
) {
    use super::menu::Mark;
    if state.syntax_names.is_empty() {
        super::menu::note(state, ui, "still reading the definitions…");
        return;
    }
    // "Automatic" is one of the answers, so it wears the same radio button the
    // named ones do, and is the one in force when nothing was chosen by hand.
    run(ui, Mark::Radio(current.is_none()), automatic, command(None));
    ui.separator();
    // This list builds its own scroll area rather than going through
    // `menu::scrolled`, because it is the one menu long enough to need its rows
    // virtualised — so the width rule it would have inherited is set here.
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
    let row = ui.spacing().interact_size.y + ui.spacing().item_spacing.y;
    let room = super::menu::room(state, ui);
    egui::ScrollArea::vertical().max_height(room).show_rows(
        ui,
        row,
        state.syntax_names.len(),
        |ui, rows| {
            for name in &state.syntax_names[rows] {
                run(
                    ui,
                    Mark::Radio(current == Some(&**name)),
                    name,
                    command(Some(name.to_string())),
                );
            }
        },
    );
}

/// Everything the language server has to say, in one run to the left of the
/// syntax: what the server is doing, and what it has complained about.
fn lsp(
    state: &AppState,
    ui: &mut egui::Ui,
    doc: &Document,
    small: impl Fn(String) -> egui::RichText,
) -> Vec<Action> {
    let mut actions = Vec::new();
    let theme = &state.theme;

    // Right to left, so these are written in the order they are read: the
    // diagnostics are furthest from the syntax, the server's state nearest it.
    // Honest signal first: colours on screen predate the newest keystroke.
    if doc.highlights.is_stale(doc.version) {
        ui.label(small("syntax…".into()));
        ui.separator();
    }

    if let Some(items) = doc.diagnostics.get() {
        let errors = items
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .count();
        let warnings = items
            .iter()
            .filter(|d| d.severity == Severity::Warning)
            .count();
        if errors + warnings > 0 {
            ui.label(
                egui::RichText::new(format!("{} {warnings}", super::icon::WARNING))
                    .size(11.0)
                    .color(theme.warning),
            );
            ui.label(
                egui::RichText::new(format!("{} {errors}", super::icon::ERROR))
                    .size(11.0)
                    .color(theme.error),
            );
            ui.separator();
        }
    }

    let status = state.lsp_status(doc.language);
    let label = small(format!("LSP: {}", status.label()));
    // A missing server is the one status you can do something about, so it is
    // a button: it resolves the same command the Code menu does, and shows
    // what would run before running anything.
    match status {
        LspStatus::NotInstalled(_) => {
            let response = ui.selectable_label(false, label);
            super::tooltip::on(state, &response, "no server: click to install one");
            if response.clicked() {
                if let Some(view) = state.focus() {
                    actions.push(Action::OfferInstall { view });
                }
            }
        }
        _ => {
            ui.label(label);
        }
    }
    actions
}
