//! What the prose checker said about one word, and what can be done about it.
//!
//! The four answers to a squiggle — take the suggestion, accept the word,
//! never run that rule, stop checking that kind of text — used to sit at the
//! top of the editor's context menu, which meant the menu you open to copy a
//! line had four spelling entries in it and the complaint itself was nowhere:
//! a menu row is a caption, and "Possible spelling mistake found" is a
//! sentence. So they are here instead, in a box that opens where the mark is
//! and says what the mark is about.
//!
//! It is not a [`crate::state::popup::Popup`], because a popup is a *view* —
//! a rope, carets, the editor widget — and this is three rows of text and some
//! buttons. Nothing here takes the keyboard: the caret stays where it was, and
//! Escape (`close_popup`, which answers the report first) puts it away.
//!
//! Cost is one correction: the rows it draws are the complaint, and the
//! buttons are at most three suggestions of the eight the worker kept.

use egui::{Pos2, Rect, Vec2};

use crate::state::action::Action;
use crate::state::document::Correction;
use crate::state::popup::Report;
use crate::state::AppState;

/// How many of the server's suggestions are offered. It answers a misspelling
/// with forty, ranked; past the third they are guesses about what you meant
/// rather than answers, and a box of forty buttons is not a box you read.
pub const SUGGESTIONS: usize = 3;

