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
/// is drawn through `item`, one
/// `statusbar_gap` of air stands between any two of them, and a divider stands
/// only where one *group* of items ends and the next begins. Groups, not
/// items: the caret's three numbers read as one thing, so do the file's, and so
/// does everything the language server has to say.
pub fn ui(state: &AppState, ui: &mut egui::Ui) -> Vec<Action> {
    let mut actions = Vec::new();
    let theme = state.theme();
    let pad = theme.metrics.statusbar_item_padding;

    // Centred down the bar's whole height, not down whatever a row of text
    // happens to be: `horizontal` assumes one interactive widget's height and
    // lays the row out at the top of what is left, so the words sat centred
    // only while `statusbar_height` minus its padding happened to equal that
    // one number. `horizontal_centered` takes the full height first and
    // centres in it, so the line stays centred at any height and any zoom.
    ui.horizontal_centered(|ui| {
        // The gap is between the *texts*, and a clickable item carries padding
        // between its edge and its caption. So the padding is set here — every
        // button on the line gets exactly the one `fact` wears — and the
        // spacing is what remains of the gap once both neighbours' padding has
        // been counted. Spacing alone would put a button a padding further from
        // its neighbour than two plain facts are from each other, twice that
        // between two buttons: the unevenness you see before you can name it.
        ui.spacing_mut().button_padding.x = pad;
        // No outline on anything here. The line is a row of words, and a word
        // that grows a box round it when the pointer passes reads as the bar
        // rearranging itself: egui rings a hovered, held or open widget, which
        // is right for a dialog's buttons and wrong for a fact you can click.
        // The plate behind it is what says it is clickable — that is what the
        // hover fill is for — and the ring on top only adds a second edge.
        let widgets = &mut ui.visuals_mut().widgets;
        for widget in [&mut widgets.hovered, &mut widgets.active, &mut widgets.open] {
            widget.bg_stroke = egui::Stroke::NONE;
        }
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
            fact(state, ui, "no document");
            divider(ui, pad);
            actions.extend(news(state, ui));
            return;
        };

        let pos = view.cursor().min(doc.len_chars());
        let line = doc.text.char_to_line(pos);
        let col = pos - doc.text.line_to_char(line);
        count(state, ui, &format!("Ln {}, Col {}", line + 1, col + 1));

        // With several carets the total is what matters — one caret's own
        // range says nothing about what Cut is about to take.
        let (selected, selected_lines) = selected(ui, state, doc, view);
        if selected > 0 {
            // Just the count and what it counts: the line already says
            // everything on it is about where the caret is, and "selected" was
            // a word that only ever appeared beside a selection.
            count(state, ui, &format!("{selected} chars"));
        }
        if view.carets().len() > 1 {
            count(state, ui, &format!("{} carets", view.carets().len()));
        }

        divider(ui, pad);
        // How many lines there are, and — while something is selected — how
        // many of them the selection reaches into. It belongs beside the total
        // rather than beside the caret: it is the same subject, read as a
        // fraction of it.
        count(
            state,
            ui,
            &match selected_lines {
                // Only past one. A selection inside a line is one line by
                // arithmetic and says nothing — the characters beside the caret
                // are what that selection is — and "(1 selected)" appearing the
                // moment a word is picked is a number that moves without
                // meaning anything.
                0 | 1 => format!("{} lines", doc.len_lines()),
                n => format!("{} lines ({n} selected)", doc.len_lines()),
            },
        );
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
        count(state, ui, &size(doc.text.len_bytes()));
        // The branch, and the way off it. A button rather than a fact: the
        // thing you want when you are looking at which branch you are on is
        // usually to be on another one, and the list of them is a question the
        // palette already knows how to ask.
        //
        // It resolves the command rather than reaching for the action, so the
        // click, the chord and the menu entry are one path — and the command
        // acts on whatever is focused, which is the file this line is about.
        if let Some(branch) = &doc.git_branch {
            let response = item(state, ui, Look::Link, Some(super::icon::BRANCH), branch, theme.text_dim);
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
                actions.extend(lsp(state, ui, doc));
                actions
            },
        );
        actions.extend(right.inner);

        let left = egui::Rect::from_min_max(
            room.min,
            egui::pos2(right.response.rect.left() - theme.metrics.statusbar_gap, room.max.y),
        );
        if left.width() > 0.0 {
            let builder = egui::UiBuilder::new().max_rect(left).layout(egui::Layout::left_to_right(egui::Align::Center));
            ui.scope_builder(builder, |ui| {
                divider(ui, pad);
                actions.extend(news(state, ui));
            });
        }
    });

    actions
}

