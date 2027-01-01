use crate::keymap::command::{Command, Target, OFFERED_WIDTHS};
use crate::state::action::Action;
use crate::state::menu::Offer;
use crate::state::document::{Document, LineEnding, Severity};
use crate::state::AppState;
use crate::syntax::Language;
use crate::user::menus::MenuId;
use crate::user::settings::StatusItem;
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
/// is drawn through `item`, and one `statusbar_gap` of air stands between any
/// two of them, with no line drawn anywhere.
pub fn ui(state: &AppState, ui: &mut egui::Ui) -> Vec<Action> {
    let mut actions = Vec::new();
    let theme = state.theme();
    let pad = theme.metrics.statusbar_item_padding;

    // The bar where nothing is on it. Before the items, which are over it.
    let bar = ui.max_rect() + theme.metrics.statusbar_padding.margin();
    let bare = ui.interact(bar, ui.scope_id().with("bare"), egui::Sense::click() - egui::Sense::FOCUSABLE);
    menu_on(state, ui, &bare);

    let key = Shares::key(ui.ctx());
    let cap = ui.data(|d| d.get_temp::<Shares>(key)).map_or(f32::INFINITY, |last| last.cap);
    ui.data_mut(|d| d.insert_temp(key, Shares { cap, ..Default::default() }));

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
            actions.extend(ends(state, ui, None));
            return;
        };

        let shows = |item: StatusItem| item.shown(state.settings());
        if let Some(picture) = &doc.picture {
            if shows(StatusItem::PictureDimensions) {
                count(state, ui, &format!("{} × {}", picture.width, picture.height), "0000 × 0000");
            }
            if shows(StatusItem::PictureZoom)
                && let Some(zoom) = state.active_tab_id().and_then(|tab| crate::tabs::picture::zoom_of(ui.ctx(), tab))
            {
                count(state, ui, &format!("{}%", (zoom * 100.0).round().max(1.0)), "0000%");
            }
            if shows(StatusItem::PictureType) {
                fact(state, ui, picture.format);
            }
            if shows(StatusItem::FileSize) {
                count(state, ui, &size(picture.bytes as usize), WIDEST_SIZE);
            }
            actions.extend(ends(state, ui, None));
            return;
        }
        let pos = view.cursor().min(doc.len_chars());
        let line = doc.text.char_to_line(pos);
        let col = pos - doc.text.line_to_char(line);
        let mut place = Vec::new();
        if shows(StatusItem::LineNumber) {
            place.push((format!("Ln {}", line + 1), "Ln 0000"));
        }
        if shows(StatusItem::ColumnNumber) {
            place.push((format!("Col {}", col + 1), "Col 0000"));
        }
        if !place.is_empty() {
            let (said, room): (Vec<String>, Vec<&str>) = place.into_iter().unzip();
            count(state, ui, &said.join(", "), &room.join(", "));
        }

        // With several carets the total is what matters — one caret's own
        // range says nothing about what Cut is about to take.
        let (selected, selected_lines) = selected(ui, state, doc, view);
        if selected > 0 && shows(StatusItem::Selection) {
            // Just the count and what it counts: the line already says
            // everything on it is about where the caret is, and "selected" was
            // a word that only ever appeared beside a selection.
            count(state, ui, &format!("{selected} chars"), "0000 chars");
        }
        if view.carets().len() > 1 && shows(StatusItem::Carets) {
            count(state, ui, &format!("{} carets", view.carets().len()), "0000 carets");
        }

        // How many lines there are, and — while something is selected — how
        // many of them the selection reaches into. It belongs beside the total
        // rather than beside the caret: it is the same subject, read as a
        // fraction of it.
        if shows(StatusItem::LineCount) {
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
            if selected_lines > 1 { "0000 lines (0000 selected)" } else { "0000 lines" },
        );
        }
        // How big the file is, beside the line count: both are about the file
        // rather than the caret.
        //
        // The size is the buffer's, not the disk's: the rope is what a save
        // writes, so this is the size the file has — and it says so while you
        // are typing rather than a save later. It is a byte count `ropey`
        // already keeps, so nothing is scanned to produce it. (A CRLF file
        // reads a byte per line short of what lands on disk, since the rope
        // holds the terminators it was read with.)
        if shows(StatusItem::FileSize) {
            count(state, ui, &size(doc.text.len_bytes()), WIDEST_SIZE);
        }
        actions.extend(ends(state, ui, Some(doc)));
    });

    // How long its words are is known once they were all laid out.
    let mut shares: Shares = ui.data(|d| d.get_temp(key)).unwrap_or_default();
    shares.cap = shares.fair(ui.max_rect().width());
    let same = shares.cap == cap || (shares.cap - cap).abs() <= 0.5;
    if !same {
        ui.ctx().request_discard("the status line shares its room anew");
    }
    ui.data_mut(|d| d.insert_temp(key, shares));

    actions
}

/// How the room of the line is shared when its words do not all fit: the
/// longest give way first, down to one same width, and none goes without.
#[derive(Clone, Default)]
struct Shares {
    /// The most room the words of one item take.
    cap: f32,
    /// How wide the words of each item are when nothing crops them.
    whole: Vec<f32>,
    /// And all of them as drawn.
    drawn: f32,
    /// What the line takes, words and the rest.
    used: f32,
}