/// Draw the report.
///
/// Two ways of placing it, because there are two ways of asking. A chord asks
/// about the caret, and the box hangs under the mark like any other popup. The
/// *pointer* asks by stopping on the mark, and then the box is placed around
/// the pointer instead: the first suggestion ends up centred just above it, so
/// the thing you are most likely to want is where your hand already is.
///
/// That needs a measurement — where inside the box that button lands, which
/// depends on how long the server's sentence is and how it wrapped. So the
/// first frame of a pointer-opened report is laid out and *not shown*
/// (`set_opacity(0.0)`), the button's offset is remembered under the mark it
/// belongs to, and every frame after that is placed with it. One invisible
/// frame beats a box that appears in the wrong place and jumps.
pub fn show(
    state: &AppState,
    ui: &egui::Ui,
    report: &Report,
    correction: &Correction,
    anchor: Pos2,
) -> Vec<Action> {
    let mut actions: Vec<Action> = Vec::new();
    let theme = state.theme();
    let metrics = &theme.metrics;
    let (view, at) = (report.view, report.at);

    // As wide as what is in it, and no wider: `report_width` is the ceiling the
    // server's sentence wraps at rather than the width the box always opens at,
    // because a two-word complaint set across a fixed 320 points is two words
    // and a hand's breadth of empty chrome. The rows that cannot wrap — the
    // buttons — may push past that ceiling, and nothing may push past the
    // screen.
    let screen = ui.ctx().content_rect();
    let padding = metrics.report_padding.horizontal();
    let width = content_width(ui, state, correction, metrics.report_width - padding)
        .min(screen.width() - 8.0 - padding);
    // What the box occupies, which is what it is placed by.
    let outer = width + padding;
    let pointer = report.pointer.map(|(x, y)| Pos2::new(x, y));
    // Where the first suggestion sat inside the box last time this very mark
    // was drawn. One slot rather than one per mark: only one report is up at a
    // time, and a table keyed by every word ever hovered would grow for the
    // life of the session. A measurement of some *other* mark is no
    // measurement at all — the box is as tall as the sentence in it — so it is
    // remembered with what it was measured from.
    let aim_id = egui::Id::new("report_aim");
    let aim: Option<Vec2> = ui
        .ctx()
        .data(|d| d.get_temp::<(crate::state::tab::TabId, usize, Vec2)>(aim_id))
        .filter(|(measured, mark, _)| *measured == view && *mark == at)
        .map(|(_, _, aim)| aim);
    let mut pos = match (pointer, aim) {
        (Some(p), Some(aim)) => {
            // Above the pointer where there is room for it, and below when
            // there is not: pushed back down by `constrain_to` it would end up
            // under the cursor again, which is the one place it must not be.
            let above = Pos2::new(p.x - aim.x, p.y - metrics.aim_gap - aim.y);
            match above.y >= screen.top() {
                true => above,
                false => Pos2::new(above.x, p.y + metrics.aim_gap),
            }
        }
        // Laid out to be measured, not to be looked at.
        (Some(p), None) => Pos2::new(p.x - outer * 0.5, p.y),
        (None, _) => anchor,
    };
    let measuring = pointer.is_some() && aim.is_none();
    pos.x = pos.x.min(screen.right() - outer - 4.0).max(screen.left());
    // Below the word, or above it when there is more room up there — the same
    // flip a popup does, decided against a guess at the height, because the
    // real one is not known until the rows have been laid out. Only for the
    // box that hangs under a mark: a pointer-placed one is already where the
    // measurement says it goes.
    let guess = state.note_font_size() * 9.0;
    if pointer.is_none()
        && screen.bottom() - pos.y < guess
        && pos.y - screen.top() > screen.bottom() - pos.y
    {
        pos.y = (pos.y - state.note_font_size() - guess).max(screen.top());
    }

    let mut first_button: Option<Rect> = None;
    let response = egui::Area::new(egui::Id::new(("report", view, at)))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .constrain_to(screen)
        .show(ui.ctx(), |ui| {
            egui::Frame::NONE
                .fill(theme.chrome)
                .stroke(egui::Stroke::new(metrics.border, theme.border))
                .corner_radius(metrics.rounding(metrics.popup_rounding))
                .inner_margin(metrics.report_padding)
                .shadow(egui::epaint::Shadow {
                    offset: [0, 2],
                    blur: 12,
                    spread: 0,
                    color: egui::Color32::from_black_alpha(96),
                })
                .show(ui, |ui| {
                    ui.set_width(width);
                    if measuring {
                        ui.set_opacity(0.0);
                    }
                    first_button =
                        rows(state, ui, view, at, correction, &report.scopes, &mut actions);
                });
        })
        .response;

    // What the invisible frame was for: where that button ended up, measured
    // from where the box actually was — `constrain_to` may have moved it off
    // the corner it was asked for. A report with nothing to suggest aims by
    // its own bottom-left instead, so it still sits above the pointer.
    if measuring {
        let corner = response.rect.min;
        // Across: the middle of the button, so it sits square over the
        // pointer. Down: its *lower* edge, so the gap above the pointer is the
        // gap that was asked for rather than half a button less.
        let aim = match first_button {
            Some(button) => Vec2::new(button.center().x - corner.x, button.max.y - corner.y),
            None => Vec2::new(metrics.aim_gap * 2.0, response.rect.height()),
        };
        ui.ctx().data_mut(|d| d.insert_temp(aim_id, (view, at, aim)));
        ui.ctx().request_repaint();
        // Nothing was on screen, so nothing was clicked out of and nothing in
        // it was pressed: this frame is a measurement, not an interaction.
        actions.clear();
        return actions;
    }

    // A click anywhere else is the user going back to what they were doing.
    // Not a press *inside* it — the buttons are in there — and not the click
    // that opened it, which egui reports on the frame the area first exists.
    //
    // "Inside" includes the scope menu, which hangs *outside* the box by the
    // nature of a menu: a press on one of its rows, on its scroll bar or on
    // the air between two of them is a press inside this report as far as the
    // user is concerned, and taking the box down under it would take the menu
    // with it. Its rect comes from the same area the menu was just drawn in,
    // this frame, under the id it is given below.
    let at_pointer = ui
        .ctx()
        .pointer_interact_pos()
        .unwrap_or(Pos2::new(f32::MIN, f32::MIN));
    let in_menu = ui
        .ctx()
        .memory(|m| m.area_rect(scopes_menu_id(view, at)))
        .is_some_and(|rect| rect.contains(at_pointer));
    let clicked_out = ui.ctx().input(|i| i.pointer.any_pressed())
        && !response.rect.contains(at_pointer)
        && !in_menu;
    if clicked_out {
        actions.push(Action::CloseReport);
    }
    actions
}

