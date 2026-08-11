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
///
/// One rhythm holds across all of it: every item — a fact, a button, a count —
/// is drawn through `fact` or wears the same padding it does, one
/// `statusbar_gap` of air stands between any two of them, and a divider stands
/// only where one *group* of items ends and the next begins. Groups, not
/// items: the caret's three numbers read as one thing, so do the file's, and so
/// does everything the language server has to say.
pub fn ui(state: &AppState, ui: &mut egui::Ui) -> Vec<Action> {
    let mut actions = Vec::new();
    let theme = state.theme();
    let small = |text: String| egui::RichText::new(text).size(state.ui_font_size()).color(theme.text_dim);
    let pad = theme.metrics.statusbar_item_padding;

    ui.horizontal(|ui| {
        // The gap is between the *texts*, and a clickable item carries padding
        // between its edge and its caption. So the padding is set here — every
        // button on the line gets exactly the one `fact` wears — and the
        // spacing is what remains of the gap once both neighbours' padding has
        // been counted. Spacing alone would put a button a padding further from
        // its neighbour than two plain facts are from each other, twice that
        // between two buttons: the unevenness you see before you can name it.
        ui.spacing_mut().button_padding.x = pad;
        ui.spacing_mut().item_spacing.x = (theme.metrics.statusbar_gap - pad * 2.0).max(0.0);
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
            fact(ui, pad, small("no document".into()));
            return;
        };

        let pos = view.cursor().min(doc.len_chars());
        let line = doc.text.char_to_line(pos);
        let col = pos - doc.text.line_to_char(line);
        fact(ui, pad, small(format!("Ln {}, Col {}", line + 1, col + 1)));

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
            fact(ui, pad, small(format!("({selected} selected)")));
        }
        if view.carets().len() > 1 {
            fact(ui, pad, small(format!("{} carets", view.carets().len())));
        }

        divider(ui, pad);
        fact(ui, pad, small(format!("{} lines", doc.len_lines())));
        // What the file is: how big, and what branch it is on. Both are about
        // the file rather than the caret, and both sit beside the line count
        // for that reason.
        //
        // The size is the buffer's, not the disk's: the rope is what a save
        // writes, so this is the size the file has — and it says so while you
        // are typing rather than a save later. It is a byte count `ropey`
        // already keeps, so nothing is scanned to produce it. (A CRLF file
        // reads a byte per line short of what lands on disk, since the rope
        // holds the terminators it was read with.)
        fact(ui, pad, small(size(doc.text.len_bytes())));
        // The branch, and the way off it. A button rather than a fact: the
        // thing you want when you are looking at which branch you are on is
        // usually to be on another one, and the list of them is a question the
        // palette already knows how to ask.
        //
        // It resolves the command rather than reaching for the action, so the
        // click, the chord and the menu entry are one path — and the command
        // acts on whatever is focused, which is the file this line is about.
        if let Some(branch) = &doc.git_branch {
            // A `selectable_label`, like the syntax at the other end: it reads
            // as the fact it was and takes a click, rather than growing a
            // filled button into a line of plain words. The padding is the one
            // `fact` wears, so nothing on the line moves.
            let response = ui
                .scope_builder(egui::UiBuilder::new(), |ui| {
                    ui.style_mut().spacing.button_padding.x = pad;
                    ui.selectable_label(
                        false,
                        egui::RichText::new(format!("{} {branch}", super::icon::BRANCH))
                            .size(state.ui_font_size())
                            .color(theme.text_dim),
                    )
                })
                .inner;
            super::tooltip::on(
                state,
                &response,
                "the branch this file's repository is on: click to switch",
            );
            if response.clicked() {
                actions.push(Action::RunCommand(crate::keymap::Command::Git(
                    crate::git::Op::BranchSwitch(String::new()),
                )));
            }
        }

        // What git is doing, and the way to stop it.
        //
        // A subprocess is the one thing the editor does that can take minutes
        // and cannot be undone by waiting: a `pull` against a host that is not
        // answering, a `clone` of something enormous. So while one is running
        // the line says which, and offers the button — not a dim fact you may
        // click, but a word saying what pressing it does, in the colour the
        // rest of the line uses for "there is something here". It is gone the
        // moment nothing is running, which is nearly always.
        if let Some((what, count)) = state.git_running() {
            divider(ui, pad);
            let what = match count {
                1 => what,
                n => format!("{what}, and {} more", n - 1),
            };
            fact(ui, pad, small(format!("{what}…")));
            let response = ui.button(
                egui::RichText::new("cancel")
                    .size(state.ui_font_size())
                    .color(theme.accent),
            );
            super::tooltip::on(state, &response, "stop what git is doing in this window");
            if response.clicked() {
                actions.push(Action::CancelGit);
            }
        }

        // The right end, and then whatever the editor last had to say in the
        // room the two ends leave between them.
        //
        // In that order, though it is drawn the other way round from how it is
        // read, because only one of the two can be measured before the other.
        // `Label::truncate` crops to the width the `Ui` it is in has, and in a
        // plain row that width runs to the far edge of the bar — every pixel
        // the syntax and the diagnostics have not been drawn on *yet*. So a
        // long message cropped to "the room there is" was cropped to the whole
        // bar and painted straight over them. The right end goes down first,
        // into the room the left end left; the message gets what survives that,
        // as an explicit rectangle, and crops to a width that is now a fact.
        let room = ui.available_rect_before_wrap();
        let right = ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(room)
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
            |ui| {
                let mut actions = Vec::new();
                actions.extend(syntax_button(state, ui, doc));
                divider(ui, pad);
                actions.extend(indent_button(state, ui, doc));
                divider(ui, pad);
                actions.extend(lsp(state, ui, doc, pad, small));
                actions
            },
        );
        actions.extend(right.inner);

        // One line, cropped, with the whole of it in a tooltip: a compiler's
        // complaint is a paragraph, and a paragraph laid out here is a status
        // line three rows tall that shoves the editor up the window every time
        // something is said. So the message never decides how tall the bar
        // is — nor how wide: when the two ends have already met there is no
        // room for it at all, and it is left out rather than drawn on top of
        // the file's identity.
        if !state.win().status.is_empty() {
            let left = egui::Rect::from_min_max(
                room.min,
                egui::pos2(
                    right.response.rect.left() - theme.metrics.statusbar_gap,
                    room.max.y,
                ),
            );
            if left.width() > 0.0 {
                let full = state.win().status.clone();
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(left)
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                    |ui| {
                        divider(ui, pad);
                        egui::Frame::new()
                            .inner_margin(egui::Margin {
                                left: pad as i8,
                                right: pad as i8,
                                top: 0,
                                bottom: 0,
                            })
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(one_line(&full))
                                            .size(state.ui_font_size())
                                            .color(theme.text_dim),
                                    )
                                    // And nothing else: a truncated `Label`
                                    // puts the full text on hover itself, and
                                    // only when it was actually cropped. A
                                    // tooltip of ours on top of that is the
                                    // same words twice — and would appear over
                                    // a message that fits, saying nothing the
                                    // user cannot already read.
                                    .truncate(),
                                );
                            });
                    },
                );
            }
        }
    });

    actions
}