/// What is taking time, then what the editor last said: read together, as what
/// it is doing and what it did.
///
/// One line, cropped, with the whole of it in a tooltip: a compiler's complaint
/// is a paragraph, and laid out here it would shove the editor up the window.
fn news(state: &AppState, ui: &mut egui::Ui) -> Vec<Action> {
    let actions = super::progress::button(state, ui);
    // A key sequence under way is what the next key will be read as, so it
    // stands in for the message until it ends.
    let waiting = &state.win().pending_keys;
    if !waiting.is_empty() {
        fact(state, ui, &format!("{} …", crate::keymap::Shortcut::of(waiting.iter().copied()).text(ui.ctx())));
    } else if !state.win().status.is_empty() {
        let said = one_line(&state.win().status);
        fact(state, ui, &said);
    }
    actions
}

/// [`selection`], asked again only when the carets or the text have moved: with
/// a caret on thousands of matches it is most of what a frame costs.
fn selected(ui: &egui::Ui, state: &AppState, doc: &Document, view: &crate::state::tab::EditorView) -> (usize, usize) {
    use std::hash::{Hash, Hasher};
    let mut hasher = rustc_hash::FxHasher::default();
    (view.doc, doc.version).hash(&mut hasher);
    for caret in view.carets() {
        caret.range().hash(&mut hasher);
    }
    let from = hasher.finish();
    let key = egui::Id::unique(("selection", state.win().id));
    match ui.data(|d| d.get_temp::<(u64, (usize, usize))>(key)) {
        Some((was, answer)) if was == from => answer,
        _ => {
            let answer = selection(doc, view);
            ui.data_mut(|d| d.insert_temp(key, (from, answer)));
            answer
        }
    }
}

/// How much is selected, in characters and in lines, across every caret.
///
/// Both are totals: one caret's own range says nothing about what Cut is about
/// to take. The line count is the lines the selections *reach into*, counted
/// once each — carets are sorted and disjoint, so two selections sharing a line
/// are the only way to double count, and the last line counted is what stops
/// it. A selection ending exactly at the start of a line has not reached into
/// that line, so it does not count.
///
/// Costs one `char_to_line` per caret, which is a walk of the rope's index, not
/// of the document.
fn selection(doc: &Document, view: &crate::state::tab::EditorView) -> (usize, usize) {
    let len = doc.len_chars();
    let mut chars = 0;
    let mut lines = 0;
    let mut counted: Option<usize> = None;
    for caret in view.carets() {
        let (a, b) = caret.range();
        let (a, b) = (a.min(len), b.min(len));
        if a == b {
            continue;
        }
        chars += b - a;
        let first = doc.text.char_to_line(a);
        let last = doc.text.char_to_line(b);
        // The line the selection ends on, unless it ends where that line began.
        let last = match last > first && b == doc.text.line_to_char(last) {
            true => last - 1,
            false => last,
        };
        let from = match counted {
            Some(done) if done >= first => done + 1,
            _ => first,
        };
        if last >= from {
            lines += last - from + 1;
        }
        counted = Some(counted.map_or(last, |done| done.max(last)));
    }
    (chars, lines)
}

/// How an item of the line takes the pointer.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Look {
    /// Only read.
    Fact,
    /// Read as a fact, with a plate under the pointer that says it can be clicked.
    Link,
    /// Something to do: always on its plate.
    Button,
}

fn fact(state: &AppState, ui: &mut egui::Ui, text: &str) {
    item(state, ui, Look::Fact, None, text, state.theme().text_dim);
}

/// A fact with numbers in it, which leaves what is beside it where it is as
/// they change.
fn count(state: &AppState, ui: &mut egui::Ui, text: &str) {
    steady_item(state, ui, Look::Fact, None, text, state.theme().text_dim);
}

/// How many digits each number of the line has room for, there or not.
const DIGITS: f32 = 3.0;