/// The rows, in the order they answer the question: what it is, what can be
/// done about it, why it is being said, and what to put there instead.
/// Answers with where the first suggestion's button landed, which is what the
/// box is aimed by when the pointer opened it.
fn rows(
    state: &AppState,
    ui: &mut egui::Ui,
    view: crate::state::tab::TabId,
    at: usize,
    correction: &Correction,
    scopes: &[String],
    actions: &mut Vec<Action>,
) -> Option<Rect> {
    let theme = state.theme();
    let gap = theme.metrics.report_gap;
    // The document's size, one remove back — not the chrome's. This box opens
    // *on* a word and is read in the same glance as the word, so it grows when
    // the code does; the tab bar and the status line do not, because they are
    // the application around the text rather than something said about it.
    // A fraction of it and not the whole, or a sentence about a spelling
    // mistake would be the largest text on screen.
    let size = state.note_font_size();

    // The title, with the language the server decided it was reading in
    // brackets after it. Worth the room: the language is detected sentence by
    // sentence, and a complaint that reads as nonsense is usually one made in
    // the wrong language about a word that is not in it.
    ui.label(
        egui::RichText::new(title(correction))
            .strong()
            .size(size)
            .color(theme.text),
    );

    // What kind of complaint it is, and what it is called — the mark's own
    // colour, so the row says the same thing the squiggle does. The rule id is
    // there because "Disable Rule" below is about *that* id, and a button that
    // silences something unnamed is a button nobody presses twice.
    ui.label(
        egui::RichText::new(what(correction)).size(size - 2.0).color(
            match correction.misspelling {
                true => theme.spelling,
                false => theme.grammar,
            },
        ),
    );

    ui.add_space(gap);
    ui.separator();
    ui.add_space(gap);

    // The three ways to never be asked this again, narrowest scope first: this
    // rule, this kind of text, this file. Each writes `language-tool.json`.
    // "Ignore" — the fourth, and the narrowest of all — is not here: it is the
    // answer you give about *this word*, so it sits with the suggestions
    // below, which are the other answers about this word.
    //
    // One row, never two. They are one answer to one question — "stop telling
    // me about this", at three widths — and wrapping the last of them onto a
    // line of its own said it was a different kind of thing. The box is made
    // wide enough for them (`content_width`) rather than the row being allowed
    // to wrap, so the widths of the captions are what decides it and not the
    // font the reader happens to be using.
    ui.horizontal(|ui| {
        let rule = button(ui, DISABLE[0], state);
        // Which rule, by the id that goes into `disabled_rules`. It is on the
        // row above as well, in among the category — but that row is what the
        // complaint *is*, and this is what the button is about to write down,
        // so it is said again where the hand is: a button that silences
        // something the user has to go and read off another line is a button
        // pressed by guess.
        crate::ui::tooltip::on(state, &rule, disabling(correction));
        if rule.clicked() {
            actions.push(Action::IgnoreRule { view, at });
        }
        // Said in words, because "scope" is the one of the three that does not
        // say what it is about: the word and the rule are on screen above, the
        // kind of text is not. So it does not write anything by itself — it
        // opens the stack at that character and lets the user say *which* of
        // it they mean, from the whole of it down to one term. What the
        // tooltip owes them before the click is the width of the answer: this
        // is text of this kind anywhere, not this word and not this file.
        let scope = button(ui, DISABLE[1], state);
        crate::ui::tooltip::on(
            state,
            &scope,
            "stop checking text of this kind, in this file and every other",
        );
        scopes_menu(state, &scope, view, at, scopes, actions);
        // And the widest of all: not this file, ever. Beside the others
        // because it is the same question — "stop telling me about this" —
        // asked about the thing the user is actually looking at.
        let file = button(ui, DISABLE[2], state);
        crate::ui::tooltip::on(state, &file, "never check the prose in this file");
        if file.clicked() {
            actions.push(Action::ToggleFileChecked { view });
        }
    });

    ui.add_space(gap);
    ui.separator();
    ui.add_space(gap);

    // Why it is being said, in the server's own words — the one thing here that
    // wraps, because it is a sentence and a sentence is what a menu could never
    // hold. It wraps at `report_width` and the box is only that wide when the
    // sentence is long enough to reach it.
    // Selectable, and with the widget's own menu on it: the server's sentence
    // is the one thing in the box worth taking away — into a search, or into a
    // message to whoever wrote the rule — and everything else here is a button
    // that already says what it does.
    let sentence = message(correction);
    let said = ui.add(
        egui::Label::new(
            egui::RichText::new(&sentence)
                .size(size)
                .color(theme.text_dim),
        )
        .selectable(true)
        // The drag is what takes part of it; clicks alone would trade the
        // finer gesture for the coarser one, exactly as in a tooltip.
        .sense(egui::Sense::click_and_drag()),
    );
    crate::ui::context_menu::attach(
        state,
        &said,
        crate::user::menus::MenuId::Widget,
        crate::keymap::command::Target::Text(sentence),
        actions,
    );

    // And what to put there instead, with "Ignore" straight after the last of
    // them: leaving the word alone is the last of the answers about this word,
    // so it stands at the end of them rather than across the box at the right
    // edge, where it read as a fourth thing of some other kind. They are one
    // run of answers, read left to right, and the run stops where it stops.
    let offered = correction.replacements.len().min(SUGGESTIONS);
    let mut first: Option<Rect> = None;
    ui.add_space(gap);
    ui.scope(|ui| {
        // One height for the whole row, told to the layout as well as to the
        // buttons. Every one of them is an answer about this word, so they are
        // one row of one kind of thing — and egui centres a widget inside the
        // height it believes a row to be (`interact_size.y`), each nested
        // layout deciding that for itself. A row built of two sizes of button
        // in nested layouts is a row where the sizes differ *and* nothing sits
        // on the same line as anything. With one font, one minimum size and
        // that size given to the layout, centring is the identity and the row
        // cannot come out crooked.
        let height = ui.ctx().fonts_mut(|f| f.row_height(&egui::FontId::proportional(size)))
            + ui.spacing().button_padding.y * 2.0;
        ui.spacing_mut().interact_size.y = height;
        // And it never wraps, like the row of three above it: the box is made
        // wide enough for these captions (`content_width` measures them, from
        // the same strings they are drawn from), so a suggestion that is a
        // phrase widens the box instead of dropping "Ignore" onto a line of its
        // own — where it would look like an answer to some other question.
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
        ui.horizontal(|ui| {
            for index in 0..offered {
                // Only the first is filled: they arrive ranked, and the top one
                // is the answer — a row of identically loud buttons makes the
                // reader choose between four things instead of taking the one
                // that is right.
                let button = answer(ui, &caption(correction, index), state, index == 0, height);
                if index == 0 {
                    first = Some(button.rect);
                }
                if button.clicked() {
                    actions.push(Action::ApplyCorrection { view, at, index });
                }
            }
            if answer(ui, IGNORE, state, false, height).clicked() {
                actions.push(Action::IgnoreWord { view, at });
            }
        });
    });
    first
}