/// One plain fact on the line, wearing the padding a clickable item wears.
///
/// Nothing here is drawn with a bare `ui.label`: a label's box is its text, a
/// button's box is its text plus `button_padding`, and mixing the two under one
/// `item_spacing` is exactly how a line ends up with three different gaps in it.
/// The padding goes on both kinds, so the spacing between any two of them
/// measures the same distance between what is actually read.
fn fact(ui: &mut egui::Ui, pad: f32, text: egui::RichText) -> egui::Response {
    egui::Frame::new()
        .inner_margin(egui::Margin {
            left: pad as i8,
            right: pad as i8,
            top: 0,
            bottom: 0,
        })
        .show(ui, |ui| ui.label(text))
        .inner
}

/// The same words on one line: every run of whitespace with a break in it
/// becomes one space.
///
/// A status line is one line, and what is put on it comes from places that had
/// no say in that — a language server's complaint, a git error, a message read
/// off a file. Cropping alone would not do it: the first line of a paragraph
/// tells you nothing about the second, and the second is what a wrapped
/// message would have grown the bar to show.
fn one_line(text: &str) -> String {
    if !text.contains(['\n', '\r']) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    for (index, part) in text.split_whitespace().enumerate() {
        if index > 0 {
            out.push(' ');
        }
        out.push_str(part);
    }
    out
}

