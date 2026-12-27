//! The palette, drawn: a query, the rows that match it, and the picked one.
//!
//! It knows nothing about what a row is. Commands, colour schemes and whatever
//! is added next all arrive as `Row { caption, value }` and leave as the
//! `Action` the row resolves to — which is what keeps this one widget rather
//! than one per list. For the command palette that action is the very
//! `Command` a chord or a context menu entry would run, through the one
//! `to_action` that everything else goes through.
//!
//! Cost is the rows the palette was opened with — a fixed catalogue, or one
//! folder listing — scored against the query, of which at most a screenful are
//! drawn. Nothing here grows with the project, the document, or how long the
//! editor has been open.

use egui::{Id, Order, Pos2, Stroke, Vec2};

use crate::state::AppState;
use crate::state::action::Action;
use crate::keymap::command::Target;
use crate::state::palette::Value;

/// Draw the palette over this window, if it has one up.
///
/// `over` is the region it belongs to — the document area, below the tab bar
/// and beside the sidebar. The palette hangs from the top of it and is centred
/// across it, so it reads as having come out of the bar above rather than as
/// floating somewhere over the window.
pub fn ui(state: &AppState, ui: &egui::Ui, over: egui::Rect) -> Vec<Action> {
    let Some(palette) = state.win().palette.as_ref() else {
        return Vec::new();
    };
    let mut actions: Vec<Action> = Vec::new();
    let theme = state.theme();
    let metrics = &theme.metrics;
    let rows_shown = metrics.palette_rows;

    // Worked out where the rows and the query are set, not here: a frame draws
    // the list, it does not decide it (`Palette::matches`).
    let matches = palette.matches();
    let selected = palette.selected.min(matches.len().saturating_sub(1));

    // A palette that shows you the answer applies the row under the pick as
    // soon as it is landed on: a colour scheme is judged on the file being
    // read, never on its name. Only when it is not already what is on screen —
    // otherwise this is a scheme loaded and every window of highlights
    // recoloured, once a frame, for as long as the palette is up.
    if let Some(preview) = palette.preview.as_ref()
        && let Some((_, index)) = matches.get(selected)
        && let Value::Scheme(name) = &palette.rows()[*index].value
        && preview != name
    {
        actions.push(Action::PreviewColorScheme(name.clone()));
    }

    // How tall it stands: the rows it can show, never the rows it has. Worked
    // out here rather than left to the scroll area to shrink to its content,
    // because that shrinks to the content of the frame *before* — so a palette
    // that had been narrowed to two matches and was then repopulated (picking
    // Syntax Colours from it, say) stayed two rows tall, and stayed that way
    // until something else asked for a repaint. Deterministic beats a frame
    // behind.
    let shown = matches.len().min(rows_shown);
    let screen = ui.ctx().content_rect();
    let width = metrics.palette_width.min(screen.width() - 16.0).max(0.0);
    // Directly under the tab bar, centred on the text it is about: an offset
    // down the screen made it look dropped there at random, and the two edges
    // it lines up with are the ones already on screen.
    let pos = Pos2::new(over.center().x - width * 0.5, over.top());

    egui::Area::new(Id::unique(("palette", state.win().id.0)))
        .order(Order::Foreground)
        .fixed_pos(pos)
        .constrain_to(screen)
        // egui's fade is time spent looking for the row the palette opened on.
        .fade_in(false)
        .show(ui.ctx(), |ui| {
            egui::Frame::NONE
                .fill(theme.chrome)
                // The hairline every other piece of chrome is edged with. The
                // accent belongs to the row in force, and a box drawn in it as
                // well is the accent saying two things at once.
                .stroke(Stroke::new(metrics.border, theme.border))
                .corner_radius(metrics.rounding(metrics.palette_row_rounding))
                .inner_margin(metrics.palette_padding)
                .shadow(crate::ui::shadow(metrics))
                .show(ui, |ui| {
                    ui.set_min_width(width);
                    ui.set_max_width(width);
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                    let mut query = palette.query().to_string();
                    // The field is a row of the palette and is given a row's
                    // air: the padding the frame wears inside it, so a theme
                    // that opens the palette up opens the field with it, and
                    // nothing here is a number typed into a widget.
                    //
                    // And no ring around it. Every other field in the editor is
                    // one of several things that could have the keyboard, and
                    // the ring says which does; the palette has exactly one
                    // place to type and takes the keyboard the frame it opens,
                    // so a ring saying so is a line drawn round the whole
                    // widget to tell the user what they just pressed.
                    //
                    // While it is up it has the keyboard, from before the field
                    // reads its first frame: what follows the chord is its.
                    let field = Id::unique(("palette-field", state.win().id.0));
                    ui.memory_mut(|mem| mem.request_focus(field));
                    ui.scope(|ui| {
                            let visuals = ui.visuals_mut();
                            visuals.widgets.inactive.bg_stroke = Stroke::NONE;
                            visuals.widgets.hovered.bg_stroke = Stroke::NONE;
                            visuals.widgets.active.bg_stroke = Stroke::NONE;
                            crate::ui::caret::text_edit(
                                state,
                                ui,
                                egui::TextEdit::singleline(&mut query)
                                    .id(field)
                                    .desired_width(f32::INFINITY)
                                    .margin(metrics.palette_padding)
                                    .font(egui::FontId::proportional(state.ui_font_size()))
                                    .hint_text(palette.kind.hint()),
                            );
                        });
                    if query != palette.query() {
                        actions.push(Action::SetPaletteQuery(query));
                    }

                    ui.add_space(metrics.palette_padding.top);
                    // "Nothing by that name" is an answer about a list. A field
                    // that has no list has nothing to say when it is empty.
                    if matches.is_empty() && !palette.kind.takes_the_query() {
                        ui.label(
                            egui::RichText::new("nothing by that name")
                                .size(state.ui_font_size())
                                .color(theme.text_dim),
                        );
                    }
                    // The list scrolls, and it is `show_rows` that scrolls it:
                    // the bar says how much more there is and the wheel reaches
                    // it, while the rows actually built are the ones inside the
                    // viewport. A `ScrollArea` that laid out all forty matches
                    // to show twelve would be a list whose cost is the
                    // catalogue rather than the screen.
                    //
                    // The keyboard still leads. The pick moves with the arrows,
                    // and a pick that has moved off screen drags the viewport
                    // the shortest distance that shows it — but only on the
                    // frame it moved, so the wheel is free to look elsewhere
                    // without being yanked back.
                    let row_h = metrics.palette_row_height;
                    let pitch = row_h + ui.spacing().item_spacing.y;
                    let view_h = (shown as f32 * pitch - ui.spacing().item_spacing.y).max(0.0);
                    let content_h =
                        (matches.len() as f32 * pitch - ui.spacing().item_spacing.y).max(0.0);
                    let (at, drawn_for) =
                        (ui.scope_id().with("palette_scroll"), ui.scope_id().with("palette_pick"));
                    // Named rather than left to the running count of widgets
                    // above it: that count changes the moment "nothing by that
                    // name" is drawn, and a scroll area whose id moves is a
                    // scroll area that has forgotten where it was.
                    // Both ends of the height, because a ceiling alone is not
                    // one: a scroll area is no taller than the room its parent
                    // offers, and the room an `Area` offers is the size it was
                    // measured at *last* frame (`AreaState::rect`). So a
                    // palette narrowed to three matches offered three rows'
                    // worth of room, and the next list — thirty schemes — was
                    // cut to three and stayed there, since every frame after it
                    // was measuring the frame before. The floor makes the
                    // viewport what the matches say it is whatever the parent
                    // thinks, on the frame the list changes.
                    let mut area = egui::ScrollArea::vertical()
                        .id_salt("palette_rows")
                        .max_height(view_h)
                        .min_scrolled_height(view_h)
                        .auto_shrink([false, false]);
                    // The pick *and* the list it is a position in: a palette
                    // that repopulates opens on the row in force, which is the
                    // row nothing scrolled to when only the number was watched
                    // and the number happened to be the same.
                    let pick = (selected, matches.len());
                    // One just opened has moved from wherever the wheel left it.
                    let opened = !ui.memory(|mem| mem.areas().visible_last_frame(&ui.layer_id()));
                    // And whatever the wheel was still doing then is not for
                    // this list: only a wheel turned over it scrolls it.
                    let turned = ui.scope_id().with("palette_turned");
                    if opened {
                        ui.data_mut(|d| d.insert_temp(turned, false));
                        if let Some(id) = ui.data(|d| d.get_temp::<Id>(at)) {
                            egui::scroll_area::State::default().store(ui.ctx(), id);
                        }
                    }
                    if ui.input(|i| i.events.iter().any(|event| matches!(event, egui::Event::MouseWheel { .. }))) {
                        ui.data_mut(|d| d.insert_temp(turned, true));
                    }
                    area = area.scroll_source(egui::scroll_area::ScrollSource {
                        mouse_wheel: ui.data(|d| d.get_temp(turned)).unwrap_or(false),
                        ..Default::default()
                    });
                    if opened || ui.data(|d| d.get_temp::<(usize, usize)>(drawn_for)) != Some(pick) {
                        let mut offset = ui.data(|d| d.get_temp::<f32>(at)).unwrap_or(0.0);
                        let top = selected as f32 * pitch;
                        if opened {
                            // In the middle, where it is looked for.
                            offset = top - (view_h - row_h) * 0.5;
                        } else if top < offset {
                            offset = top;
                        } else if top + row_h > offset + view_h {
                            offset = top + row_h - view_h;
                        }
                        // The offset left behind belongs to whatever list was
                        // in it last, which may have been ten times longer.
                        area = area.vertical_scroll_offset(
                            offset.clamp(0.0, (content_h - view_h).max(0.0)),
                        );
                    }
                    let out = area.show_rows(ui, row_h, matches.len(), |ui, rows| {
                    for (at, (_, index)) in matches
                        .iter()
                        .enumerate()
                        .skip(rows.start)
                        .take(rows.len())
                    {
                        let (rect, response) = ui.allocate_exact_size(
                            Vec2::new(ui.available_width(), row_h),
                            egui::Sense::click(),
                        );
                        let picked = at == selected;
                        let rounding = metrics.rounding(metrics.palette_row_rounding);
                        if picked {
                            ui.painter().rect_filled(rect, rounding, theme.selection);
                        } else if response.hovered() {
                            ui.painter().rect_filled(rect, rounding, theme.chrome_active);
                        }
                        // A symbol row wears the mark of what it is, in the
                        // colour that kind of thing is drawn in the file it
                        // came from, and a problem its severity's. Every other kind of row is a name and
                        // nothing else — a column of forty identical icons is
                        // a column of nothing.
                        let row = &palette.rows()[*index];
                        let mut left = rect.left_center()
                            + Vec2::new(
                                metrics.row_padding.left
                                    + 2.0
                                    + row.depth.min(8) as f32 * metrics.row_indent,
                                0.0,
                            );
                        if let Some(mark) = row.mark {
                            let (glyph, color) = match mark {
                                crate::state::palette::Mark::Symbol(kind) => {
                                    let (glyph, scope) = crate::ui::icon::symbol(kind);
                                    (glyph, state.scheme().of_named(scope).unwrap_or(theme.text))
                                }
                                crate::state::palette::Mark::Problem(severity) => (crate::ui::icon::severity(severity), theme.severity(severity)),
                            };
                            crate::ui::ink::mark(
                                ui.painter(),
                                left + Vec2::new(metrics.palette_icon_width * 0.5, 0.0),
                                glyph,
                                metrics.icon_size,
                                color,
                            );
                            left.x += metrics.palette_icon_width + 4.0;
                        }
                        // The caption, in the editor's own text size — and
                        // whatever of it is a prefix in the dim, so three
                        // hundred rows that all begin `ST: ` do not pull the
                        // eye off the names. One laid-out run, like a menu row,
                        // rather than two pieces of text with a gap of their
                        // own between them.
                        let font = egui::FontId::proportional(state.ui_font_size());
                        let text = if picked { theme.text } else { theme.text_dim };
                        let mut job = egui::text::LayoutJob::default();
                        let mut run = |part: &str, color| {
                            job.append(
                                part,
                                0.0,
                                egui::TextFormat {
                                    font_id: font.clone(),
                                    color,
                                    ..Default::default()
                                },
                            );
                        };
                        let split = row
                            .caption
                            .char_indices()
                            .nth(row.prefix)
                            .map_or(row.caption.len(), |(at, _)| at);
                        if split > 0 {
                            run(&row.caption[..split], theme.text_dim);
                        }
                        run(&row.caption[split..], text);
                        // The key that runs it, at the far end, for the rows
                        // on screen only; the caption is cut short before it.
                        let mut end = rect.right() - metrics.row_padding.right;
                        if let Value::Command(command) = &row.value
                            && let Some(chord) = state.keymaps.chord_for(command, &Target::None)
                        {
                            let shown = crate::ui::ink::caption(
                                ui.painter(),
                                egui::pos2(end, rect.center().y),
                                egui::Align::Max,
                                chord.text(ui.ctx()),
                                &font,
                                theme.text_dim,
                            );
                            end = shown.left() - metrics.row_padding.right;
                        }
                        job.wrap = egui::text::TextWrapping::truncate_at_width((end - left.x).max(0.0));
                        let galley = ui.painter().layout_job(job);
                        // What the letters typed matched, bold and lit.
                        let matched = palette.matched(row);
                        if matched.is_empty() {
                            crate::ui::ink::caption_galley(ui.painter(), left, galley, &font, text);
                        } else {
                            let (line, bold) = crate::ui::ink::marked(&galley, &matched, theme.text);
                            crate::ui::ink::caption_galley(ui.painter(), left, line, &font, text);
                            let over = left + Vec2::new(crate::ui::ink::BOLD, 0.0);
                            crate::ui::ink::caption_galley(ui.painter(), over, bold, &font, text);
                        }
                        // Picked with the pointer, which is the same answer
                        // Enter gives — and puts the list away the same way.
                        if response.clicked() {
                            actions.push(Action::AcceptPalette(Some(at)));
                        }
                    }
                    });
                    // Where the list is now, for the next frame to measure a
                    // moved pick against, and the pick it was drawn for.
                    ui.data_mut(|d| {
                        d.insert_temp(at, out.state.clamped_offset().y);
                        d.insert_temp(at, out.id);
                        d.insert_temp(drawn_for, pick);
                    });
                });
        });

    // A click anywhere else puts it away: it is over the window, not part of
    // it, and clicking past something you opened means you are done with it.
    if ui.ctx().input(|i| i.pointer.any_pressed()) {
        let inside = ui
            .ctx()
            .memory(|mem| mem.area_rect(Id::unique(("palette", state.win().id.0))))
            .zip(ui.ctx().pointer_latest_pos())
            .map(|(rect, pos)| rect.contains(pos))
            .unwrap_or(false);
        if !inside {
            actions.push(Action::ClosePalette);
        }
    }

    actions
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::palette::score;
    use crate::keymap::Command;
    use crate::state::palette::Kind;
    use crate::workers::Workers;

    /// How tall the palette stood on one pass of one context. The context is
    /// the caller's, and passed *between* changes to the state, because that
    /// is the situation the height has to be right in: egui only paints when
    /// something asks it to, so a palette that repopulates and comes out the
    /// wrong height on the frame it repopulated stays that way — there is no
    /// second frame coming to put it right.
    fn drawn(ctx: &egui::Context, state: &AppState) -> f32 {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 700.0),
            )),
            ..Default::default()
        };
        let _ = crate::testing::frame(ctx, raw, |frame| {
            crate::ui::palette::ui(state, frame, frame.max_rect());
        });
        ctx.memory(|m| m.area_rect(Id::unique(("palette", state.win().id.0))))
            .expect("the palette was drawn")
            .height()
    }

    /// A palette is as tall as the list it is showing, on the frame it starts
    /// showing it. The height is the scroll area's, and a scroll area is no
    /// taller than the room its parent offers — which, inside an `Area`, is the
    /// size that area was measured at on the frame *before*. So a list narrowed
    /// to a handful and then repopulated came out the height of the handful,
    /// and nothing was going to ask for another frame to fix it.
    #[test]
    fn a_repopulated_palette_is_as_tall_as_its_new_list() {
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let rows = state.metrics().palette_rows;
        let row = state.metrics().palette_row_height;
        let ctx = egui::Context::default();

        state.apply(Action::OpenPalette(Kind::Command), &w);
        // Twice, only to let the area be measured at all: it has never been
        // seen before, so the first pass lays it out at egui's default size.
        drawn(&ctx, &state);
        let full = drawn(&ctx, &state);
        assert!(
            full > rows as f32 * row,
            "a screenful of commands: {full} for {rows} rows of {row}"
        );

        // Narrowed to a handful, it shrinks — which is the point of it.
        state.apply(Action::SetPaletteQuery("restore default".into()), &w);
        let narrow = drawn(&ctx, &state);
        assert!(narrow < full, "it did not shrink: {narrow} of {full}");

        // And a different question, with a list of its own, is that list's
        // height straight away rather than the height of the one before it.
        state.apply(Action::OpenPalette(Kind::ColorScheme), &w);
        while state.win().palette.as_ref().is_none_or(|p| p.kind != Kind::ColorScheme) {
            let action = rx.recv_timeout(std::time::Duration::from_secs(20)).expect("the schemes are listed");
            state.apply(action, &w);
        }
        assert_eq!(drawn(&ctx, &state), full, "it stayed the size of the last list");
    }

    /// The pick is on screen, however far down the list it is. The rows drawn
    /// are the ones in the viewport and nothing else, so a viewport that did
    /// not follow the arrows does not merely show the wrong thing — the picked
    /// row is not built at all, which is what this reads.
    #[test]
    fn walking_the_list_keeps_the_pick_in_view() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let ctx = egui::Context::default();
        // The clock moves between frames, so the fade an area comes up with is
        // over by the time anything is measured: a row half faded in is the
        // right colour multiplied by how far through it is, and this is a test
        // about where a row is rather than about the fade.
        let clock = std::cell::Cell::new(0.0);
        let raw = || {
            clock.set(clock.get() + 1.0);
            egui::RawInput {
                time: Some(clock.get()),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 700.0),
                )),
                ..Default::default()
            }
        };
        // Whether the picked row was painted: it is the one row filled with
        // the selection colour, and only rows inside the viewport are built.
        let picked = |ctx: &egui::Context, state: &AppState| -> bool {
            let fill = state.theme().selection;
            let out = crate::testing::frame(ctx, raw(), |frame| {
                crate::ui::palette::ui(state, frame, frame.max_rect());
            });
            out.shapes.iter().any(|clipped| {
                matches!(&clipped.shape, egui::epaint::Shape::Rect(r) if r.fill == fill)
            })
        };

        state.apply(Action::OpenPalette(Kind::Command), &w);
        picked(&ctx, &state);
        assert!(picked(&ctx, &state), "the first row is picked to begin with");

        // Well past a screenful, and back again the other way: the list is
        // walked, not jumped to, so every step has to bring the viewport with
        // it rather than the last one happening to land somewhere visible.
        for _ in 0..(state.metrics().palette_rows + 5) {
            state.apply(Action::MovePaletteSelection { by: 1 }, &w);
            assert!(picked(&ctx, &state), "the pick walked off the bottom");
        }
        for _ in 0..(state.metrics().palette_rows + 5) {
            state.apply(Action::MovePaletteSelection { by: -1 }, &w);
            assert!(picked(&ctx, &state), "the pick walked off the top");
        }
        // And wrapping round the end lands on a row that is on screen too.
        state.apply(Action::MovePaletteSelection { by: -1 }, &w);
        assert!(picked(&ctx, &state), "the pick wrapped off the list");
    }

    /// An empty query lists everything, in the order the catalogue is written.
    #[test]
    fn an_empty_query_matches_the_whole_catalogue() {
        for (caption, _) in Command::catalogue() {
            assert_eq!(score("", &caption), Some(0), "{caption}");
        }
    }

    /// The point of fuzzy: what you type is what you would say out loud, and
    /// the thing you meant comes first.
    #[test]
    fn the_obvious_query_finds_the_obvious_command() {
        let best = |query: &str| -> String {
            let catalogue = Command::catalogue();
            let mut matches: Vec<(i32, usize)> = catalogue
                .iter()
                .enumerate()
                .filter_map(|(i, (caption, _))| score(query, caption).map(|s| (s, i)))
                .collect();
            matches.sort_by_key(|(s, i)| (-s, *i));
            catalogue[matches[0].1].0.clone()
        };
        assert_eq!(best("save as"), "Save As…");
        assert_eq!(best("wordwrap"), "Toggle Word Wrap");
        assert_eq!(best("newwin"), "New Window");
        assert_eq!(best("restore"), "Restore Default Config…");
        // Letters in the wrong order are not a match at all.
        assert!(score("zqx", "Save As…").is_none());
    }

    /// Opening it is seeing the last command, on the first frame there is and
    /// as it will stay: nothing slides or fades, and where the wheel had left
    /// the list the time before is not where it opens.
    #[test]
    fn it_opens_on_the_last_command_at_once() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let ctx = egui::Context::default();
        let clock = std::cell::Cell::new(0.0);
        let frame = |state: &AppState, events: Vec<egui::Event>| -> Option<f32> {
            clock.set(clock.get() + 1.0 / 60.0);
            let raw = egui::RawInput {
                time: Some(clock.get()),
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0))),
                events,
                ..Default::default()
            };
            let out = crate::testing::frame(&ctx, raw, |ui| {
                super::ui(state, ui, ui.max_rect());
            });
            out.shapes.iter().find_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(row) if row.fill == state.theme().selection => Some(row.rect.top()),
                _ => None,
            })
        };
        let list = Command::catalogue();
        // A language, which is far down and does nothing without a file.
        let last = list.iter().rposition(|(_, command)| matches!(command, Command::SetLanguage(_))).unwrap() - 5;
        state.apply(Action::OpenPalette(Kind::Command), &w);
        state.apply(Action::AcceptPalette(Some(last)), &w);

        state.apply(Action::OpenPalette(Kind::Command), &w);
        // Its size is learned on the first frame it has ever had, unseen.
        frame(&state, vec![]);
        let at = frame(&state, vec![]).expect("the last command is not shown as it will be");
        for _ in 0..20 {
            assert_eq!(frame(&state, vec![]), Some(at), "it moved");
        }

        let over = egui::Event::PointerMoved(egui::pos2(450.0, 200.0));
        let wheel = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Page,
            delta: egui::vec2(0.0, 20.0),
            source: egui::MouseWheelSource::Wheel,
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&state, vec![over]);
        frame(&state, vec![wheel.clone()]);
        for _ in 0..60 {
            frame(&state, vec![]);
        }
        assert_eq!(frame(&state, vec![]), None, "the wheel did not scroll it away");
        state.apply(Action::ClosePalette, &w);
        frame(&state, vec![]);
        state.apply(Action::OpenPalette(Kind::Command), &w);
        assert_eq!(frame(&state, vec![]), Some(at), "it opened where the wheel had left it");

        // Nor does a wheel still settling when it opens carry it off, while
        // one turned over it does.
        for events in [vec![wheel.clone()], vec![]] {
            frame(&state, events);
        }
        state.apply(Action::ClosePalette, &w);
        frame(&state, vec![]);
        state.apply(Action::OpenPalette(Kind::Command), &w);
        for _ in 0..60 {
            assert_eq!(frame(&state, vec![]), Some(at), "the wheel went on scrolling it");
        }
        frame(&state, vec![wheel]);
        for _ in 0..60 {
            frame(&state, vec![]);
        }
        assert_eq!(frame(&state, vec![]), None, "the wheel no longer scrolls it");
    }
}