/// The three sentences the box is made of, written where the box is measured
/// from them as well as drawn from them. A string built one way for the screen
/// and another way for the measurement is a box that is the wrong size for what
/// is in it, which is the whole of what `content_width` is for.
///
/// What the complaint is called, and what the server was reading it as.
fn title(correction: &Correction) -> String {
    let title = match correction.short.trim().is_empty() {
        false => correction.short.clone(),
        true => match correction.misspelling {
            true => "Spelling".to_string(),
            false => "Grammar".to_string(),
        },
    };
    match correction.language.trim().is_empty() {
        false => format!("{title} ({})", correction.language),
        true => title,
    }
}

/// Spelling or grammar, in the word the rest of the box uses for it.
fn kind(correction: &Correction) -> &'static str {
    match correction.misspelling {
        true => "spelling",
        false => "grammar",
    }
}

/// What kind of complaint it is, its category and the rule that made it.
fn what(correction: &Correction) -> String {
    let mut what = kind(correction).to_string();
    for part in [&correction.category, &correction.rule] {
        if !part.trim().is_empty() {
            what.push_str(" · ");
            what.push_str(part);
        }
    }
    what
}

/// Why it is being said, in the server's words, or in ours when it said
/// nothing.
fn message(correction: &Correction) -> String {
    match correction.message.trim().is_empty() {
        false => correction.message.clone(),
        true => format!("{}: {}", kind(correction), correction.text.trim()),
    }
}

/// What one suggestion's button says. Not always words — "remove the duplicate
/// space" arrives as a replacement of two spaces by one — so a suggestion with
/// nothing to show is named by what it does rather than drawn as an empty
/// button. Written once because the row is measured from the same strings it is
/// drawn from: a caption computed two ways is a row that overflows the box.
fn caption(correction: &Correction, index: usize) -> String {
    match correction.replacements[index].trim().is_empty() {
        false => correction.replacements[index].clone(),
        true => "remove".to_string(),
    }
}

/// The three "never again" buttons, in the order they are drawn: this rule,
/// this kind of text, this file. Named once, because the row is measured from
/// the same strings it is drawn from — a caption changed in one place and not
/// the other is a row that wraps again.
pub const DISABLE: [&str; 3] = ["Disable Rule", "Disable Scope", "Disable File"];