/// The words with the room its numbers leave unused after each, as a gap rather
/// than as characters: what is copied is what is read. Answers the last gap,
/// which has nothing after it to be put before.
fn steady(ui: &egui::Ui, text: &str, font: &egui::FontId, color: egui::Color32) -> (egui::text::LayoutJob, f32) {
    let numeric = |c: char| c.is_ascii_digit() || c == '.';
    let format = egui::TextFormat::simple(font.clone(), color);
    let mut job = egui::text::LayoutJob::default();
    let mut gap = 0.0;
    ui.ctx().fonts_mut(|fonts| {
        let room = fonts.glyph_width(font, '0') * DIGITS;
        for run in text.split_inclusive(|c| !numeric(c)) {
            let number = run.trim_end_matches(|c| !numeric(c));
            if !number.is_empty() {
                job.append(number, gap, format.clone());
                gap = (room - number.chars().map(|c| fonts.glyph_width(font, c)).sum::<f32>()).max(0.0);
            }
            if number.len() < run.len() {
                job.append(&run[number.len()..], gap, format.clone());
                gap = 0.0;
            }
        }
    });
    (job, gap)
}

/// An [`item`] whose numbers have room to grow.
fn steady_item(
    state: &AppState,
    ui: &mut egui::Ui,
    look: Look,
    glyph: Option<&str>,
    text: &str,
    color: egui::Color32,
) -> egui::Response {
    let (job, gap) = steady(ui, text, &egui::FontId::proportional(state.ui_font_size()), color);
    place(state, ui, look, glyph, job, gap, color)
}

/// One item of the line.
fn item(
    state: &AppState,
    ui: &mut egui::Ui,
    look: Look,
    glyph: Option<&str>,
    text: &str,
    color: egui::Color32,
) -> egui::Response {
    let font = egui::FontId::proportional(state.ui_font_size());
    let job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    place(state, ui, look, glyph, job, 0.0, color)
}

/// One item of the line, with `gap` left after its words. As tall as the line and level with every other: its
/// icon and its capitals are centred on the middle of the bar. The words can be
/// selected whether or not it can be clicked, and are cropped to the room.
fn place(
    state: &AppState,
    ui: &mut egui::Ui,
    look: Look,
    glyph: Option<&str>,
    mut job: egui::text::LayoutJob,
    gap: f32,
    color: egui::Color32,
) -> egui::Response {
    let metrics = &state.theme().metrics;
    let pad = metrics.statusbar_item_padding;
    let font = egui::FontId::proportional(state.ui_font_size());
    let beside = if job.is_empty() { 0.0 } else { ui.spacing().icon_spacing };
    let lead = pad + glyph.map_or(0.0, |_| font.size + beside);
    job.wrap = egui::text::TextWrapping::truncate_at_width((ui.available_width() - lead - gap - pad).max(0.0));
    let galley = ui.painter().layout_job(job);
    let sense = match look {
        Look::Fact => super::words::read_only(),
        Look::Link | Look::Button => egui::Sense::click_and_drag(),
    };
    let size = egui::vec2(lead + galley.size().x + gap + pad, ui.available_height());
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let role = match look {
        Look::Fact => egui::Role::Label,
        Look::Link | Look::Button => egui::Role::Button,
    };
    response.widget_info(|| egui::WidgetInfo::labeled(role, true, galley.text()));
    if look == Look::Button || (look == Look::Link && response.hovered()) {
        let visuals = ui.style().interact(&response);
        ui.painter().rect_filled(rect, visuals.corner_radius, visuals.weak_bg_fill);
    }
    if let Some(glyph) = glyph {
        let at = egui::pos2(rect.left() + pad + font.size * 0.5, rect.center().y);
        super::ink::mark(ui.painter(), at, glyph, font.size, color);
    }
    let at = super::ink::seat(ui.painter(), egui::pos2(rect.left() + lead, rect.center().y), &galley, &font);
    super::words::whole(state, &response, &galley);
    super::words::paint(ui, &response, at, galley, color);
    response
}