impl Shares {
    fn key(ctx: &egui::Context) -> egui::Id {
        egui::Id::unique(("status-line-shares", ctx.viewport_id()))
    }

    fn fair(&self, room: f32) -> f32 {
        let mut left = room - (self.used - self.drawn);
        let mut whole = self.whole.clone();
        whole.sort_by(f32::total_cmp);
        for (index, width) in whole.iter().enumerate() {
            let share = left / (whole.len() - index) as f32;
            if *width > share {
                return share.max(0.0);
            }
            left -= width;
        }
        f32::INFINITY
    }
}

/// The right end, and then whatever the editor last had to say in the
/// room the two ends leave between them.
///
/// In that order, though it is drawn the other way round from how it is
/// read, because only one of the two can be measured before the other.
/// `Label::truncate` crops to the width the `Ui` it is in has, and in a
/// plain row that width runs to the far edge of the bar — every pixel
/// the syntax and the diagnostics have not been drawn on *yet*. So a
/// long message cropped to "the room there is" was cropped to the whole
/// bar and painted straight over them. The right end goes down first,
/// into the room the left end left; the message gets what survives that,
/// as an explicit rectangle, and crops to a width that is now a fact.
fn ends(state: &AppState, ui: &mut egui::Ui, doc: Option<&Document>) -> Vec<Action> {
    let room = ui.available_rect_before_wrap();
    let gap = state.theme().metrics.statusbar_gap;
    let right = ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(room)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
        |ui| {
            let mut actions = Vec::new();
            if let Some(doc) = doc {
                if StatusItem::Syntax.shown(state.settings()) {
                    actions.extend(syntax_button(state, ui, doc));
                }
                if StatusItem::Indentation.shown(state.settings()) {
                    actions.extend(indent_button(state, ui, doc));
                }
                if StatusItem::Branch.shown(state.settings()) {
                    actions.extend(branch_button(state, ui, doc));
                }
            }
            if StatusItem::Progress.shown(state.settings()) {
                actions.extend(super::progress::button(state, ui));
            }
            if let Some(doc) = doc {
                if StatusItem::Problems.shown(state.settings()) {
                    actions.extend(problems(state, ui, doc));
                }
                if StatusItem::LanguageServer.shown(state.settings()) {
                    actions.extend(server(state, ui, doc));
                    actions.extend(prose_checker(state, ui, doc));
                }
            }
            actions
        },
    );

    let end = (right.response.rect.left() - gap).max(room.left());
    let left = egui::Rect::from_min_max(room.min, egui::pos2(end, room.max.y));
    let builder = egui::UiBuilder::new().max_rect(left).layout(egui::Layout::left_to_right(egui::Align::Center));
    let news = ui.scope_builder(builder, |ui| news(state, ui)).response.rect.width();
    let used = room.left() - ui.max_rect().left() + right.response.rect.width() + gap + news;
    let key = Shares::key(ui.ctx());
    ui.data_mut(|d| d.get_temp_mut_or_default::<Shares>(key).used = used);
    right.inner
}

/// The branch the file is on, and the way off it: the command, so the click,
/// the chord and the menu entry are one path.
fn branch_button(state: &AppState, ui: &mut egui::Ui, doc: &Document) -> Option<Action> {
    let branch = doc.git_branch.as_ref()?;
    let response = item(state, ui, Look::Link, Some(super::icon::BRANCH), branch, state.theme().text_dim);
    super::tooltip::on(
        state,
        &response,
        "the branch this file's repository is on: click to switch",
    );
    response.clicked().then(|| {
        Action::RunCommand(Command::Git(crate::git::Op::BranchSwitch(String::new())))
    })
}