/// The fourth answer, which is about the word and so rides with the
/// suggestions instead.
pub const IGNORE: &str = "Ignore";

/// What "Disable Rule" is about to write down, for the tooltip on it. The id
/// is what goes into `disabled_rules` and what has to be deleted from it to
/// hear from the rule again, so it is the whole of what the tooltip has to
/// say; a server that named no rule gets a sentence saying so rather than a
/// button that promises something it cannot do.
fn disabling(correction: &Correction) -> String {
    match correction.rule.trim().is_empty() {
        false => format!(
            "never run {} again, in this file and every other",
            correction.rule.trim()
        ),
        true => "the server did not say which rule this was".to_string(),
    }
}

/// The area the scope menu is drawn in. Named here because two places need it:
/// the menu itself, and the click that would otherwise close the report out
/// from under it.
fn scopes_menu_id(view: crate::state::tab::TabId, at: usize) -> egui::Id {
    egui::Id::new(("report_scopes", view, at))
}

/// "Disable Scope", which asks *which* scope.
///
/// The stack at that character is several answers at once — `source.js`,
/// `meta.import.js`, `comment.line.double-slash.js` — and they are not the
/// same size: one silences every comment in every JavaScript file, another
/// only the text inside an import. The button used to pick for the user
/// ([`crate::syntax::sublime::prose_skip_term`]), which is a good guess and
/// still the second row here, but a guess written into their settings without
/// being shown to them. So the terms are on screen and the click is theirs.
///
/// In order of how much they silence, narrowest first:
///
/// - **the whole stack**, as a descendant selector — exactly this kind of text
///   in exactly this place, and nothing else;
/// - **the kind of text, without the language it happened to be in** — a doc
///   comment is a doc comment in C too;
/// - **one term of the stack**, innermost first, out to the file's own scope,
///   which is the whole language.
///
/// A term already in `skip_scopes` is a row that says so and does nothing:
/// adding it twice is not an answer, and a tick you can press is a promise of
/// an "off" that is not on offer here — `language-tool.json` is where one
/// comes back out.
fn scopes_menu(
    state: &AppState,
    button: &egui::Response,
    view: crate::state::tab::TabId,
    at: usize,
    scopes: &[String],
    actions: &mut Vec<Action>,
) {
    let mut picked: Option<String> = None;
    egui::Popup::menu(button)
        .id(scopes_menu_id(view, at))
        .show(|ui| {
            crate::ui::menu::scrolled(state, ui, |ui| {
                // The colourer is asked when the box opens, so by the time a
                // hand has reached this button the answer is nearly always
                // here. Nearly: say what is missing rather than draw an empty
                // menu, and the next click has it.
                if scopes.is_empty() {
                    crate::ui::menu::note(state, ui, "asking what this text is…");
                    return;
                }
                for (index, term) in choices(scopes).into_iter().enumerate() {
                    // The whole stack stands apart from the terms it is made
                    // of: it is one answer about this exact place, and they
                    // are answers about a kind of text wherever it turns up.
                    if index == 1 {
                        ui.separator();
                    }
                    if state.language_tool.skips_scope(&term) {
                        crate::ui::menu::note(state, ui, &format!("{term} — already skipped"));
                        continue;
                    }
                    if crate::ui::menu::item(state, ui, crate::ui::menu::Mark::None, &term).clicked()
                    {
                        ui.close();
                        picked = Some(term);
                    }
                }
            });
        });
    if let Some(term) = picked {
        actions.push(Action::SkipScopeTerm { term });
    }
}

/// The terms the menu offers, in the order it offers them, each once.
///
/// Built from the stack as it was read, so what is on screen is what is
/// written down. The stack is outermost first, and this reads it the other way
/// — the innermost scope is what the word actually *is*, and the file's own
/// scope, which silences the language, is the last thing anybody wants.
fn choices(scopes: &[String]) -> Vec<String> {
    let mut terms: Vec<String> = Vec::new();
    let mut add = |term: String| {
        if !term.trim().is_empty() && !terms.contains(&term) {
            terms.push(term);
        }
    };
    add(scopes.join(" "));
    if let Some(kind) = crate::syntax::sublime::prose_skip_term(scopes) {
        add(kind.to_string());
    }
    for scope in scopes.iter().rev() {
        add(scope.clone());
    }
    terms
}