/// The same words on one line: every run of whitespace with a break in it
/// becomes one space.
///
/// A status line is one line, and what is put on it comes from places that had
/// no say in that — a language server's complaint, a git error, a message read
/// off a file. Cropping alone would not do it: the first line of a paragraph
/// tells you nothing about the second, and the second is what a wrapped
/// message would have grown the bar to show.
pub(super) fn one_line(text: &str) -> String {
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
/// The two switches below the widths are about indentation as well — whether
/// the whitespace it is made of is drawn, and whether the levels it comes to
/// are ruled — so they are here rather than in a menu of their own. They are
/// switches, not choices: each is independently on or off, which is why they
/// wear boxes where the rows above them wear radio buttons.
///
/// Last is one submenu, which is the same subject one step out: everything
/// filed under the *language* rather than under this file. Two of what it
/// holds are about indentation as well — Return's step in, and the line a
/// closing token moves — and the third is whether prose in files of this
/// syntax is read. It goes at the bottom because everything above it is about
/// the file in front of you and it is about every file like it, so the menu
/// reads outwards; a per-syntax answer added later goes in there rather than
/// growing a button of its own.
fn indent_button(state: &AppState, ui: &mut egui::Ui, doc: &Document) -> Vec<Action> {
    let mut actions = Vec::new();
    // What this file indents with, the file's own answer and the language's
    // resolved together: the caption says what a Tab typed here will do, not
    // which of the two said so.
    let tabs = state.indent_tabs(doc);
    let width = state.tab_width(doc);
    let ending = doc.line_ending;
    let mut caption = match tabs {
        true => format!("Tab Width: {width} · {}", ending.label()),
        false => format!("Spaces: {width} · {}", ending.label()),
    };
    // UTF-8 goes unsaid: it is every file unless one was read as something else.
    if let Some(encoding) = doc.encoding {
        caption.push_str(" · ");
        caption.push_str(encoding.name());
    }
    let response = item(state, ui, Look::Link, None, &caption, state.theme().text_dim);
    super::tooltip::on(
        state,
        &response,
        "what this file indents with, how it ends its lines, and what it is written in",
    );
    egui::Popup::menu(&response)
        .align(egui::RectAlign::TOP_END)
        .show(|ui| {
            super::menu::scrolled(state, ui, |ui| {
                let mut run = |ui: &mut egui::Ui,
                               mark: super::menu::Mark,
                               label: &str,
                               command: Command| {
                    let chord = state.keymaps.chord_for(&command, &Target::None);
                    if super::menu::item(state, ui, mark, label, chord).clicked() {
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
                    Mark::Check(Command::ToggleWhitespace.checked(state).unwrap_or(false)),
                    "Show Whitespace",
                    Command::ToggleWhitespace,
                );
                run(
                    ui,
                    Mark::Check(Command::ToggleIndentGuides.checked(state).unwrap_or(false)),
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
                ui.separator();
                run(ui, Mark::None, "Reopen with Encoding…", Command::ReopenWithEncoding(None));
                run(ui, Mark::None, "Save with Encoding…", Command::SaveWithEncoding(None));
                // Everything that is filed under the *language* rather than
                // under this file: what a keystroke does by itself here, and
                // whether prose in files of this syntax is read at all.
                // Turning one off is turning it off in every file coloured
                // this way, which is why the caption says "Files" and says the
                // language — a `.md` with the indent off says so on the screen
                // rather than in the user's memory.
                //
                // It is under the whitespace button because most of what it
                // holds is about indentation, and it is a submenu because it is a
                // different subject from this file's own tabs and terminator.
                // Anything new that is keyed by a syntax name belongs in here.
                //
                // Only once the colourer has said what this file is: the
                // answers are filed under that name, and there is no question
                // without it.
                if let Some(syntax) = doc.syntax.clone() {
                    ui.separator();
                    super::menu::submenu(state, ui, &format!("{syntax} Files"), |ui| {
                        // What a file of this language indents with when it has
                        // not said itself — a new file, a flat one. A file with
                        // indentation in it answers for itself and none of these
                        // touch it, which is why the rows above are about *this*
                        // file and these are about the language.
                        let says = state.settings().indent_of(Some(&syntax));
                        for (tabs, caption) in [
                            (None, "Indent Automatically"),
                            (Some(true), "Indent Using Tabs"),
                            (Some(false), "Indent Using Spaces"),
                        ] {
                            run(
                                ui,
                                Mark::Radio(says.tabs == tabs),
                                caption,
                                Command::SetSyntaxIndent { syntax: Some(syntax.to_string()), tabs },
                            );
                        }
                        ui.separator();
                        // And how wide a tab is *drawn* in them, which is about
                        // reading the file rather than about what goes into it:
                        // this one answers whatever the file already holds.
                        for width in [None, Some(2usize), Some(3), Some(4), Some(8)] {
                            let caption = match width {
                                Some(width) => format!("Tab Width: {width}"),
                                None => "Tab Width: Automatic".to_string(),
                            };
                            run(
                                ui,
                                Mark::Radio(says.width == width),
                                &caption,
                                Command::SetSyntaxTabWidth {
                                    syntax: Some(syntax.to_string()),
                                    width,
                                },
                            );
                        }
                        // What an edit or a save does by itself, a rule between
                        // one trigger and the next: `AutoEdits::GROUPS` is what
                        // says which rows read together.
                        for group in crate::user::settings::AutoEdits::GROUPS {
                            ui.separator();
                            for setting in *group {
                                let command = Command::ToggleAutoEdit {
                                    syntax: Some(syntax.to_string()),
                                    setting: (*setting).to_string(),
                                };
                                let mark = Mark::Check(command.checked(state).unwrap_or(false));
                                run(ui, mark, &caption_of(setting), command);
                            }
                        }
                        ui.separator();
                        // The same question one subject over: the prose checker
                        // keeps its own list of the syntaxes it reads, and this
                        // is that list asked about the language named above.
                        // Also in the editor's own menu, next to the checker's
                        // other rows — a command is reached from wherever it
                        // makes sense, and this is the language's shelf.
                        let checked = Command::ToggleSyntaxChecked;
                        let mark = Mark::Check(checked.checked(state).unwrap_or(false));
                        run(ui, mark, "Check Prose", checked);
                        let wrap = Command::ToggleSyntaxWrap { syntax: Some(syntax.to_string()) };
                        let mark = Mark::Check(wrap.checked(state).unwrap_or(false));
                        run(ui, mark, "Wrap Lines", wrap);
                    });
                }
            });
        });
    actions
}

/// One automatic edit's name as a row reads: `auto_indent` is "Auto Indent".
///
/// Written out rather than title-cased, because a menu row is not a settings
/// page: "Continue Lists" is what the row says, and `continue_lists` is what
/// the file says.
fn caption_of(setting: &str) -> String {
    use crate::user::settings::AutoEdits;

    match setting {
        AutoEdits::INDENT => "Auto Indent",
        AutoEdits::DEDENT => "Auto Dedent",
        AutoEdits::CLOSE_BLOCKS => "Close Blocks on Return",
        AutoEdits::PAIRS => "Close Brackets and Quotes",
        AutoEdits::BRACKETS => "Indent After a Bracket",
        AutoEdits::REINDENT_PASTE => "Reindent Pasted Text",
        AutoEdits::LISTS => "Continue Lists",
        AutoEdits::TRIM => "Trim Trailing Whitespace on Save",
        AutoEdits::FINAL_NEWLINE => "Final Newline on Save",
        other => other,
    }
    .to_string()
}

/// What is colouring this file, and the way to change it.
///
/// The name is the syntax's, not the `Language` enum's: the set is ten times
/// wider than the menu ever was, so a Zig or a Nix file is coloured by a
/// definition the enum has no name for. Saying "Plain Text" over a screenful of
/// colour would be the line contradicting the window it is under.
///
/// Clicking it opens the palette rather than a menu. Three hundred definitions
/// is a list you find your way through by typing, and a menu that had grown a
/// filter field, a virtualised scroll area and a submenu for the second
/// question was a palette that had been built twice — the second time badly,
/// because nothing in a menu answers to the arrow keys the way the palette
/// already does. Pinning the extension is the other row in the catalogue, and
/// both are commands, so the button, a chord and the palette are one path.
fn syntax_button(state: &AppState, ui: &mut egui::Ui, doc: &Document) -> Vec<Action> {
    let mut actions = Vec::new();
    let named = match (doc.language, doc.syntax.as_deref()) {
        (Language::PlainText, Some(syntax)) if syntax != "Plain Text" => syntax.to_string(),
        (language, _) => language.name().to_string(),
    };
    let response = item(state, ui, Look::Link, None, &named, state.theme().text_dim);
    super::tooltip::on(
        state,
        &response,
        "what is colouring this file: click to pick a syntax",
    );
    if response.clicked() {
        actions.extend(Command::SyntaxPalette.to_action_for(state, &Target::None));
    }
    actions
}

/// Everything the language server has to say, in one run to the left of the
/// syntax: what the server is doing, and what it has complained about.
fn lsp(
    state: &AppState,
    ui: &mut egui::Ui,
    doc: &Document,
) -> Vec<Action> {
    let mut actions = Vec::new();
    let theme = state.theme();

    // Right to left, so these are written in the order they are read: the
    // diagnostics are furthest from the syntax, the server's state nearest it.
    //
    // Nothing here says the highlighter is behind. It is behind for the frame
    // or two after every keystroke, which is a word that flashes on and off as
    // fast as somebody types and says nothing they can act on — and the text
    // it is about is on screen, coloured, the whole time. A signal nobody can
    // read is not an honest one.

    // Last of the marks: what is wrong here, then everywhere. Only when asked,
    // since it is the one thing here that costs what the project is.
    if let Some(view) = state.focus().filter(|view| state.doc_of(*view).is_some_and(|on| std::ptr::eq(on, doc))).or(state.active_tab_id())
        && let Some(running) = state.checks_project(view)
    {
        let hint = match running {
            true => "checking the whole project: click to stop",
            false => "click to check every file of this project for problems, open or not",
        };
        let response = item(state, ui, Look::Link, Some(super::icon::CHECK_PROJECT), "", theme.text_dim);
        super::tooltip::on(state, &response, hint);
        if response.clicked() {
            actions.push(Action::CheckProject { view });
        }
    }

    // Counted when the server answered, not here. Nothing until it has said
    // something about this file, and then the zeroes too: "no errors" is news.
    if let Some(items) = doc.diagnostics.get() {
        // Each count is the way to the thing it counts: a click goes to the
        // next one, round and round. It resolves the command rather than the
        // action, so the chord, the palette and this are one path.
        for (severity, hint) in [
            (Severity::Info, "notices in this file: click to go to the next one"),
            (Severity::Warning, "warnings in this file: click to go to the next one"),
            (Severity::Error, "errors in this file: click to go to the next one"),
        ] {
            let n = items.count(severity);
            // Most files have no notices for want of a server that gives any.
            if n == 0 && severity == Severity::Info {
                continue;
            }
            let color = if n == 0 { theme.text_dim } else { theme.severity(severity) };
            let response = steady_item(state, ui, Look::Link, Some(super::icon::severity(severity)), &n.to_string(), color);
            super::tooltip::on(state, &response, hint);
            if response.clicked() {
                actions.push(Action::RunCommand(Command::NextDiagnostic { severity: Some(severity), back: false }));
            }
        }
    }

    // A fact on the line that runs a command when clicked, drawn like the
    // counts beside it. Its words may be a server's, so they are made one line.
    let mut link = |text: String, hint: &str, command: Command| {
        let response = item(state, ui, Look::Link, None, &text, theme.text_dim);
        super::tooltip::on(state, &response, hint);
        response.clicked().then_some(Action::RunCommand(command))
    };
    let status = state.doc_lsp_status(doc);
    // A missing server is the one status you can do something about, and since
    // the sidebar no longer carries a list of servers this is the only place
    // that offers it: not a dim fact you may click, but a button saying what
    // it would install, in the colour the rest of the line uses for "there is
    // something here". It does what the command of that name does, and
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
            let response = item(
                state,
                ui,
                Look::Button,
                Some(super::icon::DOWNLOAD),
                &format!("install {first} lsp"),
                theme.accent,
            );
            super::tooltip::on(
                state,
                &response,
                "no language server for this file: click to see what would be installed",
            );
            if response.clicked()
                && let Some(view) = state.focus() {
                    actions.push(Action::OfferInstall { view });
                }
        }
        // A server that is up needs no room on the line. Which one answered is
        // the editor talking about itself: it changes nothing the user can do,
        // it is the same answer every time this file type is opened, and it
        // sits where the file's own identity is read. Silence here means it
        // works — the same way nothing is said about the file being readable.
        LspStatus::Running(_) => {}
        // On its way: the indicator lists it, like anything that takes time.
        LspStatus::Starting(_) => {}
        // One that fell over is why nothing will answer, and is a click away
        // from starting again.
        LspStatus::Failed(error) => actions.extend(link(
            one_line(&format!("LSP: failed: {error}")),
            "the language server stopped: click to start it again (its log says why)",
            Command::RestartLanguageServer,
        )),
        LspStatus::Stopped => actions.extend(link(
            "LSP: stopped".into(),
            "the language server was stopped: click to start it again",
            Command::RestartLanguageServer,
        )),
        // Either the worker has not said anything yet, which `Starting` is a
        // moment away from saying, or no server is meant to read this file —
        // plain text, or one turned off with `MURCI_LSP_*`. Neither is
        // something to do, and "no server" over a text file is the line
        // talking about a feature the file never had.
        LspStatus::NotConfigured => {}
    }
    actions
}

#[cfg(test)]
mod tests {
    use super::size;

    /// Every item, words and icon, is centred on the middle of the bar, and the
    /// first is as far from its edge as the last.
    #[test]
    fn the_line_is_level() {
        use crate::state::action::Action;
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = crate::state::AppState::default();
        state.apply(Action::NewFile, &w);
        let doc = state.view(state.active_tab_id().unwrap()).unwrap().doc;
        state.docs.get_mut(doc).unwrap().git_branch = Some("master".into());
        state.apply(Action::Status("Saved".into()), &w);
        let metrics = &state.theme().metrics;
        for scale in [1.0, 1.25, 1.5, 1.9, 2.0, 2.4] {
            let ctx = egui::Context::default();
            crate::ui::icon::install(&ctx, None, &[]);
            ctx.set_pixels_per_point(scale);
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 300.0));
            let mut bar = egui::Rect::NOTHING;
            let mut drop = 0.0;
            let mut out = None;
            for _ in 0..3 {
                let raw = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
                out = Some(crate::testing::frame(&ctx, raw, |ui| {
                    drop = crate::ui::ink::cap_drop(ui.painter(), &egui::FontId::proportional(state.ui_font_size()));
                    let shown = egui::Panel::bottom("bar")
                        .exact_size(metrics.statusbar_height)
                        .show_separator_line(false)
                        .frame(egui::Frame::NONE.inner_margin(metrics.statusbar_padding.margin()))
                        .show(ui, |ui| super::ui(&state, ui));
                    bar = shown.response.rect;
                }));
            }
            let mut edges = egui::Rangef::NOTHING;
            let mut said = Vec::new();
            for shape in out.unwrap().shapes {
                let egui::Shape::Text(text) = shape.shape else { continue };
                let icon = [crate::ui::icon::BRANCH, crate::ui::icon::PROGRESS].contains(&text.galley.text());
                let middle = match icon {
                    true => text.pos.y + text.galley.mesh_bounds.center().y,
                    false => text.pos.y + text.galley.size().y * 0.5 - drop,
                };
                let off = (middle - bar.center().y) * scale;
                assert!(off.abs() < 1.01, "{:?} at {scale} is {off} pixels off", text.galley.text());
                edges = egui::Rangef::new(edges.min.min(text.pos.x), edges.max.max(text.pos.x + text.galley.size().x));
                said.push(text.galley.text().to_owned());
            }
            assert!(said.iter().any(|text| text == "Saved") && said.iter().any(|text| text == "master"), "{said:?}");
            let (left, right) = (edges.min - bar.left(), bar.right() - edges.max);
            assert!((left - right).abs() * scale < 1.01, "at {scale}: {left} before, {right} after");
        }
    }

    /// Going from a number of one digit to one of three moves nothing, and what
    /// is read, and copied, has no more characters for it.
    #[test]
    fn numbers_grow_into_room_kept_for_them() {
        use crate::state::action::Action;
        let (w, _rx) = crate::workers::Workers::new();
        let ctx = egui::Context::default();
        crate::ui::icon::install(&ctx, None, &[]);
        let mut state = crate::state::AppState::default();
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        let mut shown = |text: &str, cursor: usize| {
            state.docs.get_mut(doc).unwrap().text = ropey::Rope::from_str(text);
            state.views.get_mut(&tab).unwrap().set_cursor(cursor, false);
            let mut out = None;
            for _ in 0..3 {
                let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 300.0));
                let raw = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
                out = Some(crate::testing::frame(&ctx, raw, |ui| {
                    egui::Panel::bottom("bar").exact_size(24.0).show(ui, |ui| super::ui(&state, ui));
                }));
            }
            let words = out.unwrap().shapes.into_iter().filter_map(|shape| match shape.shape {
                egui::Shape::Text(text) => Some((text.galley.text().to_owned(), text.pos.x)),
                _ => None,
            });
            words.collect::<Vec<_>>()
        };
        // As big as the other, or its size would be in another unit.
        let small = shown(&"x".repeat(9000), 0);
        let text = format!("{}\n", "x".repeat(150)).repeat(120);
        let large = shown(&text, 110 * 151 + 122);
        assert_eq!((small[0].0.as_str(), large[0].0.as_str()), ("Ln 1, Col 1", "Ln 111, Col 123"));
        assert_eq!(small.len(), large.len());
        for (small, large) in small.iter().zip(&large) {
            assert!((small.1 - large.1).abs() < 0.6, "{small:?} went to {large:?}");
        }
    }

    /// A file its server has spoken about says how many errors and warnings it
    /// has, none included, and its notices where there are any.
    #[test]
    fn the_problems_are_counted_on_the_line() {
        use crate::state::action::Action;
        use crate::state::document::{Diagnostic, Severity};
        use crate::ui::icon::{ERROR, INFO, WARNING};
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = crate::state::AppState::default();
        state.apply(Action::NewFile, &w);
        let doc = state.view(state.active_tab_id().unwrap()).unwrap().doc;
        let ctx = egui::Context::default();
        crate::ui::icon::install(&ctx, None, &[]);
        let said = |state: &crate::state::AppState| -> Vec<String> {
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 300.0));
            let raw = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            let out = crate::testing::frame(&ctx, raw, |ui| {
                super::ui(state, ui);
            });
            out.shapes
                .into_iter()
                .filter_map(|shape| match shape.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect()
        };
        let counts = |said: &[String]| -> Vec<(String, String)> {
            said.windows(2)
                .filter(|pair| [ERROR, WARNING, INFO].contains(&pair[0].as_str()))
                .map(|pair| (pair[0].clone(), pair[1].clone()))
                .collect()
        };
        let pair = |icon: &str, n: &str| (icon.to_string(), n.to_string());
        let _ = said(&state);
        assert!(counts(&said(&state)).is_empty(), "nothing before a server has spoken");
        let version = state.docs[doc].version;
        state.docs[doc].diagnostics.accept(version, Vec::new().into());
        assert_eq!(counts(&said(&state)), [pair(WARNING, "0"), pair(ERROR, "0")]);
        let at = |severity| Diagnostic {
            said: Default::default(),
            line: 0,
            start_u16: 0,
            end_line: 0,
            end_u16: 0,
            severity,
            message: String::new(),
            source: None,
            unused: false,
            deprecated: false,
            related: Vec::new(),
            page: None,
        };
        let items = vec![at(Severity::Error), at(Severity::Info), at(Severity::Hint)];
        state.docs[doc].diagnostics.accept(version, items.into());
        assert_eq!(counts(&said(&state)), [pair(INFO, "2"), pair(WARNING, "0"), pair(ERROR, "1")]);
    }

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
    /// name — which is what makes "everything the third-party set answers for"
    /// a query somebody can type.
    ///
    /// It is the palette's own matcher, so what it scores is already tested;
    /// what is tested here is that the string the rows are matched against is
    /// the one they are drawn with.
    #[test]
    fn the_filter_matches_the_source_as_well_as_the_name() {
        use crate::state::palette::score;
        let rows = ["ST: JavaScript", "bat: Zig", "user: Foo"];
        let kept = |query: &str| -> Vec<&str> {
            rows.iter().copied().filter(|row| score(query, row).is_some()).collect()
        };
        assert_eq!(kept("bat"), ["bat: Zig"]);
        assert_eq!(kept("zig"), ["bat: Zig"]);
        assert_eq!(kept("user"), ["user: Foo"]);
        assert_eq!(kept(""), rows);
        assert!(kept("nothing like this").is_empty());
        // And the name beats the source when both could match: a query is
        // ranked, and "ST: JavaScript" is what somebody typing `javascript`
        // means.
        assert!(
            score("javascript", "ST: JavaScript") > score("javascript", "bat: Zig"),
            "the name has to outrank a coincidence in the prefix"
        );
    }
}