/// What the editor last said.
///
/// One line, cropped, with the whole of it in a tooltip: a compiler's complaint
/// is a paragraph, and laid out here it would shove the editor up the window.
fn news(state: &AppState, ui: &mut egui::Ui) {
    // A key sequence under way is what the next key will be read as, so it
    // stands in for the message until it ends.
    let waiting = &state.win().pending_keys;
    if !waiting.is_empty() {
        fact(state, ui, &format!("{} …", crate::keymap::Shortcut::of(waiting.iter().map(|chord| chord.anywhere())).text(ui.ctx())));
    } else if !state.win().status.is_empty() && StatusItem::Messages.shown(state.settings()) {
        let said = one_line(&state.win().status);
        fact(state, ui, &said);
    }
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

/// A right click on something of the line that has no words of its own.
pub(super) fn menu_on(state: &AppState, ui: &egui::Ui, response: &egui::Response) {
    if response.secondary_clicked() {
        open_menu(state, ui, String::new());
    }
}

/// The line's menu, level with the pointer and standing on the bar.
fn open_menu(state: &AppState, ui: &egui::Ui, about: String) {
    if let Some(pointer) = ui.ctx().input(|i| i.pointer.interact_pos()) {
        let top = (ui.max_rect() + state.theme().metrics.statusbar_padding.margin()).top();
        super::words::ask(ui.ctx(), MenuId::Status, egui::pos2(pointer.x, top), about);
    }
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

/// A fact with numbers in it, as wide as `room` at least, so that what is
/// beside it stays where it is as they change.
fn count(state: &AppState, ui: &mut egui::Ui, text: &str, room: &str) {
    place(state, ui, Look::Fact, None, text, room, state.theme().text_dim);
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
    place(state, ui, look, glyph, text, "", color)
}

/// One item of the line, with room for `room` if its words are shorter. As tall as the line and level with every other: its
/// icon and its capitals are centred on the middle of the bar. The words can be
/// selected whether or not it can be clicked, and are cropped to the room.
fn place(
    state: &AppState,
    ui: &mut egui::Ui,
    look: Look,
    glyph: Option<&str>,
    text: &str,
    room: &str,
    color: egui::Color32,
) -> egui::Response {
    let metrics = &state.theme().metrics;
    let pad = metrics.statusbar_item_padding;
    let font = egui::FontId::proportional(state.ui_font_size());
    let beside = if text.is_empty() { 0.0 } else { ui.spacing().icon_spacing };
    let lead = pad + glyph.map_or(0.0, |_| font.size + beside);
    let width = |text: &str| ui.painter().layout_no_wrap(text.to_owned(), font.clone(), color).size().x;
    let whole = width(text).max(if room.is_empty() { 0.0 } else { width(room) });
    let shares = Shares::key(ui.ctx());
    let cap = ui.data(|d| d.get_temp::<Shares>(shares)).map_or(f32::INFINITY, |shares| shares.cap);
    // A gap rather than spaces: what is copied is what is read.
    let gap = (whole.min(cap) - width(text)).max(0.0);
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font.clone(), color);
    job.wrap = egui::text::TextWrapping::truncate_at_width((ui.available_width() - lead - gap - pad).min(cap).max(0.0));
    let galley = ui.painter().layout_job(job);
    ui.data_mut(|d| {
        let shares = d.get_temp_mut_or_default::<Shares>(shares);
        shares.whole.push(whole);
        shares.drawn += galley.size().x + gap;
    });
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
    response.widget_info(|| egui::WidgetInfo::labeled(role, true, text));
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
    if let Some(asked) = super::words::paint(ui, &response, at, galley, color) {
        open_menu(state, ui, asked);
    }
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

/// The most room [`size`] takes: bytes go up to four digits, and no unit is wider.
const WIDEST_SIZE: &str = "0000 MB";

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
    let encoding = doc.written_in();
    if encoding != crate::state::encoding::Enc::UTF_8 {
        caption.push_str(" · ");
        caption.push_str(encoding.name());
    }
    let response = item(state, ui, Look::Link, None, &caption, state.theme().text_dim);
    super::tooltip::on(
        state,
        &response,
        match state.settings().editorconfig && !doc.config.is_silent() {
            true => "what this file indents with, how it ends its lines, and what it is written in. Its project's .editorconfig has a say",
            false => "what this file indents with, how it ends its lines, and what it is written in",
        },
    );
    // The file on the line, not a popup over it that has the keyboard.
    let target = view_shown(state, doc).map_or(Target::None, |view| Target::Char { view, pos: 0 });
    egui::Popup::menu(&response)
        .align(egui::RectAlign::TOP_END)
        .show(|ui| {
            super::menu::scrolled(state, ui, |ui| {
                let mut run = |ui: &mut egui::Ui,
                               mark: super::menu::Mark,
                               label: &str,
                               command: Command| {
                    let chord = state.keymaps.chord_for(&command, &Target::None);
                    let action = command.to_action_for(state, &target);
                    let is_offered = action.as_ref().is_some_and(|action| state.offers(action, None) == Offer::Yes);
                    if super::menu::item_if(state, ui, is_offered, mark, label, chord).clicked() {
                        ui.close();
                        actions.extend(action);
                    }
                };
                use super::menu::Mark;
                run(ui, Mark::Radio(tabs), "Indent Using Tabs", Command::SetIndent { tabs: true });
                run(ui, Mark::Radio(!tabs), "Indent Using Spaces", Command::SetIndent { tabs: false });
                ui.separator();
                for n in OFFERED_WIDTHS {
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
                run(
                    ui,
                    Mark::Check(Command::ToggleChanges.checked(state).unwrap_or(false)),
                    "Show Changes Since Git",
                    Command::ToggleChanges,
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
                ui.separator();
                // The prose checker itself, for every language: "Check Prose"
                // below says which of them it reads.
                let checker = Command::ToggleLanguageTool;
                let mark = Mark::Check(checker.checked(state).unwrap_or(false));
                run(ui, mark, "Language Tool", checker);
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
                        let says = |name| state.settings().said_in(&syntax, name);
                        let says_tabs = says("indent_with_tabs").and_then(serde_json::Value::as_bool);
                        let says_width = says("tab_width").and_then(serde_json::Value::as_u64);
                        for (tabs, caption) in [
                            (None, "Indent Automatically"),
                            (Some(true), "Indent Using Tabs"),
                            (Some(false), "Indent Using Spaces"),
                        ] {
                            run(
                                ui,
                                Mark::Radio(says_tabs == tabs),
                                caption,
                                Command::SetSyntaxIndent { syntax: Some(syntax.to_string()), tabs },
                            );
                        }
                        ui.separator();
                        // And how wide a tab is *drawn* in them, which is about
                        // reading the file rather than about what goes into it:
                        // this one answers whatever the file already holds.
                        for width in std::iter::once(None).chain(OFFERED_WIDTHS.map(Some)) {
                            let caption = match width {
                                Some(width) => format!("Tab Width: {width}"),
                                None => "Tab Width: Automatic".to_string(),
                            };
                            run(
                                ui,
                                Mark::Radio(says_width == width.map(|width| width as u64)),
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
                                run(ui, mark, crate::user::settings::AutoEdits::caption(setting), command);
                            }
                        }
                        // With what a save does, the last of the groups above.
                        let format = Command::ToggleSyntaxFormat { syntax: Some(syntax.to_string()) };
                        let mark = Mark::Check(format.checked(state).unwrap_or(false));
                        run(ui, mark, "Format on Save", format);
                        ui.separator();
                        // The same question one subject over: the prose checker
                        // keeps its own list of the syntaxes it reads, and this
                        // is that list asked about the language named above.
                        let checked = Command::ToggleSyntaxChecked;
                        let mark = Mark::Check(checked.checked(state).unwrap_or(false));
                        run(ui, mark, "Check Prose", checked);
                        let wrap = Command::ToggleSyntaxWrap { syntax: Some(syntax.to_string()) };
                        let mark = Mark::Check(wrap.checked(state).unwrap_or(false));
                        run(ui, mark, "Wrap Lines", wrap);
                        let headers = Command::ToggleSyntaxStickyHeaders { syntax: Some(syntax.to_string()) };
                        let mark = Mark::Check(headers.checked(state).unwrap_or(false));
                        run(ui, mark, "Sticky Headers", headers);
                    });
                }
            });
        });
    actions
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

/// The view the line speaks of: the one with the keyboard where that shows this
/// document, and otherwise the tab in front, whatever popup is over it.
fn view_shown(state: &AppState, doc: &Document) -> Option<crate::state::tab::TabId> {
    let is_of_it = |view: &crate::state::tab::TabId| state.doc_of(*view).is_some_and(|on| std::ptr::eq(on, doc));
    state.focus().filter(is_of_it).or(state.active_tab_id())
}

/// What the language server has complained about in this file, and the way to
/// ask it about the whole project.
fn problems(
    state: &AppState,
    ui: &mut egui::Ui,
    doc: &Document,
) -> Vec<Action> {
    let mut actions = Vec::new();
    let theme = state.theme();

    // Nothing here says the highlighter is behind. It is behind for the frame
    // or two after every keystroke, which is a word that flashes on and off as
    // fast as somebody types and says nothing they can act on — and the text
    // it is about is on screen, coloured, the whole time. A signal nobody can
    // read is not an honest one.

    // Last of the marks: what is wrong here, then everywhere. Only when asked,
    // since it is the one thing here that costs what the project is.
    if let Some(view) = view_shown(state, doc)
        && let Some(running) = state.checks_project(view)
    {
        let hint = match running {
            true => "checking the whole project: click to stop",
            false => "click to check every file of this project for problems, open or not",
        };
        let response = item(state, ui, Look::Link, Some(super::icon::CHECK_PROJECT), "", theme.text_dim);
        super::tooltip::on(state, &response, hint);
        if response.clicked() {
            actions.extend(Command::CheckProject.to_action_for(state, &Target::Char { view, pos: 0 }));
        }
    }

    // Counted when the server answered, not here. Nothing until it has said
    // something about this file, and then a dim mark for none: "no errors" is news.
    if let Some(items) = doc.diagnostics.get() {
        // Each count is the way to the thing it counts: a click goes to the
        // next one, round and round. It resolves the command rather than the
        // action, so the chord, the palette and this are one path.
        for (severity, none, some) in [
            (Severity::Info, "no notices in this file", "notices in this file: click to go to the next one"),
            (Severity::Warning, "no warnings in this file", "warnings in this file: click to go to the next one"),
            (Severity::Error, "no errors in this file", "errors in this file: click to go to the next one"),
        ] {
            let n = items.count(severity);
            // Most files have no notices for want of a server that gives any.
            if n == 0 && severity == Severity::Info {
                continue;
            }
            let (said, color, hint) = match n {
                0 => (String::new(), theme.text_dim, none),
                _ => (n.to_string(), theme.severity(severity), some),
            };
            let response = item(state, ui, Look::Link, Some(super::icon::severity(severity)), &said, color);
            super::tooltip::on(state, &response, hint);
            if response.clicked() {
                actions.push(Action::RunCommand(Command::NextDiagnostic { severity: Some(severity), back: false }));
            }
        }
    }

    actions
}

/// A thing this file misses, and the click that installs it.
fn install_button(state: &AppState, ui: &mut egui::Ui, caption: &str, hint: &str) -> bool {
    let response = item(state, ui, Look::Button, Some(super::icon::DOWNLOAD), caption, state.theme().accent);
    super::tooltip::on(state, &response, hint);
    response.clicked()
}

/// The offer of LanguageTool over a file it would check.
fn prose_checker(state: &AppState, ui: &mut egui::Ui, doc: &Document) -> Option<Action> {
    let hint = "spelling and grammar are not checked: click to download LanguageTool and the Java it runs on, some 300 MB (turning Language Tool off takes this away)";
    let clicked = state.wants_language_tool(doc) && install_button(state, ui, "install LanguageTool", hint);
    clicked.then_some(Action::RunCommand(Command::InstallLanguageTool))
}

/// What the language server is doing, when that is something to act on.
fn server(state: &AppState, ui: &mut egui::Ui, doc: &Document) -> Vec<Action> {
    let mut actions = Vec::new();
    let theme = state.theme();
    // A fact on the line that runs a command when clicked, drawn like the
    // counts beside it. Its words may be a server's, so they are made one line.
    let mut link = |text: String, hint: &str, command: Command| {
        let response = item(state, ui, Look::Link, None, &text, theme.text_dim);
        super::tooltip::on(state, &response, hint);
        response.clicked().then_some(Action::RunCommand(command))
    };
    let Some((_, status)) = state.doc_server(doc) else { return actions };
    // A missing server is the one status you can do something about, and since
    // the sidebar no longer carries a list of servers this is the only place
    // that offers it: not a dim fact you may click, but a button naming what
    // it installs, in the colour the rest of the line uses for "there is
    // something here". Pressing it is the yes: nothing is asked again.
    //
    // Only `NotInstalled`, which is the server having been looked for and not
    // found. `NotConfigured` is also what a language reads as before the
    // worker has said anything about it, and a button that appears for a frame
    // on a file that does have a server would be the line lying about the file
    // in front of the user.
    match status {
        // Under way, it is in the progress list like any other work.
        LspStatus::NotInstalled { .. } if state.installing(doc.language) => {}
        LspStatus::NotInstalled { tried, offer } => {
            // The one that would be installed, which need not be the first that
            // was tried; none can be, and the tab that opens says so. And the
            // word "lsp" after it — "install marksman" says nothing about what
            // marksman is, and this is the one place the user meets the name.
            let ours = crate::workers::lsp::installable(doc.language).find(|known| offer.as_deref() == Some(known.command));
            let (name, hint) = match ours {
                Some(known) => (known.command, format!("no language server for this file: click to install this one ({})", known.hint)),
                None => (tried.split(',').next().unwrap_or(&tried).trim(), "no language server for this file: click to see how to get one".into()),
            };
            if install_button(state, ui, &format!("install {name} lsp"), &hint) {
                let target = view_shown(state, doc).map_or(Target::None, |view| Target::Char { view, pos: 0 });
                actions.extend(Command::InstallLanguageServer.to_action_for(state, &target));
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
        // plain text, or one turned off in `lsp.json`. Neither is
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
            crate::ui::icon::install(&ctx, &Default::default(), &[]);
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
                assert!(!matches!(shape.shape, egui::Shape::LineSegment { .. }), "a line between two items");
                let egui::Shape::Text(text) = shape.shape else { continue };
                let icon = [crate::ui::icon::BRANCH, crate::ui::icon::PROGRESS_REST].contains(&text.galley.text());
                let middle = match icon {
                    true => text.pos.y + text.galley.mesh_bounds.center().y,
                    false => text.pos.y + text.galley.size().y * 0.5 - drop,
                };
                let off = (middle - bar.center().y) * scale;
                assert!(off.abs() < 1.01, "{:?} at {scale} is {off} pixels off", text.galley.text());
                edges = egui::Rangef::new(edges.min.min(text.pos.x), edges.max.max(text.pos.x + text.galley.size().x));
                said.push((text.pos.x, text.galley.text().to_owned()));
            }
            assert!(["Saved", "master"].iter().all(|word| said.iter().any(|(_, text)| text == word)), "{said:?}");
            said.sort_by(|a, b| a.0.total_cmp(&b.0));
            let branch = said.iter().position(|(_, text)| text == "master").unwrap();
            let next = &said[branch + 1].1;
            assert!(next.starts_with("Spaces") || next.starts_with("Tab Width"), "the branch is before {next:?}");
            let (left, right) = (edges.min - bar.left(), bar.right() - edges.max);
            assert!((left - right).abs() * scale < 1.01, "at {scale}: {left} before, {right} after");
        }
    }

    /// Going from a number of one digit to one of four moves nothing, and what
    /// is read, and copied, has no more characters for it. Nor does the size in
    /// another unit.
    #[test]
    fn numbers_grow_into_room_kept_for_them() {
        use crate::state::action::Action;
        let (w, _rx) = crate::workers::Workers::new();
        let ctx = egui::Context::default();
        crate::ui::icon::install(&ctx, &Default::default(), &[]);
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
        let small = shown("", 0);
        let text = format!("{}\n", "x".repeat(150)).repeat(1200);
        let large = shown(&text, 1110 * 151 + 122);
        assert_eq!((small[0].0.as_str(), large[0].0.as_str()), ("Ln 1, Col 1", "Ln 1111, Col 123"));
        assert_eq!(small.len(), large.len());
        for (small, large) in small.iter().zip(&large) {
            assert!((small.1 - large.1).abs() < 0.6, "{small:?} went to {large:?}");
        }
    }

    /// A file its server has spoken about has a mark for its errors and one for its
    /// warnings, with how many where there are any, and for notices only then.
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
        crate::ui::icon::install(&ctx, &Default::default(), &[]);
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
                .map(|pair| (pair[0].clone(), pair[1].chars().filter(char::is_ascii_digit).collect()))
                .collect()
        };
        let pair = |icon: &str, n: &str| (icon.to_string(), n.to_string());
        let _ = said(&state);
        assert!(counts(&said(&state)).is_empty(), "nothing before a server has spoken");
        let version = state.docs[doc].version;
        state.docs[doc].diagnostics.accept(version, Vec::new().into());
        assert_eq!(counts(&said(&state)), [pair(WARNING, ""), pair(ERROR, "")]);
        let at = |severity| Diagnostic {
            by: Default::default(),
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
        assert_eq!(counts(&said(&state)), [pair(INFO, "2"), pair(WARNING, ""), pair(ERROR, "1")]);
    }

    /// LanguageTool is offered over a file it would check, while there is none
    /// and nobody is installing it, and a click on the offer installs it.
    #[test]
    fn languagetool_is_offered_over_prose() {
        use crate::state::action::Action;
        use crate::state::shelf::Job;
        use crate::user::language_tool::LanguageTool;
        use egui::{Event, Modifiers, PointerButton};
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = crate::state::AppState::default();
        state.apply(Action::NewFile, &w);
        let doc = state.view(state.active_tab_id().unwrap()).unwrap().doc;
        let ctx = egui::Context::default();
        crate::ui::icon::install(&ctx, &Default::default(), &[]);
        let frame = |state: &crate::state::AppState, events: Vec<Event>| {
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 30.0));
            let raw = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
            let mut actions = Vec::new();
            let out = crate::testing::frame(&ctx, raw, |ui| actions = super::ui(state, ui));
            let at = out.shapes.into_iter().find_map(|shape| match shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "install LanguageTool" => Some(text.pos + text.galley.size() * 0.5),
                _ => None,
            });
            (at, actions)
        };
        let offered = |state: &crate::state::AppState| {
            frame(state, vec![]);
            frame(state, vec![]).0
        };
        state.docs[doc].syntax = Some("Markdown".into());
        assert!(offered(&state).is_none(), "before it was looked for");
        state.apply(Action::LanguageToolMissing(true), &w);
        let at = offered(&state).expect("an offer");
        let mut clicked = Vec::new();
        for pressed in [true, false] {
            let button = Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            clicked.extend(frame(&state, vec![Event::PointerMoved(at), button]).1);
        }
        assert!(matches!(clicked[..], [Action::RunCommand(super::Command::InstallLanguageTool)]));

        for other in [Some("Rust"), None] {
            state.docs[doc].syntax = other.map(Into::into);
            assert!(offered(&state).is_none(), "over {other:?}");
        }
        state.docs[doc].syntax = Some("Markdown".into());
        state.running_jobs.insert(Job::LanguageTool);
        assert!(offered(&state).is_none(), "while it is installed");
        state.running_jobs.clear();
        for change in [|c: &mut LanguageTool| c.enabled = false, |c: &mut LanguageTool| c.server = "http://localhost:1".into()] {
            let was = state.language_tool.clone();
            change(std::sync::Arc::make_mut(&mut state.language_tool));
            assert!(offered(&state).is_none(), "it is off, or another is asked");
            state.language_tool = was;
        }
        assert!(offered(&state).is_some());
        state.apply(Action::LanguageToolMissing(false), &w);
        assert!(offered(&state).is_none(), "once there is one");
    }

    /// Long words are cropped to the room there is, with the whole of them in
    /// a tooltip: nothing is over anything else or squeezed out of the line.
    #[test]
    fn nothing_on_the_line_hides_anything() {
        use crate::state::action::Action;
        use crate::workers::lsp::LspStatus;
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = crate::state::AppState::default();
        state.apply(Action::NewFile, &w);
        let doc = state.view(state.active_tab_id().unwrap()).unwrap().doc;
        let long = "something went wrong while nobody was looking at it ".repeat(12);
        state.docs[doc].syntax = Some("Markdown".into());
        state.docs[doc].language = crate::syntax::Language::Markdown;
        state.docs[doc].git_branch = Some("a-branch-with-a-name-somebody-thought-about".into());
        state.apply(Action::LanguageToolMissing(true), &w);
        state.apply(Action::Status(long.clone()), &w);
        let by = state.servers_of(&state.docs[doc]).remove(0);
        state.apply(Action::LspStatusChanged { by, status: LspStatus::Failed(long.clone()) }, &w);
        let ctx = egui::Context::default();
        crate::ui::icon::install(&ctx, &Default::default(), &[]);
        ctx.all_styles_mut(|style| {
            style.interaction.tooltip_delay = 0.0;
            style.interaction.show_tooltips_only_when_still = false;
        });
        for width in [1900.0, 1400.0, 1000.0, 800.0, 600.0] {
            let frame = |events: Vec<egui::Event>| -> Vec<(egui::Rect, bool, String)> {
                let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 600.0));
                let raw = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
                let out = crate::testing::frame(&ctx, raw, |ui| {
                    egui::Panel::bottom("bar").exact_size(30.0).show(ui, |ui| super::ui(&state, ui));
                });
                let words = out.shapes.into_iter().filter_map(|shape| match shape.shape {
                    egui::Shape::Text(text) => {
                        let rect = egui::Rect::from_min_size(text.pos, text.galley.size());
                        Some((rect, text.galley.elided, text.galley.text().to_owned()))
                    }
                    _ => None,
                });
                words.collect()
            };
            frame(vec![egui::Event::PointerGone]);
            frame(vec![]);
            let mut line = frame(vec![]);
            line.retain(|(rect, _, _)| rect.top() > 560.0);
            line.sort_by(|a, b| a.0.left().total_cmp(&b.0.left()));
            assert!(line[0].0.left() >= 0.0 && line.last().unwrap().0.right() <= width, "at {width}: {line:?}");
            for pair in line.windows(2) {
                assert!(pair[0].0.right() <= pair[1].0.left(), "at {width}: {pair:?}");
            }
            for words in [long.as_str(), &format!("LSP: failed: {long}"), "install LanguageTool", "Markdown", "Ln 1, Col 1"] {
                let (rect, cropped, _) = line.iter().find(|(_, _, text)| text == words).unwrap_or_else(|| panic!("no {words} at {width}: {line:?}"));
                assert!(rect.width() > 20.0, "at {width} there is nothing to read of {words}");
                assert!(*cropped || words.len() < 100);
                if *cropped {
                    // Whatever tooltip was up goes first.
                    frame(vec![egui::Event::PointerGone]);
                    frame(vec![]);
                    frame(vec![egui::Event::PointerMoved(rect.center())]);
                    frame(vec![]);
                    let shown = frame(vec![]);
                    assert!(shown.iter().any(|(rect, cropped, text)| text == words && !cropped && rect.bottom() < 575.0), "at {width}, over {words}: {:?}", shown.iter().filter(|(rect, ..)| rect.bottom() < 575.0).collect::<Vec<_>>());
                }
            }
        }
    }

    /// A right click anywhere on the line opens its menu above it, with Copy last
    /// and only over words, and what is unticked there goes from the line and comes back.
    #[test]
    fn the_line_shows_what_its_menu_says() {
        use crate::keymap::command::{Command, Target};
        use crate::state::action::Action;
        use crate::user::menus::{self, MenuId};
        use crate::user::settings::StatusItem;
        use egui::{Event, Modifiers, PointerButton, Pos2};
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = crate::state::AppState::default();
        state.menus.status = menus::parse(MenuId::Status.default_json(), "test", &mut Vec::new()).unwrap();
        state.apply(Action::NewFile, &w);
        let doc = state.view(state.active_tab_id().unwrap()).unwrap().doc;
        state.docs[doc].git_branch = Some("master".into());
        let ctx = egui::Context::default();
        crate::ui::icon::install(&ctx, &Default::default(), &[]);
        let bar = egui::Rect::from_min_size(Pos2::new(0.0, 570.0), egui::vec2(1200.0, 30.0));
        let frame = |state: &crate::state::AppState, events: Vec<Event>| -> Vec<(String, Pos2)> {
            let screen = egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(1200.0, 600.0));
            let raw = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
            let out = crate::testing::frame(&ctx, raw, |ui| {
                egui::Panel::bottom("bar")
                    .exact_size(bar.height())
                    .frame(egui::Frame::NONE.inner_margin(state.theme().metrics.statusbar_padding.margin()))
                    .show(ui, |ui| super::ui(state, ui));
                crate::ui::words::menu(state, ui, &mut Vec::new());
            });
            let words = out.shapes.into_iter().filter_map(|shape| match shape.shape {
                egui::Shape::Text(text) => Some((text.galley.text().to_owned(), text.pos + text.galley.size() * 0.5)),
                _ => None,
            });
            words.collect()
        };
        let has = |said: &[(String, Pos2)], word: &str| said.iter().any(|(text, _)| text == word);
        frame(&state, vec![]);
        let line = frame(&state, vec![]);
        let at = |word: &str| line.iter().find(|(text, _)| text == word).unwrap_or_else(|| panic!("no {word} in {line:?}")).1;
        let bare = Pos2::new(600.0, bar.center().y);
        for (pos, words) in [(at("Ln 1, Col 1"), true), (at("master"), true), (bare, false), (at(crate::ui::icon::PROGRESS_REST), false)] {
            for pressed in [true, false] {
                let button = Event::PointerButton { pos, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE };
                frame(&state, vec![Event::PointerMoved(pos), button]);
            }
            frame(&state, vec![]);
            let menu = frame(&state, vec![]);
            assert!(has(&menu, "Column Number"), "no menu at {pos:?}: {menu:?}");
            assert_eq!(has(&menu, "Copy"), words, "at {pos:?}");
            let rows: Vec<_> = menu.iter().filter(|(text, _)| text == "Copy" || StatusItem::ALL.iter().any(|item| item.caption() == text)).collect();
            assert!(rows.iter().all(|(_, at)| at.y < bar.top()), "over the line at {pos:?}: {rows:?}");
            let last = rows.iter().max_by(|a, b| a.1.y.total_cmp(&b.1.y)).unwrap();
            assert_eq!(last.0, if words { "Copy" } else { "Syntax" });
            // It stands on the line, not somewhere above it.
            assert!(bar.top() - last.1.y < 30.0, "{last:?}");
        }

        let flip = |state: &mut crate::state::AppState, item: StatusItem| {
            let action = Command::ToggleStatusItem(item).to_action_for(state, &Target::None).unwrap();
            state.apply(action, &w);
        };
        for item in StatusItem::ALL {
            flip(&mut state, *item);
            assert!(!item.shown(state.settings()), "{item:?}");
            let others = StatusItem::ALL.iter().filter(|other| *other != item);
            assert!(others.into_iter().all(|other| other.shown(state.settings())), "{item:?} took another with it");
            flip(&mut state, *item);
            assert!(item.shown(state.settings()), "{item:?}");
        }
        flip(&mut state, StatusItem::ColumnNumber);
        flip(&mut state, StatusItem::Branch);
        let line = frame(&state, vec![]);
        assert!(has(&line, "Ln 1") && !has(&line, "master"), "{line:?}");
        // With nothing left there is still a line to right-click.
        for item in StatusItem::ALL.iter().filter(|item| item.shown(state.settings())).collect::<Vec<_>>() {
            flip(&mut state, *item);
        }
        let line = frame(&state, vec![]);
        assert!(!has(&line, "Ln 1") && !has(&line, crate::ui::icon::PROGRESS_REST), "{line:?}");
    }

    /// Over a picture the menu has what a picture has, and so has the line.
    #[test]
    fn a_picture_has_items_of_its_own() {
        use crate::keymap::command::{Command, Target};
        use crate::state::action::Action;
        use crate::state::menu::Offer;
        use crate::user::settings::StatusItem;
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = crate::state::AppState::default();
        state.apply(Action::NewFile, &w);
        let offered = |state: &crate::state::AppState| -> Vec<StatusItem> {
            let is_there = |item: &&StatusItem| state.offers(&Command::ToggleStatusItem(**item).to_action_for(state, &Target::None).unwrap(), None) == Offer::Yes;
            StatusItem::ALL.iter().filter(is_there).copied().collect()
        };
        assert!(offered(&state).contains(&StatusItem::Syntax) && !offered(&state).contains(&StatusItem::PictureZoom));

        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        let shown = std::cell::RefCell::new(crate::workers::pictures::Shown::Pixels(egui::ColorImage::filled([1, 1], egui::Color32::RED)));
        state.docs[doc].picture = Some(Box::new(crate::workers::pictures::Picture { width: 3000, height: 100, format: "PNG", bytes: 2048, is_clear: false, shown }));
        use StatusItem::{FileSize, Messages, PictureDimensions, PictureType, PictureZoom, Progress};
        assert_eq!(offered(&state), [FileSize, Messages, Progress, PictureDimensions, PictureZoom, PictureType]);

        let ctx = egui::Context::default();
        crate::ui::icon::install(&ctx, &Default::default(), &[]);
        let line = |state: &crate::state::AppState| -> Vec<String> {
            let mut said = Vec::new();
            // The page is drawn after the line, which says it a frame later.
            for _ in 0..2 {
                let raw = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1500.0, 600.0))), ..Default::default() };
                let out = crate::testing::frame(&ctx, raw, |ui| {
                    egui::Panel::bottom("bar").exact_size(30.0).show(ui, |ui| super::ui(state, ui));
                    crate::tabs::TabContent::ui(&crate::tabs::picture::PictureTab, &crate::ui::Ctx { state, tab: Some(tab), is_active_tab: true }, ui);
                });
                said = out.shapes.into_iter().filter_map(|shape| match shape.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                }).collect();
            }
            said
        };
        let zoom = |said: &[String]| -> f32 { said.iter().find_map(|word| word.strip_suffix('%')?.parse().ok()).unwrap_or_else(|| panic!("no zoom in {said:?}")) };
        let said = line(&state);
        for word in ["3000 × 100", "PNG", "2.0 KB"] {
            assert!(said.iter().any(|text| text == word), "no {word} in {said:?}");
        }
        // It is twice as wide as the tab, about.
        assert!((45.0..=50.0).contains(&zoom(&said)), "{said:?}");
        state.apply(Command::ZoomPicture(2.0).to_action(&state).unwrap(), &w);
        assert!((65.0..=72.0).contains(&zoom(&line(&state))));
        for item in [PictureDimensions, PictureZoom, PictureType, FileSize] {
            state.apply(Command::ToggleStatusItem(item).to_action(&state).unwrap(), &w);
        }
        let said = line(&state);
        assert!(!said.iter().any(|text| text.contains('%') || text.contains('×') || text == "PNG" || text.contains("KB")), "{said:?}");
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