/// How wide the box wants to be inside its frame: the widest row in it.
///
/// Every row is measured, not just the buttons, because the box is sized to
/// what is in it — a five-word complaint should not open the same box a
/// paragraph does, with the difference paid in blank chrome down the right
/// side. Five rows: the title, the rule, the two rows of buttons and the
/// server's sentence. A few strings and a font, run only while a report is
/// open, and proportional to nothing.
///
/// The rows of buttons cannot wrap and so are asked for whatever they need. The
/// sentence can, and is the only thing the `cap` — `report_width`, less the
/// frame's own padding — applies to: past that it wraps rather than widening
/// the box, because a line of prose set across half a screen is one nobody
/// reads to the end of.
fn content_width(ui: &egui::Ui, state: &AppState, correction: &Correction, cap: f32) -> f32 {
    let quiet = egui::FontId::proportional((state.note_font_size() - 2.0).max(1.0));
    let reading = egui::FontId::proportional(state.note_font_size());
    let padding = ui.spacing().button_padding.x * 2.0;
    let gap = ui.spacing().item_spacing.x;
    let offered = correction.replacements.len().min(SUGGESTIONS);
    ui.ctx().fonts_mut(|f| {
        let mut text = |font: &egui::FontId, s: &str| {
            s.chars().map(|c| f.glyph_width(font, c)).sum::<f32>()
        };
        // A button is its caption, the air a button puts around one, and the
        // gap to the next: one gap too many per row, taken off below.
        let never: f32 =
            DISABLE.iter().map(|c| text(&quiet, c) + padding + gap).sum::<f32>() - gap;
        let answers: f32 = (0..offered)
            .map(|index| text(&reading, &caption(correction, index)) + padding + gap)
            .sum::<f32>()
            + text(&reading, IGNORE)
            + padding;
        let said = text(&reading, &message(correction)).min(cap.max(0.0));
        never
            .max(answers)
            .max(text(&reading, &title(correction)))
            .max(text(&quiet, &what(correction)))
            .max(said)
    })
}

/// One of the "never again" buttons: quiet, because they are the answers you
/// give rarely.
fn button(ui: &mut egui::Ui, caption: &str, state: &AppState) -> egui::Response {
    ui.add(egui::Button::new(
        egui::RichText::new(caption)
            .size((state.note_font_size() - 2.0).max(1.0))
            .color(state.theme().text_dim),
    ))
}

/// One answer about this word: a suggestion, or "Ignore" at the end of them.
/// What the box is mostly for, so these are the things that look pressable.
/// Only the top-ranked suggestion is filled — the rest are the same button
/// without the colour, so the row has one answer in it and two alternatives
/// rather than three equal claims.
///
/// The same reading size and the same minimum height for every one of them,
/// "Ignore" included: they are a row of one kind of thing, and a row of buttons
/// that are not the same size is read as a row of buttons that do not do the
/// same kind of thing. `min_size` rather than trust in the captions being set
/// in the same font — a suggestion is the server's text and may be in another
/// script, whose glyphs are taller.
fn answer(
    ui: &mut egui::Ui,
    caption: &str,
    state: &AppState,
    primary: bool,
    height: f32,
) -> egui::Response {
    let button = egui::Button::new(
        egui::RichText::new(caption)
            .size(state.note_font_size())
            .color(state.theme().text),
    )
    .min_size(egui::vec2(0.0, height));
    ui.add(match primary {
        true => button.fill(state.theme().accent.gamma_multiply(0.55)),
        false => button,
    })
}

#[cfg(test)]
mod tests {
    use super::choices;

    /// What "Disable Scope" offers, in the order it offers it: the whole
    /// place first, then the kind of text with the language taken off, then
    /// the terms the stack is made of from the inside out — each of them once,
    /// however many ways it could be arrived at.
    #[test]
    fn the_menu_offers_the_stack_narrowest_first() {
        let stack: Vec<String> = ["source.js.embedded.html", "meta.import.js", "comment.line.double-slash.js"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            choices(&stack),
            vec![
                "source.js.embedded.html meta.import.js comment.line.double-slash.js",
                "comment.line.double-slash",
                "comment.line.double-slash.js",
                "meta.import.js",
                "source.js.embedded.html",
            ]
        );

        // A stack of one is one answer: the whole of it and the term are the
        // same string, and a menu does not offer the same thing twice.
        assert_eq!(choices(&["text.plain".to_string()]), vec!["text.plain"]);
    }
}