/// Where one group of items ends and the next begins.
///
/// The line is painted in the middle of the width the separator is given, so
/// two paddings' worth of it puts the line one `statusbar_gap` from the text on
/// either side — the same distance two items keep from each other, rather than
/// egui's default six points on top of whatever the spacing happens to be.
fn divider(ui: &mut egui::Ui, pad: f32) {
    ui.add(egui::Separator::default().spacing(pad * 2.0));
}

/// A byte count as a person reads it. Three significant figures at most: the
/// status line is glanced at, and "4.3 KB" answers what it is asked while
/// "4,382 bytes" has to be counted. Bytes stay bytes — under a kilobyte the
/// exact number is as short as any rounding of it, and it is the one range
/// where the exact number is interesting.
fn size(bytes: usize) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    match value < 10.0 {
        true => format!("{value:.1} {}", UNITS[unit]),
        false => format!("{value:.0} {}", UNITS[unit]),
    }
}

/// What this file's whitespace is made of, and the menu that changes it: what
/// it indents with, and what it ends its lines with.
///
/// One button rather than two. Both are the same kind of fact — a property of
/// the file rather than of the caret, glanced at when something looks wrong —
/// and both are the invisible characters this file is written with, so a menu
/// that offers tabs or spaces and not LF or CRLF is half an answer to one
/// question. The caption carries both, the ending in its short form, since the
/// row it sits on is a line and not a page.
///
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
    let width = state.settings().tab_width;
    let ending = doc.line_ending;
    let caption = match tabs {
        true => format!("Tab Width: {width} · {}", ending.label()),
        false => format!("Spaces: {width} · {}", ending.label()),
    };
    let response = ui.selectable_label(
        false,
        egui::RichText::new(caption)
            .size(state.ui_font_size())
            .color(state.theme().text_dim),
    );
    super::tooltip::on(
        state,
        &response,
        "what this file indents with, and how it ends its lines",
    );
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
                    Mark::Check(state.settings().show_whitespace),
                    "Show Whitespace",
                    Command::ToggleWhitespace,
                );
                run(
                    ui,
                    Mark::Check(state.settings().indent_guides),
                    "Show Indentation Guides",
                    Command::ToggleIndentGuides,
                );
                ui.separator();
                // The other invisible characters this file is made of. One of
                // a set, like the widths above: picking one puts the others
                // out, so they wear radio buttons.
                for choice in LineEnding::ALL {
                    run(
                        ui,
                        Mark::Radio(choice == ending),
                        &choice.caption(),
                        Command::SetLineEnding(choice),
                    );
                }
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
            .size(state.ui_font_size())
            .color(state.theme().text_dim),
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
    // `prefix` is drawn in front of the caption, in the dim, and is only ever
    // where a definition came from — see [`list`].
    let mut run = |ui: &mut egui::Ui,
                   mark: super::menu::Mark,
                   prefix: Option<&str>,
                   caption: &str,
                   command: Command| {
        let row = match prefix {
            Some(prefix) => super::menu::item_prefixed(state, ui, mark, prefix, caption),
            None => super::menu::item(state, ui, mark, caption),
        };
        if row.clicked() {
            ui.close();
            actions.extend(command.to_action_for(state, &Target::None));
        }
    };

    let key = crate::state::pin_key(doc.path.as_deref());
    // Not `menu::scrolled`: this menu *is* the long list, and `list` builds the
    // scroll area itself so it can virtualise its rows. Wrapping it in a second
    // one nests two scrollers, and the outer one — whose content is the inner
    // one, already as tall as the room there is, plus the rows above it — scrolls
    // by exactly the height of those rows onto nothing. That was the blank space
    // under the list. So the room is given here and the only scroller is the
    // list's, sized to whatever is left after the rows drawn above it.
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
    ui.set_max_height(super::menu::room(state, ui));
    if let Some(key) = &key {
        let pinned = state.settings().syntax_by_extension.get(key).map(String::as_str);
        super::menu::submenu_scrolling(state, ui, &format!("Open every {key} as…"), |ui| {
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
    actions
}

/// The same list of syntaxes, offered for whichever of the two questions.
///
/// Drawn a row at a time out of a virtualised scroll area: two hundred
/// definitions is a bounded list, but it is by some way the longest one in the
/// program, and laying out two hundred buttons to show fifteen of them is
/// exactly the shape of work this editor does not do. `show_rows` asks for the
/// rows the pointer can see and nothing else.
///
/// Every row says where its definition came from — `ST: JavaScript`,
/// `two-face: Zig`, `user: Foo` — because the name alone does not, and which
/// project's idea of a language is colouring a file is the question this menu
/// exists to answer. The filter above matches against that whole caption, so
/// `two-face` is a query like any other.
fn list(
    state: &AppState,
    ui: &mut egui::Ui,
    current: Option<&str>,
    automatic: &str,
    command: impl Fn(Option<String>) -> Command,
    run: &mut impl FnMut(&mut egui::Ui, super::menu::Mark, Option<&str>, &str, Command),
) {
    use super::menu::Mark;
    if state.syntax_names.is_empty() {
        super::menu::note(state, ui, "still reading the definitions…");
        return;
    }
    // Above `Automatic`, because it is about the list and `Automatic` is one of
    // the answers in it.
    let query = filter(ui);
    // "Automatic" is one of the answers, so it wears the same radio button the
    // named ones do, and is the one in force when nothing was chosen by hand.
    // It is never filtered out: it is the way back, and a query that hid it
    // would be a query you could not undo.
    run(ui, Mark::Radio(current.is_none()), None, automatic, command(None));
    ui.separator();
    // This list builds its own scroll area rather than going through
    // `menu::scrolled`, because it is the one menu long enough to need its rows
    // virtualised — so the width rule it would have inherited is set here.
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
    // Which rows the query leaves, best match first. `None` while there is no
    // query, which is the ordinary case: the whole list, in the order the
    // worker sorted it, with nothing allocated to say so.
    //
    // Scoring is the one thing here proportional to the *set* rather than to
    // the window, and it is three hundred short captions — a fixed bound that
    // does not grow with the user's project, the document or anything else,
    // and only while somebody is typing into the field.
    let shown: Option<Vec<usize>> = (!query.trim().is_empty()).then(|| {
        let mut hits: Vec<(i32, usize)> = state
            .syntax_names
            .iter()
            .enumerate()
            .filter_map(|(at, syntax)| {
                super::palette::score(&query, &syntax.caption).map(|score| (score, at))
            })
            .collect();
        // Best first, and ties in the order they already were — which is
        // alphabetical, so a query that cannot choose does not shuffle.
        hits.sort_by(|a, b| b.0.cmp(&a.0));
        hits.into_iter().map(|(_, at)| at).collect()
    });
    let total = shown.as_ref().map_or(state.syntax_names.len(), Vec::len);
    if total == 0 {
        super::menu::note(state, ui, "nothing by that name");
        return;
    }
    // One row, *without* the gap under it: `show_rows` reserves
    // `rows × (row + item_spacing.y)` and adds that gap itself, so counting it
    // here counts it twice and reserves a spacing's worth of nothing per
    // row — two hundred of them, all of it under the last entry. And the row
    // is measured the way a `Button` measures itself, caption plus the padding
    // around it and never less than the height a click is given, because the
    // rows are drawn at their real size inside the height reserved for them:
    // too big leaves a gap, too small hides the last of them.
    let row = (ui.text_style_height(&egui::TextStyle::Button)
        + ui.spacing().button_padding.y * 2.0)
        .max(ui.spacing().interact_size.y);
    // Whatever room is left where this list sits: the caller has already capped
    // the menu at the window, and the rows above this one have had their share.
    let room = ui.available_height();
    egui::ScrollArea::vertical()
        .max_height(room)
        .show_rows(ui, row, total, |ui, rows| {
            for at in rows {
                // The row the scroll area asked for is a position in what is
                // *shown*; the query decides what that is a position in.
                let at = shown.as_ref().map_or(at, |kept| kept[at]);
                let syntax = &state.syntax_names[at];
                run(
                    ui,
                    Mark::Radio(current == Some(&*syntax.name)),
                    Some(syntax.source.prefix()),
                    &syntax.name,
                    // The caption is what is read; the *name* is what is
                    // chosen. A pin carrying "ST: JavaScript" would answer to
                    // nothing in the set.
                    command(Some(syntax.name.to_string())),
                );
            }
        });
}

/// The field above the list, and what is in it.
///
/// It lives in egui's own per-widget memory rather than in `AppState`: it is
/// not a fact about the document, the window or the program — it is what
/// somebody is halfway through typing into a menu that is on screen right now,
/// and it stops existing when the menu does.
///
/// Which is the reason for the pass number. `insert_temp` outlives the popup,
/// so a query left behind would still be filtering the list the next time the
/// menu is opened, with nothing on screen saying why most of the definitions
/// are missing. A list that was not drawn on the pass before this one is a menu
/// that was closed and opened again, and it starts empty — with the keyboard,
/// because a filter you have to click before you can type into is a filter that
/// wasted the click that opened the menu.
fn filter(ui: &mut egui::Ui) -> String {
    let id = ui.id().with("syntax-filter");
    let now = ui.ctx().cumulative_pass_nr();
    // egui may run more than one pass for a frame, so "the pass before this
    // one" is a small gap rather than exactly one.
    let (mut query, open) = ui
        .data(|d| d.get_temp::<(String, u64)>(id))
        .filter(|(_, last)| now.saturating_sub(*last) <= 2)
        .map_or((String::new(), false), |(query, _)| (query, true));
    let edit = ui.add(
        egui::TextEdit::singleline(&mut query)
            .desired_width(f32::INFINITY)
            .hint_text("filter…"),
    );
    if !open {
        edit.request_focus();
    }
    ui.data_mut(|d| d.insert_temp(id, (query.clone(), now)));
    query
}

/// Everything the language server has to say, in one run to the left of the
/// syntax: what the server is doing, and what it has complained about.
fn lsp(
    state: &AppState,
    ui: &mut egui::Ui,
    doc: &Document,
    pad: f32,
    small: impl Fn(String) -> egui::RichText,
) -> Vec<Action> {
    let mut actions = Vec::new();
    let theme = state.theme();

    // Right to left, so these are written in the order they are read: the
    // diagnostics are furthest from the syntax, the server's state nearest it.
    // Honest signal first: colours on screen predate the newest keystroke.
    //
    // A divider under it and not between the ones below: what the highlighter
    // is doing is not the server's business, while the server's state and what
    // it has complained about are one thing said in two parts.
    if doc.highlights.is_stale(doc.version) {
        fact(ui, pad, small("syntax…".into()));
        divider(ui, pad);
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
            // Each count is the way to the thing it counts: a click puts the
            // caret on the next one of that severity and wraps at the end of
            // the file, so pressing it repeatedly walks the file's errors —
            // or its warnings — round and round.
            //
            // A `selectable_label` in the severity's own colour, like the
            // branch at the other end: it reads as the fact it was, and the
            // count is what says how far there is to walk. It resolves the
            // command rather than the action, so the chord, the palette and
            // this are one path.
            let mut count = |ui: &mut egui::Ui, icon: &str, n: usize, color, severity, hint| {
                let response = ui
                    .scope_builder(egui::UiBuilder::new(), |ui| {
                        ui.style_mut().spacing.button_padding.x = pad;
                        ui.selectable_label(
                            false,
                            egui::RichText::new(format!("{icon} {n}"))
                                .size(state.ui_font_size())
                                .color(color),
                        )
                    })
                    .inner;
                super::tooltip::on(state, &response, hint);
                if response.clicked() {
                    actions.push(Action::RunCommand(Command::NextDiagnostic {
                        severity: Some(severity),
                        back: false,
                    }));
                }
            };
            count(
                ui,
                super::icon::WARNING,
                warnings,
                theme.warning,
                Severity::Warning,
                "warnings in this file: click to go to the next one",
            );
            count(
                ui,
                super::icon::ERROR,
                errors,
                theme.error,
                Severity::Error,
                "errors in this file: click to go to the next one",
            );
        }
    }

    let status = state.lsp_status(doc.language);
    // A missing server is the one status you can do something about, and since
    // the sidebar no longer carries a list of servers this is the only place
    // that offers it: not a dim fact you may click, but a button saying what
    // it would install, in the colour the rest of the line uses for "there is
    // something here". It resolves the same command the Code menu does, and
    // shows what would run before running anything.
    //
    // Only `NotInstalled`, which is the server having been looked for and not
    // found. `NotConfigured` is also what a language reads as before the
    // worker has said anything about it, and a button that appears for a frame
    // on a file that does have a server would be the line lying about the file
    // in front of the user.
    match status {
        LspStatus::NotInstalled(tried) => {
            // The status names every server that was tried, which is the right
            // thing for a report and the wrong thing for a button: the offer
            // installs the first of them, and a caption listing three commands
            // would push the syntax around. So the first name, and the word
            // "lsp" after it — "install marksman" says nothing about what
            // marksman is, and this is the one place the user meets the name.
            let first = tried.split(',').next().unwrap_or(&tried).trim();
            let response = ui.button(
                egui::RichText::new(format!("{} install {first} lsp", super::icon::DOWNLOAD))
                    .size(state.ui_font_size())
                    .color(theme.accent),
            );
            super::tooltip::on(
                state,
                &response,
                "no language server for this file: click to see what would be installed",
            );
            if response.clicked() {
                if let Some(view) = state.focus() {
                    actions.push(Action::OfferInstall { view });
                }
            }
        }
        // A server that is up needs no room on the line. Which one answered is
        // the editor talking about itself: it changes nothing the user can do,
        // it is the same answer every time this file type is opened, and it
        // sits where the file's own identity is read. Silence here means it
        // works — the same way nothing is said about the file being readable.
        LspStatus::Running(_) => {}
        // The two that are not silence say what is happening, not who: a
        // server on its way up is why an ask has not answered yet, and one
        // that fell over is why nothing will.
        LspStatus::Starting(_) => {
            fact(ui, pad, small("LSP: starting…".into()));
        }
        // What it is busy with, in its own words. Same reason as starting: it
        // is why an answer has not come yet, and it will stop being true.
        LspStatus::Working(what) => {
            fact(ui, pad, small(format!("LSP: {what}")));
        }
        LspStatus::Failed(error) => {
            fact(ui, pad, small(format!("LSP: failed: {error}")));
        }
        LspStatus::NotConfigured => {
            fact(ui, pad, small("LSP: no server".into()));
        }
    }
    actions
}

#[cfg(test)]
mod tests {
    use super::size;

    /// A size is read at a glance or it is not read at all.
    #[test]
    fn a_size_is_written_the_way_it_is_read() {
        assert_eq!(size(0), "0 B");
        assert_eq!(size(999), "999 B");
        assert_eq!(size(1024), "1.0 KB");
        assert_eq!(size(4382), "4.3 KB");
        assert_eq!(size(1024 * 999), "999 KB");
        assert_eq!(size(1024 * 1024 * 3 / 2), "1.5 MB");
        assert_eq!(size(8 * 1024 * 1024 * 1024), "8.0 GB");
    }

    /// The filter matches against the whole row — the source as well as the
    /// name — which is what makes "everything two-face answers for" a query
    /// somebody can type.
    ///
    /// It is the palette's own matcher, so what it scores is already tested;
    /// what is tested here is that the string the rows are matched against is
    /// the one they are drawn with.
    #[test]
    fn the_filter_matches_the_source_as_well_as_the_name() {
        use crate::ui::palette::score;
        let rows = ["ST: JavaScript", "two-face: Zig", "user: Foo"];
        let kept = |query: &str| -> Vec<&str> {
            rows.iter().copied().filter(|row| score(query, row).is_some()).collect()
        };
        assert_eq!(kept("two-face"), ["two-face: Zig"]);
        assert_eq!(kept("zig"), ["two-face: Zig"]);
        assert_eq!(kept("user"), ["user: Foo"]);
        assert_eq!(kept(""), rows);
        assert!(kept("nothing like this").is_empty());
        // And the name beats the source when both could match: a query is
        // ranked, and "ST: JavaScript" is what somebody typing `javascript`
        // means.
        assert!(
            score("javascript", "ST: JavaScript") > score("javascript", "two-face: Zig"),
            "the name has to outrank a coincidence in the prefix"
        );
    }
}
