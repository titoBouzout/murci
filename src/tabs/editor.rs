//! The code editor view.
//!
//! Everything here is proportional to the *visible* rows, never to the document.
//! A 200k-line file costs the same per frame as a 20-line one. All input is
//! turned into `Action`s; nothing is mutated in place.

use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, Vec2};

use crate::state::action::Action;
use crate::state::{AppState, WORD_REACH};
use crate::state::document::{DocId, Document, Severity};
use crate::state::fold::Folds;
use crate::state::tab::{Caret, Copied, EditOp, EditorView, Matches, Meant, TabId};
use crate::ui::caret;
use crate::ui::theme::Theme;
use crate::state::diff;
use crate::user::color_scheme::{Font, Marks as GlobalMarks, Style, Underline};
use crate::ui::Ctx;

use super::TabContent;

/// What an editor draws around the text.
///
/// A tab gets all of it; a popup showing a few lines of composed text gets
/// none — line numbers for a hover reply number nothing, and a minimap of six
/// lines is a diagram of nothing. It is the *view* that differs, not the
/// editor: everything else about the two is the same code.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct Chrome {
    pub gutter: bool,
    pub minimap: bool,
}

impl Chrome {
    pub const FULL: Chrome = Chrome {
        gutter: true,
        minimap: true,
    };
    /// Text and nothing else.
    pub const BARE: Chrome = Chrome {
        gutter: false,
        minimap: false,
    };

    /// Nothing around the text at all — which is a popup's view, and nothing
    /// else. It is what says the view fills the box it is drawn in and leaves
    /// the air around its text itself; see `inset` in `ui`.
    pub fn is_bare(self) -> bool {
        self == Chrome::BARE
    }
}

/// What it shows is its view's to say (`EditorView::doc`).
pub struct EditorTab {
    pub chrome: Chrome,
}

/// Rows per mouse-wheel notch.
const LINES_PER_NOTCH: f32 = 3.0;

/// How much of a severity's colour a band behind a complaint keeps. The text
/// on top of it still has to be read, so it is a wash rather than a fill.
const BAND_WASH: f32 = 0.16;
/// How much of a style's colour the minimap keeps. The diagram is read out of
/// the corner of the eye, so it sits behind the text it maps rather than
/// competing with it for attention.
const MAP_DIM: f32 = 0.55;
/// How much of the accent the pane over the minimap keeps. The diagram under it
/// has to stay legible — a pane that hid the shape it marks a place in would be
/// worse than no pane — so it is a tint, not a cover.
const MAP_VIEWPORT: f32 = 0.25;
/// How far the lines at the ends of that pane stand out from the accent, so
/// that they are found over a map full of text.
const MAP_BORDER: f32 = 0.35;
/// Characters read per minimap line. Bounds the cost of one absurdly long line,
/// however wide the strip has been dragged.
const MAP_MAX_CHARS: usize = 400;
/// How many strips' worth of rows the map counts before it estimates them.
/// Past it the estimate is off by less than the map slides, so the map never
/// moves against the scroll; counting is the strip's cost times this.
const MAP_COUNTED: usize = 3;
/// The most lines one request for colours will cover.
///
/// Only a view with folds can ask for more than a window's worth: the rows on
/// screen straddle the blocks hidden between them, and the colourer answers in
/// one contiguous run of lines. Folds are made by hand, so reaching this takes
/// several very large blocks folded at once — and what it costs then is the
/// deepest rows drawn in the plain colour until the view is scrolled, never a
/// map of the whole document built for one screenful.
const MAX_COLOURED: usize = 4096;

impl TabContent for EditorTab {
    fn chrome(&self) -> Chrome {
        self.chrome
    }

    fn title(&self, cx: &Ctx<'_>) -> String {
        super::title_of(cx)
    }

    fn tooltip(&self, cx: &Ctx<'_>) -> Option<String> {
        super::path_of(cx)
    }

    fn is_dirty(&self, cx: &Ctx<'_>) -> bool {
        // A tab of results is dirty while a file changed through it is.
        let Some(doc) = cx.tab.and_then(|tab| cx.state.view(tab)).map(|view| view.doc) else {
            return false;
        };
        cx.state.docs.get(doc).is_some_and(|d| d.is_dirty()) || cx.state.results_dirty(doc)
    }

    fn ui(&self, cx: &Ctx<'_>, ui: &mut egui::Ui) -> Vec<Action> {
        let Some(tab) = cx.tab else { return Vec::new() };
        let Some(view) = cx.state.view(tab) else {
            return Vec::new();
        };
        let Some(doc) = cx.state.docs.get(view.doc) else {
            return Vec::new();
        };
        draw(cx, ui, tab, view, doc, self.chrome)
    }
}

/// Something painted over a line rather than in it, at a display column of its
/// own: the name of a character that draws nothing, or the dot standing in for
/// a space while those are shown.
///
/// Kept beside the expanded text instead of inside it so the two can be
/// coloured apart — a zero-width space is a thing to *notice*, a run of
/// ordinary spaces is a thing to see through, and the code they sit in is
/// neither. Where a mark is, `chars` holds blanks the same width, so the text
/// pass draws nothing there and the two never overprint.
struct Mark {
    /// Display column the mark begins at.
    col: u32,
    text: String,
    kind: MarkKind,
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum MarkKind {
    /// A character with no glyph, written out as `<0x200e>`: always drawn,
    /// whatever the whitespace preference says. These are the ones that make a
    /// file behave in a way the text on screen does not explain.
    Named,
    /// A space or a tab, drawn only when asked for.
    Blank,
}

/// A dot where a space is, an arrow where a tab is.
const DOT: char = '\u{00b7}';
const ARROW: char = '\u{2192}';

/// A character nothing would draw, or would draw as a blank the reader cannot
/// tell from a space.
///
/// The set is deliberately wide: every control code, every space that is not
/// *the* space, and everything that joins, separates or reorders without
/// occupying a column of its own. A file that looks right and behaves wrong is
/// almost always one of these, and the cost of naming one that did not need it
/// is that the reader sees a character they already knew was there.
fn named(ch: char) -> Option<String> {
    let hidden = match ch {
        // The three the editor already draws — or deliberately does not.
        ' ' | '\t' | '\n' | '\r' => false,
        // Every other control code, C0 and C1 alike.
        c if c.is_control() => true,
        // The spaces that are not the space.
        '\u{00a0}' | '\u{1680}' | '\u{202f}' | '\u{205f}' | '\u{3000}' => true,
        c if ('\u{2000}'..='\u{200a}').contains(&c) => true,
        // Zero-width: the soft hyphen, the joiners, the byte-order mark.
        '\u{00ad}' | '\u{180e}' | '\u{feff}' => true,
        c if ('\u{200b}'..='\u{200f}').contains(&c) => true,
        // Bidirectional embedding, overrides and isolates.
        c if ('\u{202a}'..='\u{202e}').contains(&c) => true,
        c if ('\u{2060}'..='\u{2064}').contains(&c) => true,
        c if ('\u{2066}'..='\u{2069}').contains(&c) => true,
        _ => false,
    };
    hidden.then(|| format!("<0x{:04x}>", ch as u32))
}

/// A grapheme drawn on its own at its column, rather than as part of the run
/// it is in: one that is two columns wide (an emoji, a CJK ideograph), or that
/// is several characters (an emoji sequence, a letter and its accent) and has
/// to reach the shaper whole to come out as one glyph. Centred in its columns,
/// so a glyph whose advance is not a whole number of them moves nothing after it.
struct Cluster {
    col: u32,
    width: u32,
    text: String,
}

/// Stands in `chars` for the columns a [`Cluster`] covers: not a blank, so
/// the line still starts where it starts, and drawn as one by the text pass.
const CLUSTERED: char = '\u{fffc}';

/// A line as the screen lays it out. `chars` has one entry per display column;
/// `cols` has the display column of every character of the line, plus one
/// past the end, so `cols[n]` is the width of the line.
struct Expanded {
    chars: Vec<char>,
    cols: Vec<u32>,
    marks: Vec<Mark>,
    /// Sorted by column, and empty for a line with no wide or combined
    /// graphemes — which is most of them, and every ASCII one.
    clusters: Vec<Cluster>,
}

/// Expand tabs for display and record the display column of every character.
///
/// A character with no glyph is expanded too — to the width of the name it will
/// be drawn under — so everything downstream that measures in columns, from the
/// caret to hit testing to wrapping, agrees about where the rest of the line
/// starts. That is why naming them is not a preference: making it one would
/// mean two layouts of the same line.
///
/// A grapheme of several characters is one place: every character after its
/// first shares the first's column, which is how hit testing, wrapping and the
/// caret motions recognise the inside of one (`cols[i] == cols[i - 1]`). An
/// emoji or an ideograph is two columns, as a terminal draws it.
///
/// `whitespace` only adds marks; it never moves a column. So the callers that
/// want columns and nothing else pass `false` and get exactly the layout the
/// screen is using.
fn expand(line: &str, tab_width: usize, whitespace: bool) -> Expanded {
    let mut out = Expanded {
        chars: Vec::with_capacity(line.len()),
        cols: Vec::with_capacity(line.len() + 1),
        marks: Vec::new(),
        clusters: Vec::new(),
    };
    // Below U+0300 — ASCII, Latin-1, the Latin extensions, IPA, the modifier
    // letters — every character is one column and nothing joins it to the
    // next, so between two of them there is always a grapheme boundary (a
    // CRLF aside, which is laid out the same either way). Only the stretches
    // around the others are segmented: most of the cost here, and none of it
    // on a line of code or of European prose.
    let bytes = line.as_bytes();
    // The lead byte of a character below U+0300 is under 0x80 or 0xC2..=0xCB.
    let plain = |b: u8| b < 0x80 || (0xc2..=0xcb).contains(&b);
    let after = |i: usize| i + if bytes[i] < 0x80 { 1 } else { 2 };
    let mut at = 0;
    while at < line.len() {
        let Some(found) = bytes[at..].iter().position(|&b| b >= 0xcc) else {
            line[at..].chars().for_each(|ch| one(&mut out, ch, tab_width, whitespace));
            break;
        };
        // From the character before it, which may be the start of its
        // grapheme (a letter and its accent), to a plain character followed
        // by another, which ends one for certain.
        let found = at + found;
        let from = match found > at {
            true => line.floor_char_boundary(found - 1),
            false => found,
        };
        let mut end = found;
        loop {
            let Some(next) = bytes[end..].iter().position(|&b| plain(b)) else {
                end = line.len();
                break;
            };
            end = after(end + next);
            if bytes.get(end).is_none_or(|&b| plain(b)) {
                break;
            }
        }
        line[at..from].chars().for_each(|ch| one(&mut out, ch, tab_width, whitespace));
        graphemes(&mut out, &line[from..end], tab_width, whitespace);
        at = end;
    }
    out.cols.push(out.chars.len() as u32);
    out
}

/// A stretch of a line that starts and ends at grapheme boundaries, laid out
/// one grapheme at a time.
fn graphemes(out: &mut Expanded, stretch: &str, tab_width: usize, whitespace: bool) {
    use unicode_segmentation::UnicodeSegmentation as _;
    use unicode_width::{UnicodeWidthChar as _, UnicodeWidthStr as _};
    for grapheme in stretch.graphemes(true) {
        let mut chars = grapheme.chars();
        let Some(first) = chars.next() else { continue };
        let single = chars.next().is_none();
        let width = match single {
            true => first.width().unwrap_or(0),
            false => grapheme.width(),
        } as u32;
        // A joiner that is not holding an emoji together, a tab, a line
        // ending: each is its own place, and the first two are named.
        let apart = if single {
            width < 2 && !of_another_font(first)
        } else {
            grapheme.chars().any(|c| c == '\t' || c == '\r' || c == '\n')
                || (width < 2 && grapheme.chars().any(|c| named(c).is_some()))
        };
        if apart {
            grapheme.chars().for_each(|ch| one(out, ch, tab_width, whitespace));
            continue;
        }
        let col = out.chars.len() as u32;
        let width = width.max(if is_wide_script(first) { 2 } else { 1 });
        out.cols.extend(std::iter::repeat_n(col, grapheme.chars().count()));
        out.chars.extend(std::iter::repeat_n(CLUSTERED, width as usize));
        out.clusters.push(Cluster { col, width, text: grapheme.to_string() });
    }
}

/// A letter or a sign the text's own font seldom has: the one found for it is
/// as wide as it likes, so each is put in its own columns.
fn of_another_font(c: char) -> bool {
    matches!(c, '\u{530}'..='\u{1cff}' | '\u{2300}'..='\u{24ff}' | '\u{2600}'..='\u{2bff}' | '\u{2c00}'..='\u{2dff}' | '\u{a000}'..='\u{abff}' | '\u{fb00}'..='\u{fdff}' | '\u{fe70}'..='\u{fefc}' | '\u{10000}'..)
        && named(c).is_none()
}

/// Oriya to Sinhala, Myanmar, Ethiopic and Khmer: their letters do not fit in
/// a column made for Latin ones.
fn is_wide_script(c: char) -> bool {
    matches!(c, '\u{b00}'..='\u{dff}' | '\u{1000}'..='\u{109f}' | '\u{1200}'..='\u{139f}' | '\u{1780}'..='\u{17ff}')
}

/// Lines and blocks that join with those of the rows and columns beside them,
/// which slanted they do not.
fn joins(c: char) -> bool {
    matches!(c, '\u{2500}'..='\u{259f}' | '\u{e0b0}'..='\u{e0d4}' | '\u{1fb00}'..='\u{1fbaf}')
}

/// One character at the end of the line, in a column of its own (or a tab's,
/// or a name's).
fn one(out: &mut Expanded, ch: char, tab_width: usize, whitespace: bool) {
    let col = out.chars.len() as u32;
    out.cols.push(col);
    if ch == '\t' {
        let pad = tab_width - (out.chars.len() % tab_width);
        if whitespace {
            out.marks.push(Mark { col, text: ARROW.to_string(), kind: MarkKind::Blank });
        }
        out.chars.extend(std::iter::repeat_n(' ', pad));
    } else if ch == '\r' || ch == '\n' {
        // Terminators are never drawn.
    } else if ch == ' ' {
        if whitespace {
            dot(&mut out.marks, col);
        }
        out.chars.push(' ');
    } else if let Some(name) = named(ch) {
        out.chars.extend(std::iter::repeat_n(' ', name.chars().count()));
        out.marks.push(Mark { col, text: name, kind: MarkKind::Named });
    } else {
        out.chars.push(ch);
    }
}

/// The start of the grapheme offset `i` is inside, or `i` itself at a start.
fn grapheme_start(cols: &[u32], mut i: usize) -> usize {
    while i > 0 && i < cols.len() && cols[i] == cols[i - 1] {
        i -= 1;
    }
    i
}

/// One more dot, joined to the run of them already there when it touches it.
/// The indentation of a file is one mark rather than one per column, which is
/// what keeps a screen of dots costing a handful of draw calls a row.
fn dot(marks: &mut Vec<Mark>, col: u32) {
    if let Some(last) = marks.last_mut()
        && last.kind == MarkKind::Blank
            && last.text.ends_with(DOT)
            && last.col + last.text.chars().count() as u32 == col
        {
            last.text.push(DOT);
            return;
        }
    marks.push(Mark { col, text: DOT.to_string(), kind: MarkKind::Blank });
}

pub fn digits(n: usize) -> usize {
    let mut n = n.max(1);
    let mut d = 0;
    while n > 0 {
        d += 1;
        n /= 10;
    }
    d
}

struct Metrics {
    row_h: f32,
    char_w: f32,
    rect: Rect,
    /// Half of `line_spacing`: the air a row carries above its glyphs, the
    /// other half being below them. Anything drawn *on* the text — the glyphs
    /// themselves, the line number beside them, the squiggle under them — is
    /// offset by this, so growing the line height moves all of it together and
    /// the number can never sit off the line it belongs to.
    lead: f32,
    /// Where the first row is painted: the view's top plus `editor_padding.top`.
    /// Every row's y is measured from here and every hit test inverts it from
    /// here, so the air above the first line is air and not half a row nobody
    /// can click on.
    top: f32,
    text_x0: f32,
    first_line: usize,
    /// Sub-line part of the scroll offset. Rows are painted shifted up by this
    /// much, so hit testing has to shift back down by it — smooth scrolling
    /// almost never leaves it at zero.
    frac: f32,
    /// The two numbers the strip down the right edge is laid out from, carried
    /// here because `Rail` is worked out from this and not from the theme:
    /// how tall one minimap row is, and how wide the plain scrollbar is.
    map_row: f32,
    scrollbar: f32,
}

fn draw(
    cx: &Ctx<'_>,
    ui: &mut egui::Ui,
    tab: TabId,
    view: &EditorView,
    doc: &Document,
    chrome: Chrome,
) -> Vec<Action> {
    let state = cx.state;
    let theme: &Theme = state.theme();
    // The editing area is the scheme's to colour; the window around it is the theme's.
    let scheme = state.scheme();
    let in_popup = chrome.is_bare().then(|| scheme.globals().in_popup());
    let g = in_popup.as_ref().unwrap_or(scheme.globals());
    let mut actions: Vec<Action> = settle(ui, tab).into_iter().collect();
    // How *this* view draws, which is what it has said for itself and the
    // settings everywhere it has not. Read once: it is asked for all over the
    // layout, and a view that never toggled anything must follow a default
    // that moves while it is on screen.
    let wraps = view.prefs.word_wrap(state.settings_for(state.syntax_of(view.doc)));

    let metrics = &theme.metrics;
    let font = FontId::monospace(state.settings().font_size);
    let (row_h, char_w) = ui.ctx().fonts_mut(|f| {
        (
            // `line_spacing` is air the theme adds to every row, so a file can
            // be read at the density the reader wants rather than the one the
            // font shipped with. It is *leading*: half above the glyphs and
            // half below (`lead`), so a line sits in the middle of its own
            // band rather than being pushed against the top of it.
            (f.row_height(&font) + metrics.line_spacing).max(1.0),
            f.glyph_width(&font, 'M').max(1.0),
        )
    });

    let folds = &view.folds;
    let line_count = doc.len_lines();
    // What the *screen* counts in: a view hiding a hundred lines is a view of a
    // shorter document as far as the scrollbar, the minimap and the end of the
    // file are concerned. Every row number below is one of these, and
    // `Folds::to_doc` is what turns it back into a line.
    let visible_count = folds.visible_lines(line_count).max(1);
    // Two numbers, because the gutter's own edge and where the text starts are
    // not the same place: `editor_padding.left` is the air between them, so the
    // line numbers are not pressed against the first character of the code.
    // The gutter's fill, its rule and its numbers stop at `gutter_edge`;
    // everything about the *text* — hit testing included — follows from
    // `gutter_w`.
    // A view without a gutter is either one the preference turned off or one
    // that never had a chrome to begin with — a hover popup. Numbers can go
    // while the strip stays: what is left is the band that says which lines
    // the carets are on, which is the smallest thing the gutter is for.
    let has_gutter = chrome.gutter && view.prefs.show_gutter(state.settings_for(state.syntax_of(view.doc)));
    let numbers = has_gutter && view.prefs.show_line_numbers(state.settings_for(state.syntax_of(view.doc)));
    // The column the fold arrows live in, between the numbers and the text —
    // the side of the gutter the blocks they open are on. It is part of the
    // gutter, so a click in it is a click on a line and not on a character.
    //
    // Zero takes the column away, and with it the arrows, the probing of the
    // rows on screen for a block, and the press that would fold one. A window
    // that does not fold has no folds either — `ToggleFolding` unfolds — so
    // nothing else here needs to ask the preference.
    // Sized off the code, not off a number of points: the gutter is read
    // beside the line numbers, so a mark the size of a digit at one font size
    // has to be the size of a digit at every other one.
    let fold_w = if has_gutter && view.prefs.folding(state.settings_for(state.syntax_of(view.doc))) {
        metrics.fold_scale * state.settings().font_size
    } else {
        0.0
    };
    // The column at the far left, where a line the server complained about is
    // marked. Outside the numbers rather than between them and the text: it is
    // read down the edge of the window as a shape — where the problems are —
    // and a mark that moved with the width of the line number would not be a
    // column at all. Zero takes it away with the preference.
    let diag_w = if has_gutter && state.settings_for(doc.syntax.as_deref()).gutter_diagnostics {
        metrics.diagnostic_scale * state.settings().font_size
    } else {
        0.0
    };
    // The gutter is a row of columns — the marks, the numbers, the arrows — and
    // every column is exactly as wide as what is drawn in it. All the air is
    // *between* the columns and at the two ends, one `gutter_padding` of it
    // everywhere, so the gaps a reader sees are equal wherever they look.
    //
    // That evenness is the whole of why the strip reads as laid out rather than
    // as three things that happened to end up near the edge, and it is what
    // makes every combination of the three work without a case for each: a
    // column that is off takes its width and its gap away together, and nothing
    // that is left has to move to a different rule.
    //
    // The last gap is `gutter_padding.right` — the air before the rule — so the
    // two ends can differ if a theme wants them to, and `editor_padding.left`
    // adds to it on the way to the text.
    let gap = metrics.gutter_padding.left;
    // A tab of results numbers its lines as the files do.
    let results = doc.linked.as_deref();
    let numbers_w = if numbers {
        // An open file's numbers can outgrow what the search saw: its own
        // length bounds them. Bounded by the files open.
        let widest = results.map_or(0, |l| {
            l.docs().filter_map(|id| state.docs.get(id)).map(|d| d.text.len_lines()).fold(l.widest(), usize::max)
        });
        digits(line_count.max(widest)) as f32 * char_w
    } else {
        0.0
    };
    let (starts, edge) = gutter_layout(
        [diag_w, numbers_w, fold_w],
        gap,
        metrics.gutter_padding.right,
    );
    let [diag_x, numbers_x, fold_x] = starts;
    let gutter_edge = if has_gutter { edge } else { 0.0 };
    // Where the marks answer the pointer: their column and the gaps around it.
    let marks_w = if diag_w > 0.0 { diag_x + diag_w + gap } else { 0.0 };
    // The air this view leaves around its text.
    //
    // A view with chrome is a tab's and takes the editor's own padding, which
    // is the gap between the gutter and the first character. A bare one is a
    // popup's, and takes the *popup's* padding — applied here rather than as a
    // margin around the widget, so the view fills the popup and only the text
    // is inset. That is what puts a severity band behind a complaint against
    // the popup's border, the way the title bar of a titled one is: a band that
    // stopped a padding short on every side read as a coloured rectangle
    // floating inside the box rather than as the box's own headline. And with
    // no gutter to keep the text off, there is nothing left for
    // `editor_padding.left` to be the air between — it was simply a margin the
    // popup was paying twice.
    let inset = match chrome.is_bare() {
        true => crate::ui::popup::text_padding(state, ui.ctx()),
        false => metrics.editor_padding,
    };
    let gutter_w = gutter_edge + inset.left;

    let size = ui.available_size();
    let (response, full_painter) = ui.allocate_painter(size, Sense::click_and_drag());
    let rect = response.rect;
    let full_painter = full_painter.with_clip_rect(rect);

    // The air above the first line comes off the room there is for lines, or
    // the last one would be pushed under the bottom edge by exactly that much.
    let top = rect.top() + inset.top;
    let room = (rect.bottom() - inset.bottom - top).max(row_h);
    let visible_rows = ((room / row_h).ceil() as usize).saturating_add(1);
    // Whole rows, which is a different number: what fits *completely* is what
    // "the last line at the bottom" means. Reported only when it changes, so a
    // resize costs one action and a still frame costs none.
    let rows_fit = (room / row_h).floor().max(1.0) as usize;
    let first_row = view.scroll_y.floor().max(0.0) as usize;
    let first_line = folds.to_doc(first_row);
    let frac = (view.scroll_y - first_row as f64) as f32;
    // And how far into that line: rows of it above the top edge, which only a
    // wrapped view can have. A view that stopped wrapping keeps the line and
    // drops the rest, since without wrapping a line is one row.
    let skip_rows = if wraps { view.scroll_row } else { 0 };
    // Wrapped text has nowhere to go sideways, so it always starts at the
    // gutter regardless of what `scroll_x` last was.
    let scroll_x = if wraps { 0.0 } else { view.scroll_x };
    let text_x0 = rect.left() + gutter_w - scroll_x * char_w;

    // Half the added height, above the glyphs; the other half is below them.
    let lead = metrics.line_spacing * 0.5;
    let m = Metrics {
        row_h,
        char_w,
        rect,
        lead,
        top,
        text_x0,
        first_line,
        frac,
        map_row: metrics.minimap_row,
        scrollbar: metrics.scrollbar_width,
    };

    full_painter.rect_filled(rect, 0.0, g.background);

    // How far this view may scroll, decided here because it is the height of
    // *this* window that says where the end of the file lands — the same
    // number `AppState` clamps with, from the rows reported just above.
    //
    // The rail owns the right edge; the text never runs under it, so the text
    // is painted through a painter clipped short of it.
    // Without the minimap a popup still gets the plain scrollbar when there is
    // more text than fits: it is the only thing that says so.
    //
    // Which makes this circular with wrapping — the width the rail leaves is
    // the width the text wraps at, and where the text wraps is what says how
    // many rows the end of the file takes. So the coarse line-count bound says
    // first whether there is a rail, and it is measured again if wrapped rows,
    // which that bound does not count, turn out to bring one.
    // `Some(width)` when this view wants the diagram, `None` when it wants the
    // plain bar — the same shape `Rail::layout` reads.
    let minimap = (view.prefs.minimap(state.settings_for(state.syntax_of(view.doc))) && chrome.minimap)
        .then_some(state.metrics().minimap_width);
    // Room after the last line is for a window you are *writing* in — it puts
    // the line you are working on up where you can see it. A popup is an answer
    // being read, and a screenful of blank under a three-line hover is a box
    // that scrolls away to nothing in the hand. `AppState` already refuses it
    // when it clamps a scroll; this is the same answer where the bound is
    // *worked out*, so the wheel, the rail and the clamp agree.
    let past_end = state.settings_for(doc.syntax.as_deref()).scroll_past_end && !state.is_popup(tab);
    let bound_rows = scroll_bound_rows(rows_fit, past_end);
    let coarse = visible_count.saturating_sub(bound_rows) as f64;
    // The minimap and the bar are two strips, not two spellings of one: with
    // `minimap_scrollbar` on, the bar keeps the edge and the map sits inside it,
    // so the one mark that says where you are is where every other window on
    // the desktop puts it, and the diagram is beside it rather than under it.
    // Without a minimap the bar is all there is, which is the only thing that
    // can say the document is longer than the window.
    let with_bar = minimap.is_none() || state.settings_for(doc.syntax.as_deref()).minimap_scrollbar;
    // Both strips at a given scroll bound. The bar's own existence — is there
    // anything to scroll — is `Rail::layout`'s answer, and the map is inset by
    // whatever the bar took.
    let strips = |bar_scale: Scale, map_scale: Scale| {
        let bar = with_bar
            .then(|| Rail::layout(&m, bar_scale, visible_count, None, 0.0))
            .flatten();
        let taken = bar.as_ref().map(|b| b.rect.width()).unwrap_or(0.0);
        let map = minimap.and_then(|w| Rail::layout(&m, map_scale, visible_count, Some(w), taken));
        (map, bar)
    };
    // How many columns the text area is worth — the wrap width, and the window
    // the horizontal scrollbar represents. Bounded by the leftmost strip, which
    // is the map when there is one.
    let cols_of = |map: &Option<Rail>, bar: &Option<Rail>| {
        let right = map
            .as_ref()
            .or(bar.as_ref())
            .map(|r| r.rect.left())
            .unwrap_or(rect.right());
        ((right - inset.right - rect.left() - gutter_w) / char_w).floor().max(4.0)
    };
    let screen_rows = (rect.height() / row_h).max(1.0);
    let coarse_scale = Scale::lines(view.scroll_y, screen_rows, coarse, coarse);
    let (probe_map, probe_bar) = strips(coarse_scale.clone(), coarse_scale);
    let tab_width = state.tab_width(doc);
    let here = (view.scroll_y, if wraps { view.scroll_row } else { 0 });
    // How far the view may scroll with the text wrapped at `wrap`, where it is
    // and may be in the rail's unit, and the strips that come of it.
    let measure = |wrap: Option<usize>| {
        // Where the text ends, whatever the scroll is allowed to be: the minimap
        // slides by this, so that the end of the file is at the bottom of the strip
        // when it is at the bottom of the screen — with `scroll_past_end` on those
        // are half a screen apart. Bounded by the height of the window, like the
        // scroll bound it also is when scrolling past the end is off.
        let (content_max, rail_content) = tail(doc, folds, tab_width, wrap, rows_fit);
        let (max_scroll, rail_max) = match past_end {
            true => tail(doc, folds, tab_width, wrap, bound_rows),
            false => (content_max, rail_content),
        };
        let at = line_position(doc, folds, tab_width, wrap, here);
        let bar_scale = Scale {
            shown: lines_shown(doc, folds, tab_width, wrap, here, screen_rows),
            ..Scale::lines(at, screen_rows, rail_max, rail_content)
        };
        // The map is drawn a row of it per row of the screen, so it is measured in
        // rows wherever they can be counted, and in an estimate of them where they
        // cannot, with the rows hung off the thumb either way.
        let map_scale = Scale::lines(at, screen_rows, rail_max, rail_content);
        let map_scale = match wrap.filter(|_| minimap.is_some()) {
            Some(width) => {
                let cap = (rect.height() / metrics.minimap_row).max(1.0) as usize * MAP_COUNTED;
                map_scale.wrapped(doc, folds, tab_width, width.max(1), cap)
            }
            None => map_scale,
        };
        ((max_scroll, at, rail_max), strips(bar_scale, map_scale))
    };
    let wrap_beside = |map: &Option<Rail>, bar: &Option<Rail>| wraps.then(|| cols_of(map, bar) as usize);
    let probe_wrap = wrap_beside(&probe_map, &probe_bar);
    let (mut bounds, (mut map, mut bar)) = measure(probe_wrap);
    let wrap = wrap_beside(&map, &bar);
    // A bar only takes room, and less room is more rows, so once is enough.
    if wrap != probe_wrap {
        (bounds, (map, bar)) = measure(wrap);
    }
    let (max_scroll, at, rail_max) = bounds;
    let text_right = map
        .as_ref()
        .or(bar.as_ref())
        .map(|r| r.rect.left())
        .unwrap_or(rect.right())
        - inset.right;
    let view_cols = cols_of(&map, &bar);
    if let Some(rail) = map.as_mut() {
        rail.window = MapMemory::window(ui.ctx(), tab, rail, (view.doc, doc), folds, tab_width, wrap, here);
    }
    // The same number `AppState` clamps scrolling with: it is the height and
    // the width of *this* window that say where the end of the file lands, so
    // the widget is the only thing that can work it out, and it reports it the
    // way it reports its rows.
    if view.rows != rows_fit || view.tail != max_scroll || view.cols != view_cols as usize {
        actions.push(Action::ViewportRows {
            tab,
            rows: rows_fit,
            tail: max_scroll,
            cols: view_cols as usize,
        });
    }

    // And the same for the search on the row above, if there is one: the frame
    // is what notices that the answer on hand is no longer about the text or
    // the question, which is the same job it does for the colours a few lines
    // up. `wants_matches` is two comparisons and a lookup, and it is false in
    // every frame of an editor nobody is searching in.
    if state.wants_matches(tab) {
        actions.push(Action::FindMatches { view: tab });
    }
    let painter =
        full_painter.with_clip_rect(Rect::from_min_max(rect.min, Pos2::new(text_right, rect.bottom())));
    // Whether what fills a row runs past where the text stops. It does in a
    // popup, where the inset is the box's padding rather than a gap inside a
    // window with a minimap and a rail along its right — there is nothing over
    // there for a wash to run under, only the border.
    let bleed = chrome.is_bare();
    let band_painter = match bleed {
        true => &full_painter,
        false => &painter,
    };

    // Everything on screen, laid out once: the paint pass, the caret and hit
    // testing all read this, and it is bounded by the rows that fit.
    let layout = Layout::visible(
        doc,
        folds,
        state.tab_width(doc),
        first_line,
        skip_rows,
        visible_rows,
        wrap,
        scroll_x + view_cols,
        view.prefs.show_whitespace(state.settings_for(state.syntax_of(view.doc))),
    );

    // The lines this frame will read colours for: the rows of text, and the
    // rows the minimap diagrams. Both are bounded by the pixels they occupy,
    // and the minimap tracks the same scroll, so their union is a window the
    // height of the window — never the length of the file.
    //
    // Asked for only when the colours in hand fall short of it and nothing is
    // already on its way: a frame that can paint what it has costs no action,
    // and therefore no repaint.
    //
    // In *document* lines, because that is what a colourer reads: a fold means
    // the rows on screen can straddle a wider span of the file than they used
    // to, so the span is capped at `MAX_COLOURED` — the top of the screen is
    // always right, which is the part being read.
    let looked_at = {
        let (mut first, mut last) = (
            first_line,
            folds.to_doc(first_row + visible_rows + 1).min(line_count),
        );
        if let Some(rail) = map.as_ref()
            && let (Some(top), Some(bottom)) = (rail.window.rows.first(), rail.window.rows.last()) {
                first = first.min(folds.to_doc(top.line));
                last = last.max(folds.to_doc(bottom.line) + 1);
            }
        // Nothing is asked for on the empty line after the last break: a file
        // that is one long line would be read whole for its sake.
        let ends_empty = line_count > 1 && doc.text.line(line_count - 1).len_chars() == 0;
        last = last.min(line_count - usize::from(ends_empty)).min(first + MAX_COLOURED);
        // And how far along them: a minified line is a screenful of a megabyte,
        // and what is past the edge of the window is not worth colouring yet.
        let reach = layout.reach((!wraps).then_some(scroll_x + view_cols)).max(
            map.as_ref()
                .and_then(|rail| rail.window.rows.iter().map(|row| row.range.1.min(row.range.0 + MAP_MAX_CHARS)).max())
                .unwrap_or(0),
        );
        // Two questions, and either one means the map in hand cannot answer for
        // this frame: does it reach these lines, and was it made from this
        // text. The second is why a document only asks while it is drawn is
        // safe — a buffer edited behind other tabs (a replace across files, a
        // reload, a rename) asked for nothing at the time, and this is the
        // frame it comes back on show. Colours a version behind are still
        // drawn while the answer is on its way; what is not allowed is nobody
        // having asked.
        let lines = crate::state::highlights::Lines { first, last, reach };
        let answers = doc.highlights.answers(lines, doc.version) && doc.colourer_answered();
        if !answers && !doc.highlights.inflight {
            actions.push(Action::HighlightWindow { tab, lines });
        }
        lines
    };

    // Where the folded-away blocks are marked in the text, filled in as the
    // rows are painted and read again by the press handling below. At most one
    // per row on screen.
    // The arrow the pointer is actually on, which lights up: the arrow has to
    // say it is a thing that can be pressed before it is pressed.
    let fold_hover = response
        .hover_pos()
        .filter(|p| {
            fold_w > 0.0
                && rect.contains(*p)
                && p.x >= rect.left() + fold_x
                && p.x < rect.left() + gutter_edge
        })
        .and_then(|p| {
            let rel = (p.y - m.top) / m.row_h + m.frac;
            let row = layout.rows.get(rel.max(0.0).floor() as usize)?;
            Some(layout.lines[row.line].line)
        });

    // Carets are sorted and disjoint, so the ones a row touches are a
    // contiguous slice found by binary search: the paint pass stays
    // proportional to what is on screen even with a caret on every line.
    let carets = view.carets();
    let cursor = view.cursor().min(doc.len_chars());
    let cursor_line = doc.text.char_to_line(cursor);
    let highlights = doc.highlights.over(looked_at);
    // Whether the colour a value says is drawn under it. A preference, not a
    // view's answer: it is about what a *value* is worth showing, which is the
    // same question wherever that rope is open (see the eighth rule).
    // What the prose checker made of the text on screen. The same shape as a
    // diagnostic and drawn the same way — a squiggle under the run it is
    // about — in its own colour, because a misspelling is not a compile error
    // and should not read as one.
    // The symbol a jump out of the symbol list landed on, while it is still
    // about this text: a range in this view, resolved when the jump landed, and
    // only drawn while the buffer is the one it was resolved against. An edit
    // takes it away rather than leaving it under whatever is there now.
    let symbol_mark = state
        .win()
        .marked_symbol
        .filter(|m| m.view == tab && m.version == doc.version)
        .map(|m| (m.start, m.end));
    // Where else the name the caret is standing in is used, as the server
    // answered it — and only while it is still that name in this text, which
    // is what `caret_occurrences` checks. Sorted, so the ones on screen are a
    // contiguous slice: found once here rather than walked per row.
    let occurrences = state
        .caret_occurrences(tab)
        .map(|found| found.ranges.as_slice())
        .map(|ranges| {
            let (from, to) = layout.span();
            let first = ranges.partition_point(|(_, end)| *end <= from);
            let last = ranges.partition_point(|(start, _)| *start < to);
            &ranges[first..last]
        })
        .unwrap_or(&[]);
    // Every place the row under the tab bar matches, when there is a row and
    // its answer is about this text. Sorted, so the ones a window touches are
    // a contiguous slice — the same shape the occurrences above are read with,
    // and the reason a document with forty thousand matches in it costs a
    // paint pass no more than one with four.
    let found = state.find_matches(tab);
    let matched: &[(usize, usize)] = found
        .map(|found| {
            let (from, to) = layout.span();
            found.touching(from, to)
        })
        .unwrap_or(&[]);
    // A popup answers what its own preference says, because what it shows is
    // read rather than edited: a band across a hover is a caret nobody put
    // there.
    let banding = if state.is_popup(tab) {
        state.settings().popup_current_line
    } else {
        view.prefs.current_line(state.settings_for(state.syntax_of(view.doc)))
    };

    // The brackets to mark: the one each caret is touching, and the one that
    // answers it. Per caret, because every caret is a cursor — put five carets
    // inside five calls and all five pairs light up.
    //
    // The carets asked are `matching_carets`: the ones on screen and the ones
    // near enough off it that their partner can be, so a `}` scrolled to on
    // its own is still marked as the answer to the `{` the caret is on. Each
    // answer is bounded by `match_scan_limit`. The list is tiny by
    // construction, which is why the row loop below can scan it rather than
    // index it.
    // Each is a walk of up to `match_scan_limit` characters, and nothing it
    // reads has moved while the carets and the text have not: a blinking caret
    // must not cost one a frame.
    let settings = state.settings_for(doc.syntax.as_deref());
    let near: Vec<usize> = match cx.is_active_tab {
        true => matching_carets(carets, layout.span(), settings.match_scan_limit).map(|c| c.cursor).collect(),
        false => Vec::new(),
    };
    let pairs = match settings.bracket_match {
        true => settings.bracket_pairs.as_str(),
        false => "",
    };
    let has_around = g.bracket_contents_options != Default::default();
    let (brackets, tag_names, around) = {
        type Marked = (Vec<usize>, Vec<(usize, usize)>, Vec<usize>);
        type From = (crate::state::document::DocId, (u64, u64), Vec<usize>, (String, bool, usize, bool));
        let key = egui::Id::unique(("pairs", tab));
        let from: From = (view.doc, (doc.version, doc.highlights.arrived()), near, (pairs.to_string(), settings.match_tags, settings.match_scan_limit, has_around));
        match ui.data(|d| d.get_temp::<std::sync::Arc<(From, Marked)>>(key)) {
            Some(was) if was.0 == from => was.1.clone(),
            _ => {
                let mut marked: Marked = Default::default();
                let place = |at: usize| doc.place_of(at);
                let mut scan = crate::state::Scan::of(settings.match_scan_limit);
                for &at in &from.2 {
                    if let Some((open, close)) = crate::state::brackets::touching(&doc.text, at, pairs, settings.match_scan_limit, &place) {
                        marked.0.extend([open, close]);
                    } else if has_around
                        && let Some((open, close)) = crate::state::brackets::around(&doc.text, at, pairs, settings.match_scan_limit, &place)
                    {
                        marked.2.extend([open, close]);
                    }
                    if settings.match_tags
                        && let Some((here, there)) = crate::state::tag_pair(&doc.text, at, &mut scan, &place)
                    {
                        marked.1.extend([here, there]);
                    }
                }
                ui.data_mut(|d| d.insert_temp(key, std::sync::Arc::new((from, marked.clone()))));
                marked
            }
        }
    };

    // How far each laid-out line's indentation reaches, in display columns —
    // where its hairlines stop. Empty when the guides are off, which is also
    // the whole of the cost of having them off.
    let tab_stop = state.tab_width(doc).max(1) as u32;
    // The lines heading the blocks the top line is inside, pinned over the
    // rows they cover. Read off the indentation, as folding is.
    //
    // Never more than half the view, so a short one still shows its text.
    let sticky_most = match chrome.gutter
        && view.prefs.sticky_headers(state.settings_for(state.syntax_of(view.doc)))
    {
        true => view.prefs.sticky_header_lines(state.settings_for(state.syntax_of(view.doc))).min(rows_fit / 2),
        false => 0,
    };
    let sticky: Vec<usize> = match sticky_most {
        0 => Vec::new(),
        most => {
            // Kept per view against what it was read from: a still frame or a
            // caret moving costs no walk back up the file.
            let key = ui.scope_id().with(("sticky", tab));
            let from = (first_line, doc.version, tab_stop, most);
            match ui.data(|d| d.get_temp::<((usize, u64, u32, usize), Vec<usize>)>(key)) {
                Some((was, heads)) if was == from => heads,
                _ => {
                    let heads = crate::state::fold::heads(&doc.text, tab_stop as usize, first_line, most);
                    ui.data_mut(|d| d.insert_temp(key, (from, heads.clone())));
                    heads
                }
            }
        }
    };

    // Whether typing lands here: a view it does not is drawn with the scheme's
    // inactive selection and a faint, still caret. Not while a field holds the
    // keyboard either; when nothing does, this view is about to take it.
    let has_keyboard = cx.is_active_tab
        && ui.ctx().input(|i| i.viewport().focused).unwrap_or(true)
        && state.win().pane == crate::state::window::Pane::Editor
        && ui.memory(|mem| mem.focused()).is_none_or(|id| id == response.id);
    let shows_changes = !doc.against.is_same() && view.prefs.show_changes(state.settings_for(state.syntax_of(view.doc)));
    let page = Page {
        state,
        theme,
        scheme,
        g,
        metrics,
        tab,
        view,
        doc,
        chrome,
        folds,
        response: &response,
        layout: &layout,
        m: &m,
        font: &font,
        painter: &painter,
        band_painter,
        carets,
        highlights,
        rect,
        inset,
        gutter_w,
        gutter_edge,
        text_right,
        row_h,
        char_w,
        top,
        frac,
        lead,
        scroll_x,
        wraps,
        wrap,
        tab_width,
        cursor,
        cursor_line,
        has_keyboard,
    };
    let fold_marks = page.rows(&Marks {
        matched,
        brackets: &brackets,
        around: &around,
        tag_names: &tag_names,
        symbol: symbol_mark,
        banding,
    });

    // Every path and URL on screen is underlined where it stands. A name waits
    // for the worker to say there is a file.
    let links = links_on_screen(ui, tab, view, doc, &layout, scroll_x);
    let missing = state.unanswered_names(tab, links.iter().filter_map(|link| link.name.as_deref()));
    if !missing.is_empty() {
        actions.push(Action::AskNames { view: tab, names: missing });
    }
    let linked = links.iter().filter(|link| link.name.as_deref().is_none_or(|name| view.names.is_there(name)));
    page.over_rows(linked.map(|link| link.range), occurrences, &tag_names);

    // Gutter, painted last so text scrolled horizontally slides under it.
    if has_gutter {
        page.gutter(&Columns { banding, numbers, numbers_w, results, diag_w, fold_w, diag_x, numbers_x, fold_x, fold_hover });
        if shows_changes {
            page.changes(ui, &mut actions);
        }
    }

    // Carets, each on whichever visual row holds it. Only the ones inside the
    // laid-out span can be on screen, so the rest are never looked at.
    if cx.is_active_tab {
        page.carets(ui);
    }

    // A squiggle used to raise a tooltip of its own for the moment before a
    // hover popup existed. There is no such moment worth a second kind of box:
    // a complaint is what the popup opens with, whether or not the server had
    // anything to add to it and whether or not there is a server at all (see
    // `AppState::complain_at`). One thing said about one word, in one place,
    // that can be scrolled, selected and copied — which a tooltip could not be.

    page.headers(&sticky);

    if let Some(rail) = &map {
        draw_minimap(
            &full_painter,
            tab,
            theme,
            g,
            rail,
            doc,
            folds,
            state.tab_width(doc),
            carets,
            banding,
            state.settings_for(doc.syntax.as_deref()).minimap_border,
            highlights,
            state.scheme().key,
        );
    }
    if let Some(rail) = &bar {
        draw_scrollbar(&full_painter, g, rail);
    }
    if shows_changes {
        for rail in [map.as_ref(), bar.as_ref()].into_iter().flatten() {
            draw_change_marks(&full_painter, g, rail, doc, folds, visible_count);
        }
    }
    // The marks go on last, over the strip and over the thumb: a match under
    // the thumb is a match, and a mark the thumb covered would disappear
    // exactly where the reader is looking.
    if let Some(found) = found {
        // The match the primary caret has selected, marked in the scheme's
        // `scroll_selected_highlight`.
        let (start, end) = view.primary().range();
        let current = found.at.binary_search(&(start, end)).is_ok().then_some(start);
        let colors = (g.scroll_highlight, g.scroll_selected_highlight);
        for rail in [map.as_ref(), bar.as_ref()].into_iter().flatten() {
            draw_match_marks(&full_painter, colors, current, rail, doc, folds, visible_count, found);
        }
    }

    // The horizontal scrollbar, overlaid on the bottom of the text rather than
    // taking height from it: the content width is measured from the lines that
    // are on screen, so a bar that changed the layout would change what it was
    // measuring.
    let hrail = HRail::layout(&m, gutter_w, state.theme().metrics.scrollbar_width, text_right, scroll_x, view_cols, &layout)
        .filter(|_| !wraps);
    if let Some(hrail) = &hrail {
        draw_hscrollbar(&full_painter, g, hrail);
    }

    // The line under the pinned headers says how many of them there may be.
    // Before the wheel, which goes on scrolling the text from over it.
    let under_headers = (!sticky.is_empty()).then(|| {
        let line = top + sticky.len() as f32 * row_h;
        let grip = state.metrics().grip * 0.5;
        let rect = Rect::from_min_max(Pos2::new(rect.left(), line - grip), Pos2::new(text_right, line + grip));
        ui.interact(rect, ui.scope_id().with(("sticky_grip", tab)), egui::Sense::click_and_drag() - egui::Sense::FOCUSABLE)
    });
    if let Some(handle) = &under_headers {
        if handle.hovered() || handle.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
        }
        let most = view.prefs.sticky_header_lines(state.settings_for(state.syntax_of(view.doc)));
        let began = handle.id.with("began");
        if handle.drag_started_by(egui::PointerButton::Primary) {
            ui.data_mut(|d| d.insert_temp(began, (sticky.len(), most)));
        }
        if handle.dragged_by(egui::PointerButton::Primary)
            && let Some(pos) = handle.interact_pointer_pos()
            && let Some(from) = ui.data(|d| d.get_temp::<(usize, usize)>(began))
        {
            let wanted = ((pos.y - top) / row_h).round().max(1.0) as usize;
            let lines = headers_dragged(from, wanted.min((rows_fit / 2).max(1)));
            if lines != most {
                actions.push(Action::SetStickyHeaderLines { view: tab, lines });
            }
        }
    }

    // ---- input ----------------------------------------------------------
    // The wheel, and the report is not allowed to swallow it. A box floating
    // over the text is a layer above, so egui hands it the pointer and the
    // view underneath stops being hovered — which would mean a report opened
    // under the cursor leaves the wheel doing nothing at all. It scrolls the
    // text instead, and the scroll takes the report with it.
    let over_report = report_here(state, ui, tab);
    if response.hovered() || over_report || under_headers.is_some_and(|handle| handle.hovered()) {
        // The wheel events themselves, not egui's smoothed delta: smoothing
        // spreads one notch over several frames and leaves the view parked on
        // a fraction of a line. A text editor scrolls by rows, not by pixels.
        // (Chords bound to the wheel were already consumed by the keymap, so
        // what is left here is plain scrolling.)
        let rows = (rect.height() / row_h).floor().max(1.0);
        let (dx, dy) = ui.input(|i| {
            let mut d = Vec2::ZERO;
            for event in &i.events {
                let egui::Event::MouseWheel { unit, delta, .. } = event else {
                    continue;
                };
                d += match unit {
                    // A notch is already one "line"; three rows per notch is
                    // what every other editor does.
                    egui::MouseWheelUnit::Line => *delta * LINES_PER_NOTCH,
                    // A trackpad reports pixels.
                    egui::MouseWheelUnit::Point => {
                        Vec2::new(delta.x / char_w, delta.y / row_h)
                    }
                    egui::MouseWheelUnit::Page => *delta * rows,
                };
            }
            (-d.x, -d.y)
        });
        if state.settings().smooth_scrolling {
            let max_x = hrail.as_ref().map(|h| h.max_scroll).unwrap_or(0.0);
            let max_row = wrap.map_or(0, |width| tail_row(doc, folds, tab_width, width.max(1), bound_rows, max_scroll));
            actions.extend(glide(
                ui,
                tab,
                view,
                doc,
                folds,
                state.tab_width(doc),
                wrap,
                (dx, dy),
                (max_x, (max_scroll, max_row)),
            ));
        } else if dx != 0.0 || dy != 0.0 {
            // A touchpad says a fraction of a row at a time: what is not a whole
            // one yet waits for the next, so none is lost nor made up.
            let id = ui.scope_id().with(("scroll_rest", tab));
            let rest = ui.data(|d| d.get_temp::<Vec2>(id)).unwrap_or_default() + Vec2::new(dx, dy);
            let step = rest.round();
            ui.data_mut(|d| d.insert_temp(id, rest - step));
            if step != Vec2::ZERO {
                actions.push(Action::Scroll { tab, dx: step.x, dy: step.y });
            }
        }
    }

    // A link the pointer is on with the modifier held: underlined, and a
    // pointing hand, because it is about to behave like a link and the text
    // has to say so before the click rather than after it.
    let link = link_under(
        state,
        ui,
        &response,
        tab,
        doc,
        &layout,
        &m,
        gutter_w,
        &mut actions,
    );
    if let Some((start, end, _)) = &link {
        underline(&painter, &m, &layout, (*start, *end), theme.accent, Underline::Plain);
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    // A colour the pointer is on with the same modifier held, marked the same
    // way and for the same reason: it is about to open the wheel instead of
    // moving the caret, and the text has to say so before the click. The
    // modifier is what keeps a click on a hex value in a file being a click on
    // text — the swatch is a *preview*, and a preview that swallowed presses
    // would make a stylesheet awkward to edit.
    let swatch = swatch_under(state, ui, &response, doc, &layout, &m, gutter_w);
    if let Some((start, end)) = swatch {
        underline(&painter, &m, &layout, (start, end), theme.accent, Underline::Plain);
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    // The minimap's left edge resizes it, the way the sidebar's does. Before
    // the rail's own input, and it swallows the press: the edge is a handle
    // first and a piece of the diagram second.
    let mut on_rail = false;
    if let Some(rail) = map.as_ref() {
        let grip_w = state.metrics().grip;
        let grip = Rect::from_min_max(
            Pos2::new(rail.rect.left() - grip_w * 0.5, rail.rect.top()),
            Pos2::new(rail.rect.left() + grip_w * 0.5, rail.rect.bottom()),
        );
        let handle = ui.interact(
            grip,
            ui.scope_id().with(("minimap_grip", tab)),
            egui::Sense::click_and_drag(),
        );
        if handle.hovered() || handle.dragged() {
            // The cursor is the whole hint, here as at the sidebar's edge: a
            // rule lit up along the edge under the pointer says a second time
            // what the pointer already says, and it says it *over the document*
            // — a line down the text that is not in the text.
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        if handle.dragged()
            && let Some(pos) = handle.interact_pointer_pos() {
                // The strip's right edge is fixed — the window's, or the bar's
                // left edge when one is drawn beside it — so the width is
                // simply how far the pointer is from it, with no grab offset to
                // remember.
                actions.push(Action::SetMinimapWidth(rail.rect.right() - pos.x));
            }
        on_rail |= handle.dragged() || handle.clicked();
    }

    // The rails get first refusal on a press: a drag that started on one keeps
    // scrolling even when the pointer wanders back over the text.
    // The bar first: it is the one at the edge, and each strip answers only for
    // its own column, so a press reaches at most one of them anyway.
    for rail in [bar.as_ref(), map.as_ref()].into_iter().flatten() {
        if let Some(action) = rail_input(ui, &response, rail, tab, view) {
            actions.push(action);
            on_rail = true;
        }
    }
    if let Some(hrail) = &hrail
        && let Some(action) = hrail_input(ui, &response, hrail, tab, view) {
            actions.push(action);
            on_rail = true;
        }

    // The arrow in the gutter, and the mark left in the text where a block was
    // folded away. Both say the same thing, so both resolve the same command —
    // a chord, a menu entry and these two arrows are one behaviour, and a
    // mousemap that moves "toggle fold" moves the arrows with it.
    //
    // It takes the press before the text does, the way the rails do: the column
    // is a control, and a click on a control is not a click on the line behind
    // it.
    //
    // *Which press* is the point. Whether this gesture belongs to an arrow is
    // decided when the button goes down and remembered for the rest of it, in
    // egui's transient memory like the other properties of a gesture — because
    // a selection dragged out of the text and up into the gutter passes over
    // this column on its way, and asking where the pointer is *now* would stop
    // that drag dead at the arrows. It is also why the command fires on the
    // press rather than on the click: a control acts when it is pressed, and a
    // press that egui reports as both a drag and a click would otherwise fold
    // and unfold in one gesture.
    let fold_press = response.id.with("fold_press");
    if let Some(pos) = response.interact_pointer_pos().filter(|_| !on_rail) {
        let arrow = (fold_w > 0.0
            && pos.x >= rect.left() + fold_x
            && pos.x < rect.left() + gutter_edge)
            .then(|| {
                let rel = (pos.y - m.top) / m.row_h + m.frac;
                let row = layout.rows.get(rel.max(0.0).floor() as usize)?;
                let entry = &layout.lines[row.line];
                // Only where there is an arrow to hit. Elsewhere in the column
                // the press belongs to the gutter, which selects the line.
                let has = entry.folded.is_some()
                    || layout.foldable(row.line, &doc.text, state.tab_width(doc))
                    || doc.heads_block(entry.line);
                has.then_some(entry.start)
            })
            .flatten();
        let mark = fold_marks
            .iter()
            .find(|(r, _)| r.contains(pos))
            .map(|(_, line)| doc.line_range(*line).0);
        let down = ui.input(|i| i.pointer.button_pressed(egui::PointerButton::Primary));
        if let Some(at) = arrow.or(mark).filter(|_| down) {
            ui.data_mut(|d| d.insert_temp(fold_press, true));
            let clicked = crate::keymap::command::Target::Char { view: tab, pos: at };
            let command = match ui.input(|i| i.modifiers.alt) {
                true => crate::keymap::command::Command::ToggleFoldInside,
                false => crate::keymap::command::Command::ToggleFold,
            };
            if let Some(action) = command.to_action_for(state, &clicked) {
                actions.push(action);
            }
        }
    }
    // And the rest of that gesture is the arrow's, wherever the pointer wanders
    // to: no caret is placed by it, and no selection is dragged out of it.
    on_rail |= ui.data(|d| d.get_temp::<bool>(fold_press)) == Some(true);

    // A click that landed on one of the prose checker's marks, which asks about
    // the mark — the same question resting on it asks, answered without the
    // wait, because a click is someone who has already decided to ask.
    //
    // Kept here rather than pushed where it is noticed: the report on screen
    // answers a press outside itself with `CloseReport`, and that press is this
    // one. Both actions are drained in the order they were pushed, so this has
    // to go in after the box has had its say or the box would close on the very
    // click that opened it.
    let mut clicked_mark: Option<Action> = None;
    if let Some(pos) = response.interact_pointer_pos().filter(|_| !on_rail) {
        clicked_mark = page.press(ui, pos, &Under { sticky: &sticky, link: link.as_ref(), swatch }, &mut actions);
    }

    // The arrow has had the whole gesture. Cleared *here* rather than where it
    // is set, because the frame that releases the button is the frame egui
    // reports the click on: clearing it up there would hand that click straight
    // to the gutter behind the arrow, which selects the line — which is exactly
    // what a press on the arrow was supposed not to do.
    //
    // On "the button is not down" rather than on the release event, so a
    // release that never arrives — the window losing focus mid-press — cannot
    // leave the flag set and swallow the next press.
    if !ui.input(|i| i.pointer.button_down(egui::PointerButton::Primary)) {
        ui.data_mut(|d| d.remove::<bool>(fold_press));
    }

    actions.extend(page.dropped(ui));

    // An I-beam over the text, an arrow over the gutter and the rails: the
    // pointer says what a press would do.
    // And a pointing hand over an arrow that would fold something, so the
    // column says it can be pressed before it is.
    if fold_hover.is_some_and(|line| {
        folds.fold_at(line).is_some()
            || crate::state::fold::foldable(&doc.text, state.tab_width(doc), line)
            || doc.heads_block(line)
    }) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if let Some(pos) = response.hover_pos() {
        let over_text = pos.x >= rect.left() + gutter_w
            && pos.x < text_right
            && !hrail.as_ref().map(|h| h.rect.contains(pos)).unwrap_or(false);
        // What is selected and being dragged has a pointer of its own.
        let is_carrying = response.dragged_by(egui::PointerButton::Primary) && ui.data(|d| d.get_temp::<usize>(response.id.with(CARRY))).is_some();
        if over_text && link.is_none() && !is_carrying {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
        }
    }

    // The editor's menu acts on the document in this tab, and a right click
    // opens it wherever it lands — including on one of the prose checker's
    // marks. A squiggle used to swallow the right click and put its own box up
    // instead, which cost the menu on exactly the words where "Cut" and "Select
    // Word" are as wanted as anywhere else. The report is a *left* click on the
    // mark, which is the shorter gesture and the one the underline invites; the
    // menu still offers it by name, and the entry is only there when the word
    // under the pointer has a complaint, because `show_report` resolves to
    // nothing when it does not.
    //
    // The character is remembered from the press rather than read now: by the
    // time the menu is up the pointer has moved onto it, and the entries have
    // to be about where the click landed.
    let menu_at = response.id.with("menu_at");
    if response.secondary_clicked()
        && let Some(pos) = response.interact_pointer_pos() {
            let pos = Pos2::new(pos.x.min(text_right - 1.0), pos.y);
            let at = match pos.x >= rect.left() + gutter_w {
                true => layout.char_at(&m, pos),
                false => doc.line_range(layout.line_at(&m, pos)).0,
            };
            ui.data_mut(|d| d.insert_temp(menu_at, at));
        }
    let clicked_char = ui.data(|d| d.get_temp::<usize>(menu_at));
    let target = match clicked_char {
        Some(pos) => crate::keymap::command::Target::Char { view: tab, pos },
        None => crate::keymap::command::Target::None,
    };
    // A document you cannot edit gets the widget's menu instead of the
    // editor's: a hover, a list of places, a scope name — text the editor is
    // *showing*. Cut, Paste, Toggle Comment and the rest are twenty entries
    // that would all mean nothing there, and a menu of things that do nothing
    // is worse than the two that do: take a copy of these words, or go and look
    // them up. A file is a file wherever it is shown, and keeps the editor's
    // own menu.
    let menu = match doc.read_only {
        true => crate::user::menus::MenuId::Widget,
        false => crate::user::menus::MenuId::Editor,
    };
    // A key opens it under the primary caret, there being one menu.
    let is_asked = cx.is_active_tab && state.win().is_menu_due && state.win().pane == crate::state::window::Pane::Editor;
    let caret = is_asked.then(|| view.cursor());
    let target = caret.map_or(target, |pos| crate::keymap::command::Target::Char { view: tab, pos });
    let under = caret.map(|pos| {
        let at = layout.caret(&m, pos.min(doc.len_chars())).map(|(index, x)| {
            Pos2::new(x, top + (index as f32 + 1.0 - frac) * row_h)
        });
        at.filter(|at| rect.contains(*at)).unwrap_or(rect.min + Vec2::new(gutter_w, row_h))
    });
    if let Some(pos) = caret {
        ui.data_mut(|d| d.insert_temp(menu_at, pos));
    }
    crate::ui::context_menu::attach(state, &response, menu, || target, under.map(crate::ui::context_menu::Asked::ByKey), &mut actions);

    // And not while the *sidebar* has the keyboard: the tree's map claims the
    // chords it wants, but a letter is not a chord — held on to here it would
    // be typed into the document behind a user who is looking at the file
    // tree. So the editor gives the keyboard up for as long as the other half
    // has it, and takes it back the moment the pane does.
    if cx.is_active_tab && state.win().pane == crate::state::window::Pane::Editor {
        // The text area is a focusable widget like any other, and while it is
        // the view being typed into it holds egui's keyboard focus: without
        // that, egui has nowhere to send Tab and hands it to its own focus
        // navigation, so a Tab in the code jumped the keyboard onto the first
        // button in the window instead of indenting. Taken only when nothing
        // else has asked for it — a search box that has the keyboard keeps it.
        let id = response.id;
        if ui.memory(|mem| mem.focused()).is_none() {
            ui.memory_mut(|mem| mem.request_focus(id));
        }
        // And these keys are the editor's, not navigation: Tab indents, the
        // arrows move carets, Escape collapses them. The filter only binds
        // from the second frame of focus, which is why it is set every frame
        // rather than once when focus is taken.
        ui.memory_mut(|mem| {
            mem.set_focus_lock_filter(
                id,
                egui::EventFilter {
                    tab: true,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: true,
                },
            );
        });
        actions.extend(typed(cx, ui, id, tab, view, doc));
        if cfg!(all(unix, not(target_os = "macos"))) {
            offer_selection(ui, tab, view, doc);
        }
    } else {
        // A view that is no longer the one being typed into gives the keyboard
        // back the moment it stops being it — a popup that opens over this one,
        // or a dialog whose buttons are the thing to Tab between, would
        // otherwise be talking to a text area that still held the focus.
        ui.memory_mut(|mem| mem.surrender_focus(response.id));
    }

    actions.extend(hover_watch(cx, ui, &response, tab, doc, &layout, &m, gutter_w, marks_w));
    actions.extend(occurrence_watch(cx, ui, response.id, tab));
    actions.extend(decoration_watch(cx, ui, tab, &layout, rows_fit));

    // Anything this view opened hangs off the character it was asked about,
    // and draws through this very function: a popup is a view like any other,
    // so one opened from inside a popup paints itself the same way.
    if let Some(popup) = state.popup_for(tab) {
        let caret = layout
            .caret(&m, popup.anchor.min(doc.len_chars()))
            .map(|(index, x)| (x, top + index as f32 * row_h - frac * row_h));
        let anchor = crate::ui::popup::anchor_at(rect, gutter_w, caret, row_h);
        actions.extend(crate::ui::popup::show(cx, ui, popup, anchor));
    }

    // And the prose checker's report, which hangs off a character in the same
    // way and is drawn from here for the same reason: this is where the
    // character's place on screen is known. It is only drawn while there is
    // still something to report — a word edited away takes its report with it.
    // And the colour wheel, which hangs off the value it is editing in exactly
    // the same way. It stays up while the buffer is edited under it — that is
    // what it is doing — so it is placed against the range it holds rather
    // than against anything looked up again.
    if let Some(pick) = state.win().picker.as_ref().filter(|p| p.view == tab) {
        let caret = layout
            .caret(&m, pick.anchor().min(doc.len_chars()))
            .map(|(index, x)| (x, top + index as f32 * row_h - frac * row_h));
        let anchor = crate::ui::popup::anchor_at(rect, gutter_w, caret, row_h);
        actions.extend(crate::ui::color::show(state, ui, pick, anchor));
    }

    // And the list of what could be typed, which hangs off the first character
    // of the word being typed rather than off the caret: the names stand under
    // what is being typed towards them. Drawn from here for the same reason
    // everything else here is — this is where a character's place on screen is
    // known — and only in the view it belongs to.
    if let Some((_, start)) = state.completion_anchor().filter(|(v, _)| *v == tab) {
        let caret = layout
            .caret(&m, start.min(doc.len_chars()))
            .map(|(index, x)| (x, top + index as f32 * row_h - frac * row_h));
        let anchor = crate::ui::popup::anchor_at(rect, gutter_w, caret, row_h);
        actions.extend(crate::ui::completion::show(state, ui, tab, anchor, row_h));
    }

    if let Some(report) = state.win().report.as_ref().filter(|r| r.view == tab)
        && let Some(correction) = doc.correction_at(report.at) {
            let caret = layout
                .caret(&m, report.at.min(doc.len_chars()))
                .map(|(index, x)| (x, top + index as f32 * row_h - frac * row_h));
            let anchor = crate::ui::popup::anchor_at(rect, gutter_w, caret, row_h);
            actions.extend(crate::ui::report::show(state, ui, report, correction, anchor));
        }
    actions.extend(clicked_mark);

    // Follow the caret. The editor cannot mutate scroll, so it asks.
    //
    // Where the caret is comes out of the layout that was just painted, not out
    // of its line number: under wrapping a document line says nothing about how
    // many rows stand above it, which is exactly how toggling word wrap used to
    // leave the caret off the bottom of a view that thought it was showing it.
    //
    // And it is asked on every frame the view is following, not only on the
    // frame a caret moved — the text moves under the caret too. Word wrap, the
    // zoom, the font, a window resized, a sidebar dragged wider: each of them
    // relays the rows without touching a caret, and the frame that lays them
    // out again is the one that can see the caret has gone off screen. While it
    // is on screen this costs one walk of the rows already laid out and asks
    // for nothing.
    // Rows the caret can be *seen* on, which is not `rows_fit`: the horizontal
    // scrollbar is overlaid on the bottom of the text rather than taking height
    // from it, so the last row that fits is a row with a bar across it. The
    // follow counts the rows that are clear — one fewer whenever the bar
    // reaches into the last one — or it parks the caret underneath it, which is
    // the caret being one row off screen as far as the eye is concerned.
    let clear = rect.bottom() - top - hrail.as_ref().map_or(0.0, |rail| rail.rect.height());
    actions.extend(page.follow(clear, (at, rail_max), view_cols, (sticky.len(), sticky_most)));

    actions
}

/// The rows a frame goes up by, at most, with a selection held above the page.
const MOST_DRAGGED: f32 = 3.0;
/// Where in what is selected the button went down, while it is.
const CARRY: &str = "carry";

/// The columns scrolled off with the caret at `col` in view: as they are where it
/// is, and the fewest that show it but where it came to the left at a leap. Then
/// the start of its line is shown too, if both fit.
fn across_to(col: f32, scroll_x: f32, view_cols: f32) -> f32 {
    let right = view_cols - 3.0;
    if col < scroll_x && col <= right {
        0.0
    } else if col < scroll_x + 2.0 {
        (col - 2.0).max(0.0)
    } else if col > scroll_x + right {
        col - right
    } else {
        scroll_x
    }
}

/// How many headers may be pinned once the line under them is dragged to
/// `wanted` of them. `from` is how many there were and how many there might
/// have been: back where it began is that again, and past what the text has to
/// pin only ever allows more.
fn headers_dragged((pinned, most): (usize, usize), wanted: usize) -> usize {
    let most = match wanted < pinned {
        true => wanted,
        false if wanted == pinned => most,
        false => most.max(wanted),
    };
    let range = crate::user::settings::STICKY_HEADER_LINES;
    most.clamp(*range.start(), *range.end())
}

/// What every layer of a frame is drawn from: worked out once at the top of
/// `draw`, and only read after.
struct Page<'a> {
    state: &'a crate::state::AppState,
    theme: &'a Theme,
    scheme: &'a crate::user::color_scheme::ColorScheme,
    g: &'a crate::user::color_scheme::Globals,
    metrics: &'a crate::user::theme::Metrics,
    tab: TabId,
    view: &'a EditorView,
    doc: &'a Document,
    chrome: Chrome,
    folds: &'a crate::state::fold::Folds,
    response: &'a egui::Response,
    layout: &'a Layout,
    m: &'a Metrics,
    font: &'a FontId,
    painter: &'a egui::Painter,
    /// For what reaches the edges of a popup, past the text's own clip.
    band_painter: &'a egui::Painter,
    carets: &'a [Caret],
    highlights: Option<&'a crate::syntax::HighlightMap>,
    rect: Rect,
    inset: crate::user::theme::Edges,
    gutter_w: f32,
    gutter_edge: f32,
    text_right: f32,
    row_h: f32,
    char_w: f32,
    top: f32,
    frac: f32,
    lead: f32,
    scroll_x: f32,
    wraps: bool,
    wrap: Option<usize>,
    tab_width: usize,
    /// The caret the view follows, and its line.
    cursor: usize,
    cursor_line: usize,
    has_keyboard: bool,
}

/// What is marked in the text of a frame, in characters of the document.
struct Marks<'a> {
    matched: &'a [(usize, usize)],
    brackets: &'a [usize],
    /// Those round a caret that touches none.
    around: &'a [usize],
    tag_names: &'a [(usize, usize)],
    /// The symbol a jump landed on.
    symbol: Option<(usize, usize)>,
    /// Whether the carets' lines wear the current-line band.
    banding: bool,
}

/// The columns of the gutter: which there are, how wide, and where.
struct Columns<'a> {
    banding: bool,
    numbers: bool,
    numbers_w: f32,
    results: Option<&'a crate::state::linked::Linked>,
    diag_w: f32,
    fold_w: f32,
    diag_x: f32,
    numbers_x: f32,
    fold_x: f32,
    fold_hover: Option<usize>,
}

/// One row being drawn: the part of a line it shows, and where.
struct RowAt<'a> {
    line: &'a LineLayout,
    y: f32,
    range: (usize, usize),
    /// The column its left edge is at.
    base: f32,
}

/// What the pointer is over, when it is pressed.
struct Under<'a> {
    /// The lines of the headers pinned at the top.
    sticky: &'a [usize],
    link: Option<&'a (usize, usize, crate::state::document::LinkTarget)>,
    swatch: Option<(usize, usize)>,
}

impl Page<'_> {
    fn severity(&self, severity: Severity) -> Color32 {
        self.scheme.severity(severity).unwrap_or(self.theme.severity(severity))
    }

    /// The rows of text: what is behind them, what marks them, and the text. Answers where
    /// the folded blocks are marked, at most one a row.
    fn rows(&self, marks: &Marks) -> Vec<(Rect, usize)> {
        let Page { state, scheme, g, view, doc, layout, m, font, painter, carets, highlights, rect, gutter_edge, row_h, char_w, top, frac, lead, scroll_x, tab_width, has_keyboard, .. } = *self;
        let guides = view.prefs.indent_guides(state.settings_for(state.syntax_of(view.doc))).then(|| indents(layout));
        let tab_stop = tab_width.max(1) as u32;
        let active = guides.as_deref().map(|guides| active_guides(layout, guides, carets, tab_stop)).unwrap_or_default();
        let settings = state.settings_for(state.syntax_of(view.doc));
        let hints: &[(usize, String)] = match view.prefs.inlay_hints(settings) {
            true => &view.hints,
            false => &[],
        };
        let meant: &[Meant] = match view.prefs.semantic_colors(settings) {
            true => &view.meant,
            false => &[],
        };
        let Marks { matched, brackets, around, tag_names, symbol: symbol_mark, banding } = *marks;
        let mut fold_marks: Vec<(Rect, usize)> = Vec::new();
    for (index, row) in layout.rows.iter().enumerate() {
        let y = top + index as f32 * row_h - frac * row_h;
        if y > rect.bottom() {
            break;
        }
        let line = &layout.lines[row.line];
        let (row_start, row_end) = row.range;
        // Absolute character range of this visual row.
        let (abs_start, abs_end) = (line.start + row_start, line.start + row_end);
        let n = line.end - line.start;
        let base = line.base(row_start) as f32;
        let x_of = |offset: usize| m.text_x0 + (line.col(offset) as f32 - base) * char_w;
        let at = RowAt { line, y, range: row.range, base };

        // The carets whose range reaches this row, and only those.
        let touching = carets_touching(carets, abs_start, abs_end);

        // Current-line band, one per caret: every caret is a cursor, so every
        // caret's line is a current line. On a wrapped line every one of its
        // rows is banded, which is what makes it read as one line. It stays up
        // under a selection — the selection paints over it, so a caret's line
        // never goes dark. Bounded by the carets that reach this line, found
        // by binary search, so a caret per line costs one band per row.
        let on_current_line = || in_play(carets, line.start, line.end);
        self.wash(&at);
        if banding && on_current_line() {
            painter.rect_filled(
                Rect::from_min_size(
                    Pos2::new(rect.left() + gutter_edge, y),
                    Vec2::new(rect.width() - gutter_edge, row_h),
                ),
                0.0,
                g.line_highlight,
            );
        }

        // What each run of this row is drawn like. Worked out before anything
        // is painted under the text, because a rule's background goes under the
        // selection and its foreground over it.
        let selections: Vec<(usize, usize)> = touching.map(|c| c.range()).collect();
        // One that is a place and no text is on the row it stands at.
        let is_past = |at: usize, end: usize| end > abs_start || at == end && end == abs_start;
        let first = matched.partition_point(|&(at, end)| !is_past(at, end));
        let mut row_matches: Vec<(usize, usize)> =
            matched[first..].iter().copied().take_while(|&(at, _)| at <= abs_end).collect();
        // A tab of find results marks what its query matches in the lines of
        // files it shows, as the search under the tab bar does, worked out from
        // the text as it is now: edited or not, the marks never disagree with the line.
        if let Some(found) = doc.linked.as_deref()
            && let Some((excerpt, _)) = found.line_in(&doc.text, line.line)
        {
            // A match that may cross lines is looked for from the start of an
            // earlier line, and as far as the lines shown of the file go.
            let crosses_lines = found.pattern.crosses_lines();
            let (start, end) = match crosses_lines {
                true => found.block(excerpt),
                false => crate::state::needle::content_range(&doc.text, line.line),
            };
            // A window around the row rather than the whole line: a result can
            // be a minified file's whole line, and only the row is drawn. A
            // match longer than the reach, cut by the window, is marked short.
            let near = abs_start.saturating_sub(FOUND_REACH).max(start);
            let from = if crosses_lines { doc.text.line_to_char(doc.text.char_to_line(near)) } else { near };
            let to = (abs_end + FOUND_REACH).min(end);
            if from < to {
                // A character more each side, so that neither cut looks like
                // the end of the line or of a word.
                let cut = from.saturating_sub(1).max(start);
                let window: String = doc.text.slice(cut..(to + 1).min(end)).chars().collect();
                row_matches.extend(
                    found
                        .pattern
                        .spans_from(&window, from - cut)
                        .into_iter()
                        .map(|(start, end)| (cut + start, cut + end))
                        .filter(|&(at, end)| is_past(at, end) && at <= abs_end),
                );
                row_matches.sort_unstable();
                row_matches.dedup();
            }
        }
        let told: Vec<Told> = doc
            .diagnostics_over(line.line)
            .filter(|item| item.unused || item.deprecated)
            .map(|item| Told {
                start: doc.char_of_lsp(item.line, item.start_u16),
                end: doc.char_of_lsp(item.end_line, item.end_u16),
                unused: item.unused,
                deprecated: item.deprecated,
            })
            .collect();
        let runs = text_runs(&RowText {
            scheme,
            doc,
            line,
            spans: highlights.map(|h| h.line(line.line)).unwrap_or(&[]),
            palette: highlights.and_then(|h| h.palette(scheme.key)),
            row: line.shown(row.range, scroll_x),
            selections: &selections,
            selection_fg: match has_keyboard {
                true => g.selection_foreground,
                false => g.inactive_selection_foreground,
            },
            brackets,
            around,
            tags: tag_names,
            matches: &row_matches,
            meant,
            told: &told,
        });
        for run in &runs {
            if let Some(bg) = run.drawn.bg {
                let (x1, x2) = (x_of(run.from), x_of(run.to));
                painter.rect_filled(Rect::from_min_max(Pos2::new(x1, y), Pos2::new(x2, y + row_h)), 0.0, bg);
            }
        }

        // The other places the search matches: the scheme's `find_highlight`
        // behind them and its `highlight` round them, the text in
        // `find_highlight_foreground` (the text pass). The match the carets
        // are on is a selection, drawn over this by the loop below, so "where
        // I am" and "where else it is" never look the same.
        for &(at, end) in &row_matches {
            let x1 = x_of(at.clamp(abs_start, abs_end) - line.start);
            let mut x2 = x_of(end.clamp(abs_start, abs_end) - line.start);
            // A break matched is seen as one selected is.
            if end > line.end && abs_end >= line.end {
                x2 += char_w * 0.5;
            }
            if at == end {
                x2 += char_w * 0.25;
            }
            if x2 > x1 {
                let band = Rect::from_min_max(Pos2::new(x1, y), Pos2::new(x2, y + row_h));
                painter.rect_filled(band, 0.0, g.find_highlight);
                painter.rect_stroke(band, 0.0, Stroke::new(1.0, g.highlight), egui::StrokeKind::Inside);
            }
        }

        // Selection bands, one per caret. A selection that continues past this
        // row covers the break, so extend it by one cell for a continuous look.
        let (fill, border) = match has_keyboard {
            true => (g.selection, g.selection_border),
            false => (g.inactive_selection, g.inactive_selection_border),
        };
        for &(sel_start, sel_end) in &selections {
            if sel_end <= abs_start || sel_start > abs_end {
                continue;
            }
            let s = sel_start.clamp(abs_start, abs_end) - line.start;
            let e = sel_end.clamp(abs_start, abs_end) - line.start;
            let x1 = x_of(s);
            let mut x2 = x_of(e);
            if sel_end > abs_end {
                x2 += char_w * 0.5;
            }
            if x2 > x1 {
                let band = Rect::from_min_max(Pos2::new(x1, y), Pos2::new(x2, y + row_h));
                // Shaped where the selection begins and ends; between, its rows are one.
                let (begins, ends) = (sel_start >= abs_start, sel_end <= abs_end);
                let corner = (g.selection_corner_style, g.selection_corner_radius);
                crate::ui::ink::panel(painter, band, corner, [begins, begins, ends, ends], fill, Stroke::new(g.selection_border_width, border));
            }
        }

        // A hairline down each level this line is indented past, under the
        // text: it is the shape of the block you are inside, which is a thing
        // to see out of the corner of an eye rather than a thing to read.
        // Bounded by the levels this line actually has, which is bounded by the
        // width of the window — a line indented past the right edge draws
        // nothing, because the guides past `base` are all that is on screen.
        if let Some(indent) = guides.as_ref().map(|g| g[row.line]) {
            let mut col = base as u32;
            // The first guide at or after this row's left edge: on an unwrapped
            // line that is column zero, and on a continuation row it is
            // wherever the row happens to start.
            if !col.is_multiple_of(tab_stop) {
                col += tab_stop - col % tab_stop;
            }
            // Column zero is not a level of indentation, it is the edge of the
            // text: a hairline there says nothing about the block this line is
            // in and runs down every line of the file. The first guide worth
            // drawing is the one at the first tab stop.
            if col == 0 {
                col = tab_stop;
            }
            while col < indent {
                let x = (m.text_x0 + (col as f32 - base) * char_w).round() + 0.5;
                let around = active.iter().filter(|a| a.lines.contains(&row.line));
                let color = around.fold(g.guide, |color, a| match col.cmp(&a.col) {
                    std::cmp::Ordering::Equal => g.active_guide,
                    std::cmp::Ordering::Less if color == g.guide => g.stack_guide,
                    _ => color,
                });
                painter.line_segment([Pos2::new(x, y), Pos2::new(x, y + row_h)], Stroke::new(1.0, color));
                col += tab_stop;
            }
        }

        // The matched brackets: a box in `brackets_background` where a scheme
        // asks for one, then marked as `brackets_options` say — an underline
        // here, a colour or a weight in the text pass below.
        for (at, is_around) in brackets.iter().map(|at| (*at, false)).chain(around.iter().map(|at| (*at, true))) {
            if at < abs_start || at >= abs_end {
                continue;
            }
            let s = at - line.start;
            let (x1, x2) = (x_of(s), x_of(s + 1));
            if x2 <= x1 {
                continue;
            }
            if g.brackets_background.a() > 0 && !is_around {
                painter.rect_filled(
                    Rect::from_min_max(Pos2::new(x1, y), Pos2::new(x2, y + row_h)),
                    0.0,
                    g.brackets_background,
                );
            }
            let (color, marks) = match is_around {
                true => (g.bracket_contents_foreground, g.bracket_contents_options),
                false => (g.brackets_foreground, g.brackets_options),
            };
            underline_at(painter, x1, x2, y + row_h - lead - 1.0, color, marks.underline);
        }

        self.text(&at, &runs);
        self.marks_on(&at, symbol_mark);

        // The mark that says a block was folded away here, at the end of the
        // line that is still on show. It is the only thing on the screen that
        // says the lines are missing rather than gone, so it is drawn *in the
        // text*, where the eye reading the line will meet it — the arrow in the
        // gutter is off in the margin and says the same thing to nobody who is
        // reading the code.
        //
        // Clickable, and remembered as a rect rather than worked out again from
        // the pointer: the press that lands on it is answered next to the one
        // that lands on the arrow, so the two behave alike.
        if line.folded.is_some() && row_end == n {
            let x = x_of(n) + char_w * 0.5;
            let w = char_w * 2.5;
            let mark = Rect::from_min_size(
                Pos2::new(x, y + lead * 0.5 + 1.0),
                Vec2::new(w, (row_h - lead - 2.0).max(4.0)),
            );
            painter.rect_filled(mark, state.metrics().rounding(state.metrics().row_rounding), g.selection);
            crate::ui::ink::mark(painter, mark.center(), crate::ui::icon::FOLDED, w.min(row_h), g.fold_marker);
            fold_marks.push((mark, line.line));
        } else if !hints.is_empty() && row_end == n {
            // At the end of the line and not where they belong, so what they
            // say moves nothing that is really there.
            let first = hints.partition_point(|(at, _)| *at < line.start);
            let mut x = x_of(n) + char_w * 2.0;
            for (_, label) in hints[first..].iter().take_while(|(at, _)| *at <= line.end) {
                let drawn = painter.text(Pos2::new(x, y + lead), Align2::LEFT_TOP, label, font.clone(), g.gutter_foreground);
                x = drawn.right() + char_w * 2.0;
            }
        }
    }
        fold_marks
    }

    /// What a complaint at the top of a hover is coloured by.
    fn wash(&self, row: &RowAt) {
        let Page { metrics, doc, chrome, band_painter, rect, inset, gutter_edge, row_h, top, .. } = *self;
        let RowAt { line, y, range: (_, row_end), .. } = *row;
        let n = line.end - line.start;
        let bleed = chrome.is_bare();
        // A severity wash, under everything else on the row: what a complaint
        // at the top of a hover is coloured by, so an error and a hint are told
        // apart by the colour of the block rather than by reading the word at
        // the front of the sentence. Bands are sorted and disjoint, so the one
        // covering this line is found by binary search — a document with a
        // hundred complaints costs one lookup per row on screen.
        if !doc.bands.is_empty() {
            let found = doc
                .bands
                .binary_search_by(|b| {
                    if line.line < b.from {
                        std::cmp::Ordering::Greater
                    } else if line.line >= b.to {
                        std::cmp::Ordering::Less
                    } else {
                        std::cmp::Ordering::Equal
                    }
                })
                .ok();
            if let Some(band) = found.and_then(|i| doc.bands.get(i)) {
                // Out to the border of the box, and — for the row against an
                // edge of it — up to that edge as well. The text of a bare view
                // is inset by `popup_padding` (see `inset` above), so a wash
                // that stopped where the text stops would leave a hairline of
                // page between the complaint and the frame on three sides, and
                // the complaint would read as a coloured rectangle floating in
                // the popup rather than as the popup's own headline. Only when
                // the row really is against the edge: scrolled, the text runs
                // under the inset and the wash goes with it.
                let (mut y0, mut y1) = (y, y + row_h);
                let mut corners = egui::CornerRadius::ZERO;
                let r = metrics.rounding(metrics.popup_rounding).nw;
                if bleed {
                    // The block keeps the box's padding under its last line,
                    // exactly as it keeps it above its first and at both sides:
                    // a complaint is a thing written *in* a coloured block, and
                    // a block whose colour stopped at the descenders read as a
                    // highlighter pen drawn over the words. It grows into the
                    // blank line that follows — which is one line and stays
                    // one — so the answer under it is not pushed anywhere.
                    if line.line + 1 == band.to && row_end >= n {
                        y1 += inset.bottom;
                    }
                    if (y - top).abs() < 0.5 {
                        y0 = rect.top();
                        // The box's own corners, or the wash would square off
                        // the two the frame rounded and stand a shade outside
                        // its border.
                        corners.nw = r;
                        corners.ne = r;
                    }
                    if y1 >= rect.bottom() - inset.bottom - 0.5 {
                        y1 = rect.bottom();
                        corners.sw = r;
                        corners.se = r;
                    }
                }
                band_painter.rect_filled(
                    Rect::from_min_max(
                        Pos2::new(rect.left() + gutter_edge, y0),
                        Pos2::new(rect.right(), y1),
                    ),
                    corners,
                    self.severity(band.severity).gamma_multiply(BAND_WASH),
                );
            }
        }
    }

    /// The text of a row, and what stands for the characters that draw nothing.
    fn text(&self, row: &RowAt, runs: &[Run]) {
        let Page { theme, g, m, font, painter, row_h, char_w, lead, .. } = *self;
        let RowAt { line, y, range: (row_start, row_end), base } = *row;
        // Text, one draw call per run drawn alike, clipped to this row.
        //
        let chars = &line.chars;
        // The columns as the text pass draws them: a grapheme drawn on its own
        // is a blank in the run around it.
        let run_text = |a: usize, b: usize| -> String {
            chars[a..b.min(chars.len())]
                .iter()
                .map(|&c| if c == CLUSTERED { ' ' } else { c })
                .collect()
        };
        for run in runs {
            let (from, to) = (run.from, run.to);
            let (a, b) = (line.col(from) as usize, line.col(to) as usize);
            if b <= a || a >= chars.len() {
                continue;
            }
            let Drawn { fg: color, font: style, .. } = run.drawn;
            let text = run_text(a, b);
            let at = Pos2::new(m.text_x0 + (a as f32 - base) * char_w, y + lead);
            if !text.trim().is_empty() {
                glyphs(painter, at, Align2::LEFT_TOP, &text, font, color, style);
            }
            // Each in the middle of its columns, in the run's colour — which a
            // colour emoji keeps its own colours through.
            let clusters = &line.clusters;
            let first = clusters.partition_point(|c| (c.col as usize) < a);
            for cluster in clusters[first..].iter().take_while(|c| (c.col as usize) < b) {
                let mid = cluster.col as f32 + cluster.width as f32 / 2.0 - base;
                glyphs(painter, Pos2::new(m.text_x0 + mid * char_w, y + lead), Align2::CENTER_TOP, &cluster.text, font, color, style);
            }
            if run.drawn.struck {
                let x2 = m.text_x0 + (b as f32 - base) * char_w;
                let middle = y + row_h * 0.5;
                painter.line_segment([Pos2::new(at.x, middle), Pos2::new(x2, middle)], Stroke::new(1.0, color));
            }
            if style.underline != Underline::None {
                let x2 = m.text_x0 + (b as f32 - base) * char_w;
                underline_at(painter, at.x, x2, y + row_h - lead - 1.0, color, style.underline);
            }
        }

        // What the text pass left blank: the name of a character that draws
        // nothing, and the dots and arrows standing in for whitespace when
        // those are asked for. Clipped to this row's columns, so a run of dots
        // that a wrap cut in half is drawn in the halves it was cut into.
        //
        // Bounded by the marks of one line — runs of spaces are one mark each,
        // so an indented line of code is a handful — and only ever on a line
        // that has any, which for most files is none.
        if !line.marks.is_empty() {
            let first = line.col(row_start);
            let last = line.col(row_end);
            for mark in &line.marks {
                let width = mark.text.chars().count() as u32;
                if mark.col >= last || mark.col + width <= first {
                    continue;
                }
                let from = first.saturating_sub(mark.col);
                let at = mark.col + from;
                let text: String = mark
                    .text
                    .chars()
                    .skip(from as usize)
                    .take((last - at) as usize)
                    .collect();
                painter.text(
                    Pos2::new(m.text_x0 + (at as f32 - base) * char_w, y + lead),
                    Align2::LEFT_TOP,
                    text,
                    font.clone(),
                    match mark.kind {
                        MarkKind::Named => theme.invisible,
                        MarkKind::Blank => g.invisibles,
                    },
                );
            }
        }
    }

    /// What is drawn on the text of a row: swatches, and what the servers say.
    fn marks_on(&self, row: &RowAt, symbol_mark: Option<(usize, usize)>) {
        let Page { state, theme, scheme, g, doc, m, painter, highlights, row_h, char_w, lead, .. } = *self;
        let RowAt { line, y, range: (row_start, row_end), base } = *row;
        let n = line.end - line.start;
        let x_of = |offset: usize| m.text_x0 + (line.col(offset) as f32 - base) * char_w;
        let swatches = state.settings().color_preview;
        // The swatch: the colour a value says, drawn along the bottom of the
        // row for exactly the columns the value occupies.
        //
        // Nothing is computed here. The runs and their colours came off the
        // colourer with the highlights — one walk of the line, which had
        // already happened — and a row finds its own by binary search, so this
        // is a rectangle per colour on screen and no more. Whether it is drawn
        // at all is this window's answer (`color_preview`); the runs are the
        // document's, and the other window may be showing them or not.
        if swatches {
            let swatch = |start: usize, end: usize, [r, g, b, a]: [u8; 4]| {
                let (s, e) = (start.clamp(row_start, row_end), end.clamp(row_start, row_end));
                if e <= s {
                    return;
                }
                let h = theme.metrics.color_swatch_height;
                let bar = Rect::from_min_max(
                    Pos2::new(x_of(s), y + row_h - h),
                    Pos2::new(x_of(e), y + row_h),
                );
                painter.rect_filled(bar, 0.0, Color32::from_rgba_unmultiplied(r, g, b, a));
                // A hairline around it, because the two colours a swatch most
                // needs to show are the ones that vanish into a background:
                // white on a light scheme, and anything transparent, which is
                // the background itself. Half way between the page's two
                // colours, so it shows on either.
                painter.rect_stroke(
                    bar,
                    0.0,
                    Stroke::new(1.0, scheme.globals().gutter_foreground),
                    egui::StrokeKind::Inside,
                );
            };
            let read = highlights.map_or(&[][..], |colors| colors.colors_on(line.line));
            for run in read {
                swatch(run.start as usize, run.end as usize, run.value.rgba);
            }
            // The server's, where the text says none by itself: a variable, a
            // colour function of some other language.
            for tint in doc.tints_on(line.start, line.end) {
                let (start, end) = (tint.start.saturating_sub(line.start), tint.end.min(line.end) - line.start);
                if !read.iter().any(|run| (run.start as usize) < end && start < run.end as usize) {
                    swatch(start, end, tint.rgba);
                }
            }
        }

        // Diagnostic underlines, for the part of the range on this row.
        {
            // One that is only drawn faded or struck through has said all of it.
            let quiet = |item: &&crate::state::document::Diagnostic| {
                item.severity == Severity::Hint && (item.unused || item.deprecated)
            };
            for item in doc.diagnostics_over(line.line).filter(|item| !quiet(item)) {
                let goes_on = item.line != line.line;
                let s = match goes_on {
                    false => doc.char_of_lsp(item.line, item.start_u16) - line.start,
                    true => line.text_from(),
                };
                let e = if item.end_line == line.line {
                    doc.char_of_lsp(item.end_line, item.end_u16) - line.start
                } else {
                    n
                };
                if goes_on && e <= s {
                    continue;
                }
                let Some((s, e)) = mark_on_row(s, e, n, (row_start, row_end)) else {
                    continue;
                };
                let x1 = x_of(s);
                let x2 = x_of(e);
                let color = self.severity(item.severity);
                painter.line_segment(
                    [
                        Pos2::new(x1, y + row_h - lead - 1.5),
                        Pos2::new(x2.max(x1 + char_w), y + row_h - lead - 1.5),
                    ],
                    Stroke::new(1.5, color),
                );
            }
        }

        // The symbol picked out of the list of what this file declares, under
        // the name it landed on. A quiet underline in the text's own colour
        // rather than a band or a selection: the caret is already there, and
        // this only has to say "this is the one you asked for" while you read
        // what is around it. One range, so it costs one clamp per row.
        if let Some(mark) = symbol_mark {
            let s = mark.0.saturating_sub(line.start);
            let e = mark.1.saturating_sub(line.start);
            let s = s.min(n).clamp(row_start, row_end);
            let e = e.min(n).clamp(row_start, row_end);
            if e > s && mark.1 > line.start && mark.0 < line.end {
                painter.line_segment(
                    [
                        Pos2::new(x_of(s), y + row_h - lead - 1.0),
                        Pos2::new(x_of(e), y + row_h - lead - 1.0),
                    ],
                    Stroke::new(1.0, g.gutter_foreground),
                );
            }
        }

        // The prose checker's own marks, under the same rows. Bounded by the
        // corrections of the window on screen, which is what the checker was
        // given in the first place.
        {
            for item in doc.corrections_on(line.line) {
                let s = doc.char_of_lsp(item.line, item.start_u16) - line.start;
                let e = if item.end_line == line.line {
                    doc.char_of_lsp(item.end_line, item.end_u16) - line.start
                } else {
                    n
                };
                let Some((s, e)) = mark_on_row(s, e, n, (row_start, row_end)) else {
                    continue;
                };
                let x1 = x_of(s);
                let x2 = x_of(e).max(x1 + char_w);
                let color = match item.misspelling {
                    true => g.misspelling,
                    false => theme.grammar,
                };
                // Dotted rather than solid: a squiggle from a language server
                // is a fact about the code, and one from a spell checker is
                // an opinion about a sentence. They have to be tellable apart
                // at a glance, and on a row of text a line's *texture* is the
                // one difference that survives being four pixels tall.
                let y = y + row_h - lead - 1.0;
                let step = (char_w / 2.0).max(2.0);
                let mut x = x1;
                while x < x2 {
                    let to = (x + step * 0.6).min(x2);
                    painter.line_segment(
                        [Pos2::new(x, y), Pos2::new(to, y)],
                        Stroke::new(1.5, color),
                    );
                    x += step;
                }
                // No tooltip: clicking here opens the report, and the
                // report says all of this and more — the complaint, the rule,
                // and the buttons that answer it. A tooltip alongside would be
                // the same sentence twice, in two boxes, one of which cannot
                // be clicked.
            }
        }
    }

    /// What is drawn across the rows once they are: rulers, rules, links, and the names
    /// the caret is in.
    fn over_rows(&self, links: impl Iterator<Item = (usize, usize)>, occurrences: &[(usize, usize)], tag_names: &[(usize, usize)]) {
        let Page { state, theme, g, doc, chrome, layout, m, painter, rect, gutter_w, text_right, row_h, char_w, top, frac, .. } = *self;
    // Rulers, over the rows so a band or a selection cannot hide one: a column
    // is a fixed x on every row, so one line per ruler. Not in a popup's answer.
    if !chrome.is_bare() {
        let text_area = painter.clip_rect().intersect(Rect::from_min_max(
            Pos2::new(rect.left() + gutter_w, rect.top()),
            rect.max,
        ));
        let ruled = painter.with_clip_rect(text_area);
        let rulers = &state.settings_for(doc.syntax.as_deref()).rulers;
        let of_project = doc.config.max_line_length.filter(|col| !rulers.contains(col));
        for col in rulers.iter().copied().chain(of_project) {
            let x = (m.text_x0 + col as f32 * char_w).round() + 0.5;
            if x >= text_area.left() && x <= text_area.right() {
                ruled.vline(x, text_area.y_range(), Stroke::new(1.0, g.rulers));
            }
        }
    }

    // The rules a composed document marked: an empty line the renderer left
    // where a `---` was, drawn as the line across the popup that it means.
    // Bounded by the rows on screen and found by binary search, so a document
    // with a rule between every paragraph costs one lookup per row.
    if !doc.rules.is_empty() {
        for (index, row) in layout.rows.iter().enumerate() {
            let line = layout.lines[row.line].line;
            if row.range.0 != 0 || doc.rules.binary_search(&line).is_err() {
                continue;
            }
            let y = top + (index as f32 + 0.5) * row_h - frac * row_h;
            painter.line_segment(
                [
                    Pos2::new(rect.left() + gutter_w, y),
                    Pos2::new(text_right, y),
                ],
                Stroke::new(1.0, g.guide),
            );
        }
    }

    // Quieter than a mark somebody made: this only says it can be followed,
    // and turns the accent's colour when it is about to be.
    for range in links {
        underline(painter, m, layout, range, g.gutter_foreground, Underline::Plain);
    }

    // The other places the name under the caret is used, in `occurrence` —
    // a colour of the scheme's own, so it can be tuned or turned into the
    // background like any other. It was a dimmed grey first, on the reasoning
    // that nobody asked for it, and a one-pixel line at half the brightness of
    // the *dim* colour is a line you cannot see against code at all. A mark
    // that has to be hunted for is a mark that is not there; a colour no glyph
    // under it is wearing is what makes it findable without being loud.
    //
    // Bounded by the ranges on screen, which were found by binary search
    // above, and each one is drawn per visual row it covers so a name that
    // wraps is still one underline.
    for range in occurrences {
        underline(painter, m, layout, *range, theme.occurrence, Underline::Plain);
    }

    // The tag the caret is standing in and the one that answers it, marked as
    // the scheme's `tags_options` say. Two ranges at most, each drawn per
    // visual row it covers.
    if g.tags_options.underline != Underline::None {
        for range in tag_names.iter().copied() {
            underline(painter, m, layout, range, g.tags_foreground, g.tags_options.underline);
        }
    }
    }

    /// The strip beside the text: marks, numbers and arrows, and its shadow.
    fn gutter(&self, columns: &Columns) {
        let Page { state, theme, g, doc, layout, font, painter, carets, rect, gutter_edge, row_h, top, frac, lead, .. } = *self;
        let Columns { banding, numbers, numbers_w, results, diag_w, fold_w, diag_x, numbers_x, fold_x, fold_hover } = *columns;
        // Down a row to the middle of its line number, which the marks sit level with.
        let level = row_h * 0.5 - crate::ui::ink::cap_drop(painter, font);
    // Gutter, painted last so text scrolled horizontally slides under it.
        painter.rect_filled(
            Rect::from_min_size(rect.left_top(), Vec2::new(gutter_edge, rect.height())),
            0.0,
            g.gutter,
        );
        // The worst thing the server has to say about each line on screen, one
        // entry per laid-out line. Built once for the whole gutter rather than
        // searched per row: the diagnostics are sorted by line, so the ones in
        // the span on screen are a slice found by binary search, and what this
        // costs is the problems *visible* — a file with a thousand of them
        // three screens down costs nothing here.
        //
        // A folded line answers for the block it swallowed: the mark is the
        // only thing left saying there is a problem under it, and the block's
        // problems are another slice of the same sorted list.
        let mut marks: Vec<Option<Severity>> = Vec::new();
        if diag_w > 0.0 && !layout.lines.is_empty() {
            marks = vec![None; layout.lines.len()];
            let first = layout.lines[0].line;
            let last = layout.lines[layout.lines.len() - 1].line;
            let last = layout.lines.last().and_then(|l| l.folded).unwrap_or(last);
            for item in doc.diagnostics_in(first..last + 1) {
                // Which laid-out line owns it: the one it is on, or — when that
                // line is hidden — the fold head above it, which is the last
                // line laid out before it.
                let at = layout.lines.partition_point(|l| l.line <= item.line);
                let Some(index) = at.checked_sub(1) else {
                    continue;
                };
                let entry = &layout.lines[index];
                if entry.line != item.line && entry.folded.is_none_or(|end| item.line > end) {
                    continue;
                }
                // Worst wins: `Severity` orders error first, so a line with
                // both is a line with an error on it.
                marks[index] = Some(marks[index].map_or(item.severity, |s| s.min(item.severity)));
            }
        }
        // How much of its colour a mark in the gutter keeps while the line it
        // is on is not in play. The arrows have two colours to say that with —
        // `gutter_foreground` and `gutter_foreground_highlight` — and a diagnostic has one of
        // its own, which is the whole point of it, so it says the same thing by
        // being drawn faint. Taken from the pair rather than picked here, so a
        // theme that dims its numbers gently dims its marks gently too, and one
        // that gives both the same colour dims nothing at all.
        let mark_dim = {
            let level = |c: Color32| {
                (c.r() as f32 + c.g() as f32 + c.b() as f32) / (3.0 * 255.0)
            };
            let active = level(g.gutter_foreground_highlight);
            match active > 0.0 {
                true => (level(g.gutter_foreground) / active).clamp(0.2, 1.0),
                false => 1.0,
            }
        };
        for (index, row) in layout.rows.iter().enumerate() {
            let entry = &layout.lines[row.line];
            let y = top + index as f32 * row_h - frac * row_h;
            // Every line holding a caret reads as active, not just the
            // primary's: the gutter is where you check which lines you are
            // about to edit.
            let active = carets_touching(carets, entry.start, entry.end).next().is_some();
            // The band the text got, carried across the gutter: a current line
            // that stops at the line number is a band that stops halfway. Every
            // row of a wrapped line, like the text side, which is what keeps
            // one line reading as one line.
            if banding && in_play(carets, entry.start, entry.end) {
                let band =
                    Rect::from_min_size(Pos2::new(rect.left(), y), Vec2::new(gutter_edge, row_h));
                // The page under it first: `line_highlight` is usually
                // translucent, and over the gutter's own fill the same colour
                // would come out a different one — two shades of "this line"
                // across one band.
                painter.rect_filled(band, 0.0, g.background);
                painter.rect_filled(band, 0.0, g.line_highlight);
            }
            // What the server said about this line, at the gutter's left edge.
            // On the first row of a line, like the number and the arrow: a
            // wrapped line is one line and gets one mark.
            if let Some(severity) = marks.get(row.line).copied().flatten()
                && row.range.0 == 0
            {
                let glyph = crate::ui::icon::severity(severity);
                // Sized to the row rather than to the code: the mark is read as
                // a shape down the edge, and a font-size icon beside a
                // line-spaced row would sit in a puddle of air.
                //
                // The whole of its column: the column is the mark, and the air
                // around it is the gutter's gaps, the same ones the numbers and
                // the arrows keep. Capped by the row, so a theme asking for a
                // wide one does not get marks that touch each other down the
                // screen.
                crate::ui::ink::mark(
                    painter,
                    Pos2::new(rect.left() + diag_x + diag_w * 0.5, y + level),
                    glyph,
                    diag_w.min(row_h * 0.9),
                    // Faint until the line is in play, exactly as the fold
                    // arrow beside it is: a column of marks down the edge is
                    // there to be read as a shape, and at full strength it
                    // out-shouts the code it is about. A caret on the line is
                    // what brings it up, which is the same answer the number
                    // and the arrow give.
                    match active {
                        true => self.severity(severity),
                        false => self.severity(severity).gamma_multiply(mark_dim),
                    },
                );
            }
            // The arrow that folds this line's block, if it has one. Always
            // drawn, in the gutter's own dim colour until the pointer is on it:
            // where a block can be folded is part of the shape of the file, and
            // a column that only appears once you have already gone looking for
            // it cannot tell you that. The question "does a block start here"
            // is still asked only of the rows on screen, which is what bounds
            // it — one indent probe per row, per frame.
            //
            // On the first row of a line, like the number: a wrapped line has
            // one block, not one per row it takes.
            if fold_w > 0.0 && row.range.0 == 0 {
                let folded = entry.folded.is_some();
                let arrow = folded
                    || layout.foldable(row.line, &doc.text, state.tab_width(doc))
                    || doc.heads_block(layout.lines[row.line].line);
                if arrow {
                    let mid = Pos2::new(rect.left() + fold_x + fold_w * 0.5, y + level);
                    let on_it = fold_hover == Some(entry.line);
                    let color = if folded || on_it || active {
                        g.gutter_foreground_highlight
                    } else {
                        g.gutter_foreground
                    };
                    // Pointing down at the block it would swallow, and to the
                    // right — at the line it left behind — once it has.
                    //
                    // The whole of its column, like the mark at the other end:
                    // the column *is* the arrow, and what keeps it off the
                    // numbers and off the rule is the gutter's gaps. It stays a
                    // target wider than it is drawn all the same — the press
                    // takes the gap after it too, which is the nearest thing to
                    // it and belongs to nothing else. Capped by the row, as the
                    // diagnostic mark is, so a wide gutter does not stack them
                    // into each other.
                    crate::ui::ink::mark(
                        painter,
                        mid,
                        match folded {
                            true => crate::ui::icon::CHEVRON_RIGHT,
                            false => crate::ui::icon::CHEVRON_DOWN,
                        },
                        fold_w.min(row_h * 0.9),
                        color,
                    );
                }
            }
            // A wrapped line is numbered once: continuation rows carry no
            // number, exactly as they carry no new line.
            if !numbers || row.range.0 != 0 {
                continue;
            }
            let line = match results {
                None => entry.line,
                Some(linked) => {
                    let text_of = |id: DocId| state.docs.get(id).map(|d| d.text.clone());
                    let Some(line) = linked
                        .line_in(&doc.text, entry.line)
                        .and_then(|(index, down)| Some(linked.first_line(index, &text_of)? + down))
                    else {
                        continue;
                    };
                    line
                }
            };
            let color = if active {
                g.gutter_foreground_highlight
            } else {
                g.gutter_foreground
            };
            painter.text(
                Pos2::new(
                    rect.left() + numbers_x + numbers_w,
                    y + lead,
                ),
                Align2::RIGHT_TOP,
                format!("{}", line + 1),
                font.clone(),
                color,
            );
        }
        // Not a rule down the edge: the text passes *under* the gutter, and a
        // shadow is what says so. Drawn after the gutter's own fill, onto the
        // text beside it.
        crate::ui::shadow_x(
            painter,
            rect.left() + gutter_edge,
            theme.metrics.shadow_width,
            g.shadow,
            egui::Rangef::new(rect.top(), rect.bottom()),
        );
    }

    /// The marks beside the lines that are not as git has them, and beside the one
    /// the pointer rests on, a button to stage the change and one to put it back.
    fn changes(&self, ui: &egui::Ui, actions: &mut Vec<Action>) {
        let Page { state, g, tab, doc, layout, painter, rect, gutter_w, gutter_edge, row_h, top, frac, .. } = *self;
        let width = g.line_diff_width;
        let edge = rect.left() + gutter_edge;
        let pointer = ui.input(|i| i.pointer.hover_pos()).filter(|pos| rect.contains(*pos) && ui.rect_contains_pointer(rect));
        // As wide as the air each side of the edge, which nothing else answers in.
        let is_near = |pos: Pos2| pos.x >= edge - width.max(6.0) && pos.x < rect.left() + gutter_w;
        // The line whose buttons are up. Kept while the pointer is on its way to them.
        let key = egui::Id::unique(("change buttons", tab));
        let mut open: Option<usize> = ui.data(|d| d.get_temp(key));
        let mut buttons = None;
        for (index, row) in layout.rows.iter().enumerate() {
            let entry = &layout.lines[row.line];
            let y = top + index as f32 * row_h - frac * row_h;
            let here = Rect::from_min_max(Pos2::new(rect.left(), y), Pos2::new(rect.left() + gutter_w, y + row_h));
            let end = entry.folded.unwrap_or(entry.line) + 1;
            let Some(kind) = doc.against.kind_of(entry.line..end) else {
                open.take_if(|line| *line == entry.line);
                continue;
            };
            let color = change_color(g, kind);
            match kind {
                // Between two lines, pointing at where they were.
                diff::Kind::Deleted if row.range.0 == 0 => {
                    let half = (row_h * 0.25).max(width);
                    let points = vec![Pos2::new(edge - width * 2.0, y - half), Pos2::new(edge, y), Pos2::new(edge - width * 2.0, y + half)];
                    painter.add(egui::Shape::convex_polygon(points, color, Stroke::NONE));
                }
                diff::Kind::Deleted => {}
                _ => {
                    painter.rect_filled(Rect::from_min_max(Pos2::new(edge - width, y), Pos2::new(edge, y + row_h)), 0.0, color);
                }
            }
            if pointer.is_some_and(|pos| here.contains(pos) && is_near(pos)) {
                open = Some(entry.line);
            }
            if open == Some(entry.line) && row.range.0 == 0 {
                let side = row_h.min((gutter_edge - width * 2.0) / 2.0).max(8.0);
                let at = Pos2::new(edge - width * 2.0 - side * 2.0, y);
                buttons = Some((entry, Rect::from_min_size(at, Vec2::new(side * 2.0, row_h))));
            }
        }
        let reached = buttons.as_ref().filter(|(_, pair)| pointer.is_some_and(|pos| pair.contains(pos) || is_near(pos)));
        ui.data_mut(|d| match reached {
            Some((entry, _)) => {
                d.insert_temp(key, entry.line);
            }
            None => d.remove::<usize>(key),
        });
        let Some((entry, pair)) = reached else { return };
        use crate::keymap::command::{Command, Target};
        painter.rect_filled(*pair, 0.0, g.gutter);
        let (keep, discard) = pair.split_left_right_at_fraction(0.5);
        for (rect, icon, command, said) in [
            (keep, crate::ui::icon::KEEP, Command::StageHunk, "Keep this change: stage it"),
            (discard, crate::ui::icon::RESET, Command::RevertHunk, "Discard this change: put back what git has"),
        ] {
            let button = ui.interact(rect, key.with(said), Sense::click());
            let color = if button.hovered() { g.gutter_foreground_highlight } else { g.gutter_foreground };
            crate::ui::ink::mark(painter, rect.center(), icon, rect.width().min(row_h * 0.9), color);
            crate::ui::tooltip::on(state, &button, said);
            if button.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if button.clicked() {
                // A fold answers for the change it hides.
                let first = doc.against.within(entry.line..entry.folded.unwrap_or(entry.line) + 1).first();
                let line = first.map_or(entry.line, |changed| changed.lines.start.max(entry.line));
                actions.extend(command.to_action_for(state, &Target::Char { view: tab, pos: doc.line_range(line).0 }));
            }
        }
    }

    /// The carets, blinking together, and what an input method is composing at one.
    fn carets(&self, ui: &egui::Ui) {
        let Page { state, g, tab, doc, response, layout, m, font, painter, carets, rect, gutter_w, row_h, char_w, top, frac, lead, has_keyboard, .. } = *self;
        let t = ui.input(|i| i.time);
        // A window the keyboard is not in is not where typing lands, so its
        // caret has nothing to say and blinking it is a frame a second thirty
        // times over for a window nobody is looking at — the whole of what
        // this editor was doing while it sat idle behind something else. It
        // stays drawn, faint and still, so the window still shows where you were.
        // The sidebar having the keyboard is the same thing said inside one
        // window: while the file tree is what the arrows move in, typing does
        // not land here either, and two things drawn as though they had the
        // keyboard — a ring on a row and a blinking caret — is the interface
        // lying to whichever of them the user is not in. A find row's field is
        // the same again.
        // Every caret blinks on the same beat: out of phase they read as
        // separate cursors rather than one multi-caret edit.
        //
        // And it fades rather than snaps. An edge that appears and vanishes
        // between two frames is exactly the event peripheral vision is built to
        // catch, which is the wrong thing to spend on a mark that is only there
        // to say where typing lands. `alpha` holds at 1 and at 0 for most of
        // the cycle — a caret that spent every frame mid-fade would be a caret
        // that is never quite drawn — and eases between the two.
        // The beat starts again whenever the caret moves. A caret that blinks
        // off the instant it arrives somewhere is a caret you then have to
        // look for, and the blink is there to *find* it — so every click, every
        // arrow key and every edit restarts the cycle at fully drawn, the way
        // every text field anywhere does.
        //
        // What "moved" means is one number, not a walk of the carets: the
        // primary's two ends, how many there are, and the buffer's version. An
        // edit that leaves the primary where it was still moved the text under
        // it, and a caret added or dropped elsewhere changes the count. In
        // egui's transient memory, like the other properties of a gesture: it
        // is a phase, and a phase that is lost is one blink out of step.
        //
        // Coming back to the window is in there too: a caret that resumes
        // half-faded is one the eye has to find again, which is the same
        // reason a moved caret restarts.
        let beat = (
            carets.first().map(|c| c.cursor).unwrap_or(0),
            carets.last().map(|c| c.cursor).unwrap_or(0),
            carets.len(),
            doc.version,
            has_keyboard,
        );
        let elapsed = caret::phase(ui, ui.scope_id().with(("caret_beat", tab)), beat, t);
        let blink_ms = if has_keyboard {
            state.settings().caret_blink_ms
        } else {
            0
        };
        let smooth = state.settings().caret_blink_smooth;
        let alpha = match has_keyboard {
            true => caret::alpha(elapsed, blink_ms, smooth),
            false => caret::AWAY,
        };
        let span = layout.span();
        let mut any = false;
        // Where an input method is to put its candidates, and what it has
        // composed so far: at the primary caret, since there is one of it.
        let mut composing: Option<Rect> = None;
        for caret in carets_touching(carets, span.0, span.1) {
            any = true;
            let Some((index, x)) = layout.caret(m, caret.cursor.min(doc.len_chars())) else {
                continue;
            };
            let y = top + index as f32 * row_h - frac * row_h;
            if caret.primary && x >= rect.left() + gutter_w - 1.0 {
                composing = Some(Rect::from_min_size(Pos2::new(x, y), Vec2::new(char_w, row_h)));
            }
            if x >= rect.left() + gutter_w - 1.0 {
                // One character, read straight out of the rope at a caret that
                // is already on screen: it costs what the carets on screen
                // cost, and only a block ever draws it.
                let at = caret.cursor.min(doc.len_chars());
                let shape = caret::Shape {
                    style: state.settings().caret_style,
                    // A block is Sublime's `block_caret`, with the text over it
                    // in whichever of the page's two colours stands off it.
                    colour: match state.settings().caret_style {
                        crate::user::settings::CaretStyle::Block => g.block_caret,
                        _ => g.caret,
                    },
                    border: g.block_caret_border,
                    corner: (g.block_caret_corner_style, g.block_caret_corner_radius),
                    over: Rect::from_min_size(Pos2::new(x, y), Vec2::new(char_w, row_h)),
                    lead,
                    under: (at < doc.len_chars()).then(|| caret::Under {
                        ch: doc.text.char(at),
                        font: font.clone(),
                        colour: farther(g.block_caret, g.foreground, g.background),
                    }),
                };
                caret::paint(painter, &shape, alpha);
            }
        }
        // Nothing here polls, so an editor with nothing happening in it wakes a
        // handful of times a second at most, and an unfocused one — `blink_ms`
        // of zero above — not at all.
        if any {
            caret::keep_blinking(ui, elapsed, blink_ms, smooth);
        }
        if let Some(at) = composing.filter(|_| ui.memory(|mem| mem.has_focus(response.id)) && !doc.read_only) {
            compose(ui, painter, tab, rect, at, font, g);
        }
    }

    /// The heads of the blocks the top of the screen is inside, pinned over it.
    fn headers(&self, sticky: &[usize]) {
        let Page { scheme, g, doc, m, font, painter, highlights, rect, gutter_w, text_right, row_h, char_w, top, lead, tab_width, .. } = *self;
        let tab_stop = tab_width.max(1);
    for (index, &line) in sticky.iter().enumerate() {
        let y = top + index as f32 * row_h;
        let band = Rect::from_min_max(Pos2::new(rect.left(), y), Pos2::new(text_right, y + row_h));
        painter.rect_filled(band, 0.0, g.background);
        let text_painter = painter.with_clip_rect(band.intersect(Rect::from_min_max(
            Pos2::new(rect.left() + gutter_w, y),
            Pos2::new(text_right, y + row_h),
        )));
        let (start, end) = doc.line_range(line);
        // As much as can be on screen, with room for characters of no width.
        let columns = ((text_right - m.text_x0) / char_w).max(0.0) as usize + 1;
        let raw: String = doc.text.slice(start..end).chars().take(columns * 4).collect();
        let expanded = expand(&raw, tab_stop, false);
        let count = expanded.cols.len() - 1;
        let plain = Style { fg: g.foreground, ..Style::default() };
        let palette = highlights.and_then(|h| h.palette(scheme.key));
        let mut pieces: Vec<(usize, usize, Style)> = Vec::new();
        let mut at = 0;
        for span in highlights.map(|h| h.line(line)).unwrap_or(&[]) {
            if span.start as usize >= count {
                break;
            }
            let (s, e) = ((span.start as usize).max(at).min(count), (span.end as usize).min(count));
            if s > at {
                pieces.push((at, s, plain));
            }
            if e > s {
                let style = palette.and_then(|p| p.get(span.scope as usize).copied()).unwrap_or(plain);
                pieces.push((s, e, style));
            }
            at = at.max(e);
        }
        pieces.push((at, count, plain));
        for (from, to, style) in pieces {
            let (a, b) = (expanded.cols[from] as usize, expanded.cols[to] as usize);
            let text: String = expanded.chars[a..b.min(expanded.chars.len())]
                .iter()
                .map(|&c| if c == CLUSTERED { ' ' } else { c })
                .collect();
            if !text.trim().is_empty() {
                let at = Pos2::new(m.text_x0 + a as f32 * char_w, y + lead);
                glyphs(&text_painter, at, Align2::LEFT_TOP, &text, font, style.fg, style.font);
            }
        }
        if index + 1 == sticky.len() {
            painter.line_segment(
                [Pos2::new(rect.left(), y + row_h - 0.5), Pos2::new(text_right, y + row_h - 0.5)],
                Stroke::new(1.0, g.guide),
            );
        }
    }
    }

    /// What a press on the text or the gutter does, and a drag from one. Answers the
    /// report a click on a mark opens, which goes in after everything else.
    fn press(&self, ui: &egui::Ui, pos: Pos2, under: &Under, actions: &mut Vec<Action>) -> Option<Action> {
        let Page { state, tab, doc, response, layout, m, rect, gutter_w, text_right, row_h, top, .. } = *self;
        let Under { sticky, link, swatch } = *under;
    let mut clicked_mark: Option<Action> = None;
        // Where the button went *down*, not where the pointer has got to since.
        // egui only decides a press is a drag once it has moved past
        // `max_click_dist` — six points, which is most of a character — and it
        // reports `drag_started` on a frame whose pointer position is already
        // that far along, and further still if the hand was quick. Placing the
        // caret from that is why a selection begun on the `t` of `thing` came
        // out as `hing`: the anchor was dropped wherever the drag had reached
        // by the time egui called it one, so it looked like the pointer had to
        // be held well to the left of a letter to catch it.
        //
        // `press_origin` is cleared on release, and on that frame the position
        // reported *is* the release — which for a click is within the same six
        // points of where it began, or egui would not have called it a click.
        // So the fallback is the ordinary click and costs nothing.
        let press = ui.input(|i| i.pointer.press_origin()).unwrap_or(pos);
        let on_text = press.x >= rect.left() + gutter_w;
        {
            // Over the gutter a click means the start of the line pressed on,
            // and over the text the character pressed on. Either way it is one
            // character index resolved through the same bindings — so ctrl on
            // the gutter takes one more line exactly as it adds one more caret
            // in the text.
            // A press on a pinned header is the line it heads.
            let pinned = ((press.y - top) / row_h).floor();
            let target = if press.y >= top && (pinned as usize) < sticky.len() {
                doc.line_range(sticky[pinned as usize]).0
            } else if on_text {
                // A selection dragged out over the rail keeps selecting: the
                // pointer is clamped back into the text rather than ignored.
                let pos = Pos2::new(press.x.min(text_right - 1.0), press.y);
                layout.char_at(m, pos)
            } else {
                doc.line_range(layout.line_at(m, press)).0
            };
            let modifiers = ui.input(|i| i.modifiers);

            // A press on a link is the link's, whatever the mousemap has to
            // say about that chord: the text underlined itself and grew a
            // pointing hand, so a click landing anywhere else would be the
            // editor going back on what it just showed. It resolves as a
            // command like everything else, so `open_link` is bindable too.
            let opened = link.is_some()
                && (response.clicked_by(egui::PointerButton::Primary)
                    || response.drag_started_by(egui::PointerButton::Primary));
            if opened {
                let clicked = crate::keymap::command::Target::Char {
                    view: tab,
                    pos: target,
                };
                if let Some(action) =
                    crate::keymap::command::Command::OpenLink.to_action_for(state, &clicked)
                {
                    actions.push(action);
                }
            }

            // And a press on a swatch is the swatch's, on the same terms. The
            // wheel is placed around the pointer that opened it — the same two
            // ways of asking the report has, and the same reason: the answer
            // belongs under the hand that asked the question. A chord opens it
            // through `Command::PickColor`, which hangs it under the value
            // instead.
            let picking = swatch.is_some()
                && !opened
                && (response.clicked_by(egui::PointerButton::Primary)
                    || response.drag_started_by(egui::PointerButton::Primary));
            if picking {
                actions.push(Action::PickColor {
                    view: tab,
                    at: swatch.map(|(start, _)| start).unwrap_or(target),
                    pointer: Some((pos.x, pos.y)),
                });
            }

            // What a click does is a binding, not a rule written here: the
            // chord resolves through the mousemap exactly like a keystroke,
            // carrying the character it landed on as its target.
            // The press brings what a middle click pastes, and the click says where.
            let brought = response.id.with("brought");
            let selected_text = ui.input(|i| {
                i.events.iter().find_map(|event| match event {
                    egui::Event::MiddleClickPaste { text, .. } => Some(text.clone()),
                    _ => None,
                })
            });
            if ui.input(|i| i.pointer.button_pressed(egui::PointerButton::Middle)) {
                ui.data_mut(|d| {
                    d.remove::<String>(brought);
                    if let Some(text) = selected_text {
                        d.insert_temp(brought, text);
                    }
                });
            }
            // Whether this press left a caret of its own for a drag to stretch.
            let placed = response.id.with("placed");
            let mut resolve = |button: crate::keymap::Button, count: u8| {
                if let Some(command) = state.keymaps.get(crate::keymap::Layer::Main).click(modifiers, button, count) {
                    if *command == crate::keymap::command::Command::PasteSelection {
                        let text = ui.data_mut(|d| d.remove_temp::<String>(brought));
                        actions.extend(text.map(|text| Action::PasteSelection { tab, pos: target, text }));
                        return;
                    }
                    let clicked = crate::keymap::command::Target::Char {
                        view: tab,
                        pos: target,
                    };
                    // Over the line numbers the same chord means the same thing
                    // to a whole line, so the mousemap still says what a click
                    // does there — it is read in line terms rather than
                    // character ones.
                    let command = if on_text { command.clone() } else { gutter(command) };
                    if let Some(action) = command.to_action_for(state, &clicked) {
                        let places = match action {
                            Action::AddCaret { pos, .. } => self.view.taken_away(pos).is_none(),
                            Action::PlaceCursor { .. } | Action::ExtendCursor { .. } | Action::SelectWord { .. } | Action::SelectLine { .. } | Action::ExtendCursorLines { .. } => true,
                            _ => false,
                        };
                        ui.data_mut(|d| d.insert_temp(placed, places));
                        actions.push(action);
                    }
                }
            };

            // Where a run of clicks is counted, and the reason it is counted
            // here at all: egui counts a click when the button comes back
            // *up*, and the gesture this is for never lets it up. Double click
            // and hold, and the word has to be selected while the button is
            // still down — before the pointer has moved, because a selection
            // that only appears once you move is a selection you had to guess
            // was coming.
            //
            // So the release of the previous click is remembered — when, where
            // and what egui made of it — and a press soon enough after it,
            // close enough to it, is the next click in the run. The same two
            // numbers egui itself compares, so a press this decides is a
            // double click is one egui would have called a double click.
            //
            // In egui's own transient memory rather than in `AppState`, for
            // the same reason the rail's grab offset is: it is a property of
            // one gesture, and a gesture is over by the next frame the state
            // layer would care about.
            let last_click = response.id.with("last_click");
            let word_drag = response.id.with("word_drag");
            let line_drag = response.id.with("line_drag");
            let handled = response.id.with("press_handled");
            let now = ui.input(|i| i.time);
            let pressed = ui.input(|i| i.pointer.button_pressed(egui::PointerButton::Primary));
            let repeat = pressed.then(|| {
                let (window, slop) = ui.ctx().options(|o| {
                    (
                        o.input_options.max_double_click_delay,
                        o.input_options.max_click_dist,
                    )
                });
                let press = ui.input(|i| {
                    i.pointer.press_start_time().zip(i.pointer.press_origin())
                });
                let previous = ui.data(|d| d.get_temp::<(f64, Pos2, u8)>(last_click));
                let count = match (previous, press) {
                    (Some((at, was, count)), Some((down, from)))
                        if down - at < window && (was - from).length() <= slop =>
                    {
                        (count + 1).min(3)
                    }
                    _ => 1,
                };
                // And what a drag out of this press will mean: out of a double
                // click the selection grows by whole words, which is what that
                // press selected, and out of a press on the line numbers by
                // whole lines, which is what *that* press selected. Decided
                // here, at the press, because it is a property of the gesture
                // and not of wherever the pointer has got to since: a selection
                // dragged out in the text that strays over the gutter on its way
                // down is still a selection of characters.
                ui.data_mut(|d| d.insert_temp(word_drag, count >= 2 && on_text));
                ui.data_mut(|d| d.insert_temp(line_drag, !on_text));
                ui.data_mut(|d| d.remove::<bool>(placed));
                count
            });
            // A repeat click is resolved on the way down and not again on the
            // way up; a plain one is left to egui to report, so a press that
            // turns out to be a drag is a drag rather than a click that
            // happened first.
            let taken = repeat.is_some_and(|count| count >= 2);
            if taken {
                ui.data_mut(|d| d.insert_temp(handled, true));
            }
            let already = ui.data(|d| d.get_temp::<bool>(handled)) == Some(true);

            // Pressed on what is selected, which a drag then carries. A click
            // there is a click.
            let carry = response.id.with(CARRY);
            if pressed {
                let held = on_text
                    && repeat == Some(1)
                    && modifiers.is_none()
                    && state.settings().drag_text
                    && !(opened || picking)
                    && layout.char_under(m, press).is_some_and(|at| {
                        let held = |caret: &Caret| caret.has_selection() && (caret.range().0..caret.range().1).contains(&at);
                        carets_touching(self.carets, at, at + 1).any(held)
                    });
                ui.data_mut(|d| match layout.char_under(m, press).filter(|_| held) {
                    Some(at) => {
                        d.insert_temp(carry, at);
                    }
                    None => d.remove::<usize>(carry),
                });
            }
            let carried = ui.data(|d| d.get_temp::<usize>(carry));
            if ui.input(|i| i.pointer.button_released(egui::PointerButton::Primary)) {
                ui.data_mut(|d| d.remove::<usize>(carry));
            }

            for (button, egui_button) in [
                (crate::keymap::Button::Left, egui::PointerButton::Primary),
                (crate::keymap::Button::Middle, egui::PointerButton::Middle),
                (crate::keymap::Button::Right, egui::PointerButton::Secondary),
            ] {
                // The link, or the swatch, took this press.
                if (opened || picking) && button == crate::keymap::Button::Left {
                    continue;
                }
                if button == crate::keymap::Button::Left {
                    // It is what is selected that is taken hold of.
                    if carried.is_some() && response.drag_started_by(egui_button) {
                        continue;
                    }
                    if taken {
                        resolve(button, repeat.unwrap_or(1));
                        continue;
                    }
                    // The press already did it. Its release says nothing more.
                    if already {
                        continue;
                    }
                }
                // A double click is *also* a click as far as egui is
                // concerned, and a triple is all three. So they resolve
                // narrowest-last: the word selection has to land after the
                // plain click that would otherwise collapse it.
                if response.clicked_by(egui_button) || response.drag_started_by(egui_button) {
                    resolve(button, 1);
                }
                if response.double_clicked_by(egui_button) {
                    resolve(button, 2);
                }
                if response.triple_clicked_by(egui_button) {
                    resolve(button, 3);
                }
            }
            if let Some(held) = carried {
                self.carry(ui, held, pos, actions);
            }
            // On a mark, and it was the left button that landed there: the
            // only way the report opens by pointer. It used to open on the
            // pointer coming to *rest* on the mark as well, which meant it
            // arrived while you were reading past the word rather than when
            // you asked — a box of buttons over the text for a pause nobody
            // had meant as a question. A click is deliberate, so the answer
            // stays until it is dismissed, the way a right click's does.
            //
            // The character *under* the pointer, not the one the caret went
            // to: `char_at` rounds to the nearest boundary, so a click on the
            // right half of a word's last letter is a caret after the word and
            // an index the mark does not cover. A hover asks with `char_under`
            // for the same reason, and the two have to agree about which word
            // was pointed at.
            let under = layout.char_under(m, press);
            if on_text && !opened && response.clicked_by(egui::PointerButton::Primary)
                && let Some(at) = under.filter(|at| doc.correction_at(*at).is_some()) {
                    clicked_mark = Some(Action::ShowReport {
                        view: tab,
                        at,
                        pointer: Some((pos.x, pos.y)),
                    });
                }

            // Cleared by the button coming up, whatever came of the press —
            // a drag that ends far from where it began reports no click at
            // all, and a flag left set would swallow the next one.
            if ui.input(|i| i.pointer.button_released(egui::PointerButton::Primary)) {
                ui.data_mut(|d| d.remove::<bool>(handled));
            }

            // A press in this view is a press *outside* whatever it opened:
            // that popup answered a question about where the caret was, and
            // the caret has just moved somewhere else.
            if (response.clicked() || response.drag_started())
                && state.popup_for(tab).is_some()
            {
                actions.push(Action::ClosePopupsOf { view: tab });
            }
            // Nor are tabs chosen together any more: this one is worked in.
            if (response.clicked() || response.secondary_clicked() || response.drag_started()) && !state.win().chosen.is_empty() {
                actions.push(Action::ChooseTabs(Vec::new()));
            }
            // Clicking inside a popup the pointer opened means it is being
            // read: it stops being something that disappears on its own.
            if (response.clicked() || response.secondary_clicked() || response.drag_started())
                && state.is_transient(tab)
            {
                actions.push(Action::PinPopup { view: tab });
            }

            // What this click was, for the press that may follow it. egui's
            // own count, not the one worked out above: it is the authority on
            // what a click was once the button is up, and the run has to
            // continue from what it says or the third click of a triple would
            // be counted against a second that egui never agreed was one.
            if response.clicked_by(egui::PointerButton::Primary) {
                let count = if response.triple_clicked_by(egui::PointerButton::Primary) {
                    3
                } else if response.double_clicked_by(egui::PointerButton::Primary) {
                    2
                } else {
                    1
                };
                ui.data_mut(|d| d.insert_temp(last_click, (now, pos, count as u8)));
            }

            // A drag continues whatever its press started — it is not a chord
            // of its own, so it stretches the caret that press left primary.
            // Out of a press on the gutter it stretches by whole lines, which
            // is what that press selected in the first place, and out of a
            // double click by whole words, which is what *that* press selected.
            //
            // Both are read from the press, never from where the pointer is
            // now: crossing into the gutter mid-drag would otherwise turn a
            // selection of characters into a selection of whole lines under the
            // user's hand, and crossing out of it would turn it back. So the
            // target is resolved in the gesture's own terms as well — the line
            // the pointer is on for a line drag, the character for the others.
            // Only the left button. A drag is how a selection is stretched, and the
            // press that started it is the press that placed the caret — the
            // other buttons never placed one, so there is nothing of theirs to
            // stretch. Right-clicking and moving the hand a little on the way to
            // the menu used to select the text it passed over.
            if response.dragged_by(egui::PointerButton::Primary)
                && !response.drag_started_by(egui::PointerButton::Primary)
                && ui.data(|d| d.get_temp::<bool>(placed)) == Some(true)
            {
                let by_word = ui.data(|d| d.get_temp::<bool>(word_drag)) == Some(true);
                let by_line = ui.data(|d| d.get_temp::<bool>(line_drag)) == Some(true);
                // Held above the page: no row is laid out there to reach for, as
                // there is below it, so the page comes down to the pointer.
                let above = top - pos.y;
                if above > 0.0 && (self.view.scroll_y > 0.0 || self.view.scroll_row > 0) {
                    actions.push(Action::Scroll { tab, dx: 0.0, dy: -(above / row_h).ceil().clamp(1.0, MOST_DRAGGED) });
                }
                if by_line {
                    let pos = doc.line_range(layout.line_at(m, pos)).0;
                    actions.push(Action::ExtendCursorLines { tab, pos });
                } else {
                    // Clamped back into the text, so a drag that wanders out
                    // over the gutter or the rail keeps selecting rather than
                    // stopping at the edge.
                    let pos = Pos2::new(
                        pos.x.clamp(rect.left() + gutter_w, text_right - 1.0),
                        pos.y,
                    );
                    let pos = layout.char_at(m, pos);
                    actions.push(if by_word {
                        Action::ExtendCursorWords { tab, pos }
                    } else {
                        Action::ExtendCursor { tab, pos }
                    });
                }
            }
        }
        clicked_mark
    }

    /// Where text let go of there would go, if that is over the text.
    fn place_of_drop(&self, pos: Pos2) -> Option<usize> {
        let text = Rect::from_min_max(Pos2::new(self.rect.left() + self.gutter_w, self.rect.top()), Pos2::new(self.text_right, self.rect.bottom()));
        text.contains(pos).then(|| self.layout.char_at(self.m, pos))
    }

    /// Say where what is being dragged would land.
    fn mark_drop(&self, ui: &egui::Ui, at: usize) {
        let Some((index, x)) = self.layout.caret(self.m, at) else { return };
        let y = self.top + (index as f32 - self.frac) * self.row_h;
        self.painter.vline(x, y..=y + self.row_h, Stroke::new(2.0, self.g.caret));
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
    }

    /// The selection the button went down on, while it is dragged and as it is
    /// let go of.
    fn carry(&self, ui: &egui::Ui, held: usize, pos: Pos2, actions: &mut Vec<Action>) {
        let is_copy = ui.input(|i| if cfg!(target_os = "macos") { i.modifiers.alt } else { i.modifiers.ctrl });
        let place = self.place_of_drop(pos);
        if self.response.drag_stopped_by(egui::PointerButton::Primary) {
            actions.extend(place.map(|to| Action::DropSelection { tab: self.tab, held, to, copy: is_copy }));
            return;
        }
        if !self.response.dragged_by(egui::PointerButton::Primary) {
            return;
        }
        ui.ctx().set_cursor_icon(match (place, is_copy) {
            (None, _) => egui::CursorIcon::NoDrop,
            (_, true) => egui::CursorIcon::Copy,
            (_, false) => egui::CursorIcon::Default,
        });
        // Held past an edge, or on the last row of it, the page comes along.
        let rows = match pos.y {
            y if y < self.top + self.row_h => -((self.top + self.row_h - y) / self.row_h).ceil(),
            y if y > self.rect.bottom() - self.row_h => ((y - self.rect.bottom() + self.row_h) / self.row_h).ceil(),
            _ => 0.0,
        };
        if rows != 0.0 {
            actions.push(Action::Scroll { tab: self.tab, dx: 0.0, dy: rows.clamp(-MOST_DRAGGED, MOST_DRAGGED) });
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
        }
        if let Some(at) = place {
            self.mark_drop(ui, at);
        }
    }

    /// Text dragged from another program: where it would land, and what was let
    /// go of. It comes as the paste of a middle click that nobody made.
    fn dropped(&self, ui: &egui::Ui) -> Option<Action> {
        if !self.state.settings().drag_text || !self.response.contains_pointer() {
            return None;
        }
        let (over, let_go) = ui.input(|i| {
            let is_text = i.raw.hovered_files.iter().any(crate::ui::is_text);
            let let_go = i.events.iter().find_map(|event| match event {
                egui::Event::MiddleClickPaste { pos, text } if !i.pointer.button_pressed(egui::PointerButton::Middle) => Some((*pos, text.clone())),
                _ => None,
            });
            (i.pointer.latest_pos().filter(|_| is_text), let_go)
        });
        if let Some(at) = over.and_then(|pos| self.place_of_drop(pos)) {
            self.mark_drop(ui, at);
        }
        let (pos, text) = let_go?;
        self.place_of_drop(pos).map(|pos| Action::PasteSelection { tab: self.tab, pos, text })
    }

    /// The scroll that keeps the caret on screen, when this view is following it.
    /// `pinned` is how many headers cover the top rows now, `most` how many can.
    fn follow(&self, clear: f32, (at, rail_max): (f64, f64), view_cols: f32, (pinned, most): (usize, usize)) -> Vec<Action> {
        let Page { state, tab, view, doc, folds, layout, m, rect, gutter_w, row_h, char_w, frac, wraps, wrap, tab_width, cursor, cursor_line, .. } = *self;
        let mut actions = Vec::new();
    let rows = (clear / row_h).floor().max(1.0) as usize;
    // How much of the file is kept beyond the caret. Zero by default, so a
    // click near an edge leaves the text exactly where the user aimed at it;
    // bounded by half of what the headers can leave clear, because a margin that
    // reaches both edges at once would have no scroll that satisfies it.
    let margin = state.settings_for(doc.syntax.as_deref()).scroll_off.min(rows.saturating_sub(1 + most) / 2);
    // The caret's visual row, counted from the top edge of the text. `None` is
    // a caret that was not laid out at all — above the first row or past the
    // last — and `frac` is what the top row is scrolled up by, so a row half
    // off the top does not count as on screen.
    let here = layout.caret(m, cursor);
    let row = here.map(|(index, _)| index as f32 - frac);
    let on_screen =
        |row: f32| row >= (pinned + margin) as f32 && row + 1.0 + margin as f32 <= rows as f32;
    // The caret's column, from the same paint pass that gave its row: its x
    // less the text's left edge, plus what is scrolled off. Wrapped text does
    // not scroll sideways, so there the caret is always across.
    let caret_col = |caret_x: f32| (caret_x - rect.left() - gutter_w) / char_w + view.scroll_x;
    // And across, by asking the follow itself: the caret counts as visible
    // exactly when following it would not move the view. Anything looser and
    // dragging the horizontal bar away from the caret would re-arm the follow
    // and be yanked straight back; anything stricter and a caret in the first
    // two columns, which no scroll can clear, would never re-arm at all.
    let across = |caret_x: f32| {
        across_to(caret_col(caret_x), view.scroll_x, view_cols) == view.scroll_x
    };
    let visible = |(index, caret_x): (usize, f32)| {
        on_screen(index as f32 - frac) && (wraps || across(caret_x))
    };
    if view.follow_cursor {
        // Positions in lines (`line_position`), as the rails and `ScrollTo`
        // count: wrapped, a line can be taller than the window, and a scroll in
        // whole lines could not hold a caret deep inside one on screen.
        let mut y = at;
        let mut x = view.scroll_x;
        let caret_row = wrap.map_or(0, |width| {
            let start = doc.line_range(cursor_line).0;
            row_of(&wrap_ranges(doc, tab_width, width.max(1), cursor_line), cursor - start)
        });
        // The scroll that puts the caret's row `above` rows below the top edge.
        let scroll_at = |above: usize| {
            let from = (folds.to_visible(cursor_line) as f64, caret_row);
            step_rows(doc, folds, tab_width, wrap, from, -(above as f32))
        };
        let top_at = |above: usize| line_position(doc, folds, tab_width, wrap, scroll_at(above));
        if view.center_cursor {
            // Somebody arrived here — a line number, a symbol out of a list —
            // so the line goes in the middle with its neighbours around it,
            // rather than one row inside whichever edge it came in through.
            // `ScrollTo` clamps, so the top and the bottom of a file simply do
            // not centre, which is the only sensible thing they can do.
            y = top_at(rows / 2);
        } else if !row.is_some_and(on_screen) {
            // The window of scrolls this view may sit in: `low` holds the
            // caret's row off the bottom edge, `high` off the top one, both
            // keeping the margin clear. The scroll is clamped into that window
            // rather than aimed at one of its edges — so it moves as little as
            // it can, and, because neither end is worked out from where the
            // view happens to be, the answer cannot disagree with itself two
            // frames running.
            //
            // The top edge is under the headers, and how many there are depends
            // on the line the scroll puts at the top. So `high` is looked for:
            // from where the caret is, or from the margin when it is off the
            // top, up to the first scroll whose headers stop short of it. It
            // stops at `low` at the latest, so `low <= high`.
            let lowest = rows.saturating_sub(margin + 1);
            let nearest = row.map_or(margin, |row| (row.ceil().max(0.0) as usize).max(margin)).min(lowest);
            let covered = |above: usize| match most {
                0 => 0,
                most => {
                    let first_line = folds.to_doc(scroll_at(above).0 as usize);
                    crate::state::fold::heads(&doc.text, tab_width.max(1), first_line, most).len()
                }
            };
            let low = top_at(lowest);
            let high = top_at((nearest..lowest).find(|&above| covered(above) + margin <= above).unwrap_or(lowest));
            y = y.clamp(low, high);
        }
        // Never past the end: the same clamp `ScrollTo` applies, so a view
        // already as far as it goes asks for nothing rather than asking for the
        // same impossible line on every frame.
        y = y.clamp(0.0, rail_max);

        // Wrapped text never scrolls sideways, so following the caret across is
        // only a question when it does not — and the answer is already drawn:
        // the caret's x is where the paint pass put it, which is its column
        // less the columns scrolled off. No line is expanded to work it out. A
        // caret with no row yet leaves it alone; the scroll above brings the
        // row back, and the frame that lays it out is the one that can say
        // where across it sits.
        if wraps {
            x = 0.0;
        } else if let Some((_, caret_x)) = here {
            x = across_to(caret_col(caret_x), view.scroll_x, view_cols);
        }

        // Arriving is answered once, so a centre asks even when it changes
        // nothing; a follow that has nothing to move keeps quiet.
        if view.center_cursor || y != at || x != view.scroll_x {
            actions.push(Action::ScrollTo { tab, y, x, follow: true });
        }
    } else if here.is_some_and(visible) {
        // Not following, and the caret is back on screen with its margin clear:
        // this view follows it again. The margin is part of the test on
        // purpose — armed the moment the caret merely appeared, the follow
        // would immediately scroll to clear the margin and drag the view out of
        // the user's hands while they were still scrolling.
        actions.push(Action::FollowCaret {
            tab,
            y: view.scroll_y,
            x: view.scroll_x,
        });
    }
        actions
    }
}

/// What the pointer was doing last frame: where it was, and when it stopped
/// there. Kept in egui's transient memory rather than in `AppState`, exactly as
/// a drag's grab offset is — it is a property of the gesture, and a state that
/// changed every time the pointer moved a pixel would be a state that is never
/// the same two frames running.
#[derive(Copy, Clone)]
struct Rest {
    pos: Pos2,
    since: f64,
    /// What we have already asked about from this rest, if anything. A word
    /// and not a character: a hand resting on a mouse crosses a character
    /// boundary without meaning anything by it, and a second question about
    /// the same word is answered with a second popup — which is a flash.
    asked: Option<Pointed>,
    /// The text it was resting on. Over any other it asks nothing until it
    /// moves: a pointer left lying there while somebody types, or goes to
    /// another tab, is no question.
    over: (TabId, u64),
}

/// What the pointer can rest on and be told about.
#[derive(Copy, Clone, PartialEq)]
enum Pointed {
    Word { start: usize, end: usize },
    /// The mark in the gutter of a line with problems.
    Mark { line: usize },
}

impl Pointed {
    /// Whether a popup is the answer about this.
    fn is_of(self, doc: &Document, popup: &crate::state::popup::Popup) -> bool {
        let of_mark = popup.kind == crate::state::popup::PopupKind::Problems;
        match self {
            Pointed::Word { start, end } => !of_mark && word_bounds(doc, popup.anchor) == (start, end),
            Pointed::Mark { line } => of_mark && doc.line_of(popup.anchor) == line,
        }
    }
}

/// Whether the pointer is inside the report this view is showing.
///
/// Its rect is last frame's, out of egui's memory, which is what it is for a
/// popup too: the box is drawn after the view it hangs off, so this frame's
/// rect does not exist yet, and one frame late is right — it keeps the box
/// from being dismissed by the pointer moving *onto* it.
fn report_here(state: &crate::state::AppState, ui: &egui::Ui, tab: TabId) -> bool {
    state
        .win()
        .report
        .as_ref()
        .filter(|r| r.view == tab)
        .and_then(|r| {
            ui.ctx()
                .memory(|mem| mem.area_rect(egui::Id::unique(("report", r.view, r.at))))
        })
        .zip(ui.ctx().pointer_latest_pos())
        .map(|(rect, pos)| rect.contains(pos))
        .unwrap_or(false)
}

/// When the pointer stopped being over the thing a transient popup answers
/// about. Kept beside [`Rest`], in egui's memory, for the same reason.
#[derive(Copy, Clone)]
struct Leaving {
    since: f64,
}

/// What a chord means over the line numbers rather than over the text.
///
/// The gutter is a column of lines, not of characters: there is no column to
/// point at there, so pointing at all means pointing at a whole line. Written
/// as a translation of the *resolved* command rather than as a second set of
/// bindings, so a mousemap that moves "add a caret" onto another modifier moves
/// "add a line" with it, and a chord this has nothing to say about — the
/// context menu, the side buttons — keeps working exactly as it does in text.
fn gutter(command: &crate::keymap::Command) -> crate::keymap::Command {
    use crate::keymap::Command;
    match command {
        Command::PlaceCursor => Command::SelectLine { add: false },
        Command::AddCaret => Command::SelectLine { add: true },
        Command::ExtendCursor => Command::ExtendCursorLines,
        other => other.clone(),
    }
}

/// How long a hover survives the pointer leaving the word, in milliseconds.
///
/// Leaving the word is how you dismiss a hover, and it is also the only way to
/// *reach* one: the popup hangs under the character it is about, so the pointer
/// has to cross the gap to get there. Closing the instant the word is behind it
/// makes the popup unreachable — you watch it vanish on the way. Long enough to
/// cross a line of text, short enough that a hover left behind still reads as
/// gone.
const GRACE_MS: f64 = 400.0;

/// Ask what is under the pointer once it has been still long enough.
///
/// The whole feature, and it is small because the popup it produces is the one
/// the chord produces: this only decides *when* to ask, and when the answer has
/// stopped being about what the pointer is on.
#[expect(clippy::too_many_arguments, reason = "each is a thing of its own that the caller has in hand")]
fn hover_watch(
    cx: &Ctx<'_>,
    ui: &egui::Ui,
    response: &egui::Response,
    tab: TabId,
    doc: &Document,
    layout: &Layout,
    m: &Metrics,
    gutter_w: f32,
    marks_w: f32,
) -> Vec<Action> {
    let state = cx.state;
    let mut actions = Vec::new();
    let popup = state.popup_for(tab);
    let transient = popup.filter(|p| p.transient && !p.is_of_typing());
    // The prose checker's report is not opened here — it is a click, not a
    // rest. What it still has to say about is the pointer being *inside* it:
    // a box floating over the text is a layer above, and asking the server
    // about the word underneath it while somebody is reading a complaint
    // about that word would put a second box over the first.
    let over_report = report_here(state, ui, tab);

    // Is the pointer inside what this view already opened? Its rect is last
    // frame's — a popup is drawn after the view it hangs off — and one frame
    // late is exactly right here: it stops the popup from being taken down by
    // the pointer moving *onto* it.
    //
    // The whole chain, not just the popup hanging off this view: a word in an
    // answer opens a second popup off the first, and that one is its own box
    // reaching past the first one's edges. Asking only about the first said
    // the pointer had left the moment it crossed into the second, and the
    // grace then took down the chain the pointer was reading.
    //
    // A menu that is up is about what is on screen, and takes the pointer off it.
    let over_popup = egui::Popup::is_any_open(ui.ctx()) || ui.ctx().pointer_latest_pos().is_some_and(|pos| {
        state.popup_chain(tab).iter().any(|p| {
            ui.ctx()
                .memory(|mem| mem.area_rect(egui::Id::unique(("popup", p.id))))
                .is_some_and(|rect| rect.contains(pos))
        })
    });

    let id = response.id.with("hover_rest");
    let leave_id = response.id.with("hover_leave");
    let now = ui.input(|i| i.time);
    let delay = state.lsp_settings.hover_delay_ms;

    // Take down what the pointer opened, once it has been away long enough to
    // mean it. Called every frame the pointer is off the word, and the clock
    // starts on the first of them.
    let close_after_grace = |actions: &mut Vec<Action>, clock: egui::Id, what: Action| {
        let since = ui.data_mut(|d| d.get_temp_mut_or(clock, Leaving { since: now }).since);
        let left = GRACE_MS - (now - since) * 1000.0;
        if left <= 0.0 {
            ui.data_mut(|d| d.remove::<Leaving>(clock));
            actions.push(what);
        } else {
            // The pointer may well have stopped moving; nothing else would
            // wake the frame loop in time to close it.
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(left.max(16.0) as u64));
        }
    };
    let stay = |clock: egui::Id| ui.data_mut(|d| d.remove::<Leaving>(clock));

    // Off the widget, dragging, over the gutter but for its marks, or out in the
    // blank beyond the end of a line: not a question. Resting past the last word
    // of a line is the pointer being nowhere, not the pointer being on that word.
    let target = response
        .hover_pos()
        .filter(|_| !ui.input(|i| i.pointer.any_down()))
        .and_then(|pos| {
            let x = pos.x - m.rect.left();
            if x < marks_w {
                return Some((pos, Pointed::Mark { line: layout.mark_under(m, doc, pos)? }, None));
            }
            let at = layout.char_under(m, pos).filter(|_| x >= gutter_w)?;
            let (start, end) = word_bounds(doc, at);
            Some((pos, Pointed::Word { start, end }, Some(at)))
        });

    let Some((pos, here, at)) = target else {
        // The pointer is *inside* what this view opened, which is why the text
        // no longer sees it: a popup is a layer above, and a layer above takes
        // the hover. Nothing changes — least of all the rest, whose `asked`
        // is the only thing stopping the same word from being asked again the
        // moment the popup stops covering the pointer. Forgetting it here is
        // what made a hover open, close and reopen forever.
        if over_popup {
            stay(leave_id);
            return actions;
        }
        // The pointer left the text. Anything it opened by resting goes with
        // it — after the grace, which is what makes a popup reachable at all.
        if transient.is_some() {
            close_after_grace(&mut actions, leave_id, Action::ClosePopupsOf { view: tab });
        }
        ui.data_mut(|d| d.remove::<Rest>(id));
        return actions;
    };

    let previous: Option<Rest> = ui.data(|d| d.get_temp(id));
    let over = (tab, doc.version);
    // Two pixels of slack: a hand resting on a mouse is never perfectly still.
    let moved = previous
        .map(|rest| rest.pos.distance(pos) > 2.0)
        .unwrap_or(true);
    let mut rest = match previous {
        Some(rest) if !moved => rest,
        // Moved, but not off the word it already asked about: the question
        // stays asked. Forgetting it would ask again — and the answer is on
        // its way, or being formatted, or already on screen, so asking again
        // is a second popup for the word that has one.
        // Of the same text: an answer about any other was dropped.
        Some(rest) if rest.asked == Some(here) && rest.over == over => Rest { pos, since: now, ..rest },
        _ => Rest {
            pos,
            since: now,
            asked: None,
            over,
        },
    };

    // A transient popup answers about one thing; the pointer wandering off it
    // makes the answer an answer to nothing. Asked every frame rather than
    // only on the ones where the pointer moved, because the grace has to keep
    // running while the pointer sits still one word to the left.
    //
    // And while it is still on it, asking again would replace that popup with
    // the same popup.
    let answered = transient.is_some_and(|popup| here.is_of(doc, popup));
    if transient.is_some() && !answered && !over_popup {
        close_after_grace(&mut actions, leave_id, Action::ClosePopupsOf { view: tab });
    } else {
        stay(leave_id);
    }

    // Only over something a server could name. Whitespace and punctuation are
    // not symbols, and asking about them is a round trip that can only come
    // back empty.
    let says_something = !matches!(here, Pointed::Word { start, end } if start == end);
    if delay > 0
        && says_something
        && rest.over == over
        && rest.asked != Some(here)
        && !answered
        && !over_popup
        && !over_report
    {
        let waited = (now - rest.since) * 1000.0;
        if waited >= delay as f64 {
            rest.asked = Some(here);
            actions.push(match here {
                Pointed::Mark { line } => Action::ShowLineProblems { view: tab, line },
                Pointed::Word { .. } => Action::LspQuery {
                    view: tab,
                    kind: crate::workers::lsp::Ask::Hover,
                    at,
                    auto: true,
                },
            });
        } else {
            // Nothing else would wake the frame loop: the pointer is still.
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(
                (delay as f64 - waited).max(16.0) as u64,
            ));
        }
    }
    ui.data_mut(|d| d.insert_temp(id, rest));

    actions
}

/// A link the text on screen spells: a URL, or a name that may be a file's.
#[derive(Clone)]
struct Linked {
    range: (usize, usize),
    /// `None` for a URL, which is a link by how it is spelled.
    name: Option<std::sync::Arc<str>>,
}

/// The links of the last frame, and what they were read off.
struct LinksRead {
    doc: crate::state::document::DocId,
    version: u64,
    /// The stretch of the document each row shows.
    rows: Vec<(usize, usize)>,
    links: std::sync::Arc<Vec<Linked>>,
    /// Each row's, by its text and from where that starts: a row that scrolled,
    /// or had a line typed above it, is not read again.
    by_text: std::collections::HashMap<u64, std::sync::Arc<[Linked]>>,
}

/// The links on the rows on screen, reading only the rows the last frame did
/// not have.
fn links_on_screen(ui: &egui::Ui, tab: TabId, view: &EditorView, doc: &Document, layout: &Layout, scroll_x: f32) -> std::sync::Arc<Vec<Linked>> {
    let rows: Vec<(usize, usize)> = layout
        .rows
        .iter()
        .map(|row| {
            let line = &layout.lines[row.line];
            let (from, to) = line.shown(row.range, scroll_x);
            (line.start + from, line.start + to)
        })
        .collect();
    let key = egui::Id::unique(("links", tab));
    let last = ui.data(|d| d.get_temp::<std::sync::Arc<LinksRead>>(key)).filter(|last| last.doc == view.doc);
    if let Some(last) = &last
        && last.version == doc.version
        && last.rows == rows
    {
        return last.links.clone();
    }
    let mut links: Vec<Linked> = Vec::new();
    let mut by_text = std::collections::HashMap::with_capacity(rows.len());
    for &(start, end) in rows.iter().filter(|(start, end)| start < end) {
        let (from, to) = doc.links_read(start, end);
        let said = {
            use std::hash::{Hash, Hasher};
            let mut hasher = rustc_hash::FxHasher::default();
            text_hash(doc.text.slice(from..to)).hash(&mut hasher);
            (start - from, end - from).hash(&mut hasher);
            // Links the text does not spell are the line's, not the text's.
            (!doc.links.is_empty()).then_some(from).hash(&mut hasher);
            hasher.finish()
        };
        let row = last.as_ref().and_then(|last| last.by_text.get(&said)).or_else(|| by_text.get(&said)).cloned().unwrap_or_else(|| {
            doc.links_in(start, end)
                .into_iter()
                .map(|(start, end, target)| Linked {
                    // A recorded one may begin further back than is read.
                    range: (start.saturating_sub(from), end - from),
                    name: match target {
                        crate::state::document::LinkTarget::Path(spec) => Some(spec.text.into()),
                        _ => None,
                    },
                })
                .collect()
        });
        for link in row.iter() {
            let range = (from + link.range.0, from + link.range.1);
            // One that wraps is on the row before as well.
            if links.last().is_none_or(|last| last.range.0 != range.0) {
                links.push(Linked { range, name: link.name.clone() });
            }
        }
        by_text.insert(said, row);
    }
    let links = std::sync::Arc::new(links);
    let read = LinksRead { doc: view.doc, version: doc.version, rows, links: links.clone(), by_text };
    ui.data_mut(|d| d.insert_temp(key, std::sync::Arc::new(read)));
    links
}

/// The link the pointer is over, while the modifier that follows links is
/// held. `None` the rest of the time, which is most of the time: nothing is
/// looked at unless the key is down and the pointer is on the text.
///
/// A URL is a link on sight. A file name is one only if there is a file — so
/// the first frame the pointer rests on a name asks the worker
/// ([`Action::ProbeLink`]) and underlines nothing, and the frames after it
/// draw the answer. Nothing that is not there ever underlines itself, and the
/// asking is one `metadata` call per name the pointer stops on.
#[expect(clippy::too_many_arguments, reason = "each is a thing of its own that the caller has in hand")]
fn link_under(
    state: &AppState,
    ui: &egui::Ui,
    response: &egui::Response,
    tab: TabId,
    doc: &Document,
    layout: &Layout,
    m: &Metrics,
    gutter_w: f32,
    actions: &mut Vec<Action>,
) -> Option<(usize, usize, crate::state::document::LinkTarget)> {
    // The modifier is what keeps a click on the text from being stolen from
    // the caret, in a hover as in a file. An outline is no text: its rows are
    // a list to pick from, and a click picks.
    if doc.outline.is_none() && !ui.input(|i| i.modifiers.command) {
        return None;
    }
    let pos = response
        .hover_pos()
        .filter(|p| p.x >= m.rect.left() + gutter_w)?;
    let (start, end, target) = doc.link_at(layout.char_at(m, pos))?;
    if matches!(target, crate::state::document::LinkTarget::Url(_) | crate::state::document::LinkTarget::Symbol(_)) {
        return Some((start, end, target));
    }
    match state
        .link_probe
        .as_ref()
        .filter(|probe| probe.about(tab, start, end, doc.version))
    {
        // Asked and answered: a file, or a word that merely looked like one.
        // Still asked, and the pointer resting still is no reason to paint
        // again — so the frame the answer lands on has to be asked for, or the
        // underline waits for whatever the user does next.
        Some(probe) => {
            if probe.found.is_none() {
                ui.ctx().request_repaint();
            }
            probe.found?.then_some((start, end, target))
        }
        // A name nobody has asked about yet — or a different one from the one
        // in the slot, which is the pointer having moved.
        None => {
            actions.push(Action::ProbeLink { view: tab, start, end });
            None
        }
    }
}

/// The colour the pointer is over, while the modifier that opens the wheel is
/// held. `None` the rest of the time, which is most of the time.
///
/// Nothing is computed: the colours came off the colourer with the highlights,
/// for the lines on screen, and this is a binary search of the one line the
/// pointer is on. A colour written in terms of another one answers `None` — the
/// swatch is drawn under it, but there is nothing to open a wheel on, and a
/// hand cursor over a value that will not respond to a click is the interface
/// promising something it cannot do.
fn swatch_under(
    state: &AppState,
    ui: &egui::Ui,
    response: &egui::Response,
    doc: &Document,
    layout: &Layout,
    m: &Metrics,
    gutter_w: f32,
) -> Option<(usize, usize)> {
    // A document that cannot be typed into cannot be picked in either, and a
    // window with the swatches off is not offering them.
    if doc.read_only || !state.settings().color_preview {
        return None;
    }
    if !ui.input(|i| i.modifiers.command) {
        return None;
    }
    let pos = response
        .hover_pos()
        .filter(|p| p.x >= m.rect.left() + gutter_w)?;
    // `char_under`, not `char_at`: the caret rounds to the nearest boundary,
    // so the half of the last character past its middle is a caret after the
    // value and an index no run covers.
    let at = layout.char_under(m, pos)?;
    let swatch = doc.color_at(at, false).filter(|swatch| swatch.pickable())?;
    Some((swatch.tint.start, swatch.tint.end))
}

/// What the caret came to rest inside, and whether it has been asked about.
/// Beside [`Rest`] in egui's memory and for the same reason: the clock is the
/// widget's, not the document's, and it restarts whenever the answer would be
/// about something else.
#[derive(Copy, Clone, PartialEq)]
struct Standing {
    word: (usize, usize),
    /// The tab it stands in, and the text there.
    of: (TabId, u64),
    since: f64,
    asked: bool,
}

/// Ask where else the name the caret is standing in is used, once it has stood
/// there long enough.
///
/// The shape of `hover_watch`, for the same reason and with the same cost: the
/// question is one round trip, so it is asked about the word the caret stopped
/// in rather than every word it walked through. Nothing opens — the answer is
/// underlines, drawn by the paint pass — so unlike a hover this has nothing to
/// take back down. What stops being drawn is decided at the draw
/// (`AppState::caret_occurrences`), which is what keeps the underlines from
/// outliving the caret being there by even one frame.
fn occurrence_watch(cx: &Ctx<'_>, ui: &egui::Ui, id: egui::Id, tab: TabId) -> Vec<Action> {
    let state = cx.state;
    let id = id.with("occurrence_rest");
    let delay = state.lsp_settings.occurrence_delay_ms;
    // Off, or a view that is not the one being typed in: underlines follow the
    // caret, and a view whose caret is not the one moving has nothing to say.
    // A popup is read rather than edited, and a second layer of dim lines
    // under an answer is noise over prose.
    if delay == 0 || !cx.is_active_tab || state.is_popup(tab) {
        return Vec::new();
    }
    let Some(word) = state.caret_word(tab) else {
        ui.data_mut(|d| d.remove::<Standing>(id));
        return Vec::new();
    };
    // Already answered, about this word and this text. Nothing to ask, and the
    // answer is on screen or was the word "nothing".
    if state.caret_occurrences(tab).is_some() {
        return Vec::new();
    }
    // The text the clock is about: an edit is a new question, even when the
    // caret ends up inside a run of the same characters.
    let of = (tab, state.doc_of(tab).map_or(0, |doc| doc.version));
    let now = ui.input(|i| i.time);
    let previous: Option<Standing> = ui.data(|d| d.get_temp(id));
    let mut standing = match previous {
        // The same word in the same text: the clock that started when the
        // caret arrived keeps running.
        Some(standing) if (standing.word, standing.of) == (word, of) => standing,
        _ => Standing { word, of, since: now, asked: false },
    };
    let mut actions = Vec::new();
    if !standing.asked {
        let waited = (now - standing.since) * 1000.0;
        if waited >= delay as f64 {
            standing.asked = true;
            actions.push(Action::LspQuery {
                view: tab,
                kind: crate::workers::lsp::Ask::Occurrences,
                at: None,
                auto: true,
            });
        } else {
            // A caret that is not moving is no input at all, and no input is
            // no frame — the same reason the hover asks for one.
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(
                (delay as f64 - waited).max(16.0) as u64,
            ));
        }
    }
    ui.data_mut(|d| d.insert_temp(id, standing));
    actions
}

/// How long the text and the lines on screen stay as they are before a server
/// is asked what it would draw on them.
const DECORATION_REST: f64 = 0.2;
/// The same for what is said of the whole file, which moves with the text
/// meanwhile: it is a bigger question, and the wait shows less.
const WHOLE_FILE_REST: f64 = 0.6;

/// Ask what a server would write and colour on the lines on screen, once they
/// have stood still. In blocks of a screen and one either side, so scrolling
/// by a line is not a question. Each tab remembers what it asked, so that coming
/// back to one is no question either.
fn decoration_watch(
    cx: &Ctx<'_>,
    ui: &egui::Ui,
    tab: TabId,
    layout: &Layout,
    rows_fit: usize,
) -> Vec<Action> {
    use crate::workers::lsp::Ask;
    /// What was asked about: the texts, the server's say, and the blocks.
    type About = ((u64, u64), (u64, u64), usize, usize);
    let state = cx.state;
    let (Some(view), Some(doc)) = (state.views.get(&tab), state.doc_of(tab)) else { return Vec::new() };
    let (Some(first), Some(last)) = (layout.lines.first(), layout.lines.last()) else { return Vec::new() };
    if state.is_popup(tab) || doc.path.is_none() {
        return Vec::new();
    }
    let settings = state.settings_for(state.syntax_of(view.doc));
    let block = rows_fit.max(1);
    // What a name is may be said in another file, and where a block ends is not.
    let about: About = ((doc.version, doc.beside), (state.decoration_epoch, view.decorated.round), first.line / block, last.line / block);
    let lines = (about.2.saturating_sub(1) * block, (about.3 + 2) * block);
    let now = ui.input(|i| i.time);
    let whole: About = ((doc.version, 0), about.1, 0, 0);
    let able = state.able(tab);
    let wanted = [
        (Ask::Hints, view.prefs.inlay_hints(settings), about, DECORATION_REST),
        (Ask::Tokens, view.prefs.semantic_colors(settings), about, DECORATION_REST),
        (Ask::Blocks, able.as_ref().is_some_and(|able| able.blocks) && view.prefs.folding(settings), whole, WHOLE_FILE_REST),
        (Ask::Colors, able.as_ref().is_some_and(|able| able.colors) && settings.color_preview, whole, WHOLE_FILE_REST),
    ];
    let mut actions = Vec::new();
    for (kind, on, about, rest) in wanted {
        let id = egui::Id::unique(("drawn by a server", tab, kind.method(&crate::workers::lsp::Detail::None)));
        if !on {
            ui.data_mut(|d| d.remove::<(About, f64, bool)>(id));
            continue;
        }
        let was = ui.data(|d| d.get_temp::<(About, f64, bool)>(id)).filter(|(was, ..)| *was == about);
        let (since, asked) = was.map_or((now, false), |(_, since, asked)| (since, asked));
        let due = since + rest - now;
        if !asked && due > 0.0 {
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(due));
        } else if !asked {
            actions.push(Action::LspDecorate { view: tab, kind, lines });
        }
        ui.data_mut(|d| d.insert_temp(id, (about, since, asked || due <= 0.0)));
    }
    actions
}

/// The part of a complaint's range that belongs on one visual row, in
/// characters of its line — `None` when none of it does.
///
/// A range with nothing between its ends is widened to a character first, so a
/// complaint about an insertion point is still visible, and *then* clipped to
/// the row. That order is the whole of this function. The other way round —
/// clip, then widen — turns a range that ended on an earlier row into
/// `row_start..row_start + 1`, and paints a mark under the first character of
/// the row: with word wrap on, under the first character of every row a long
/// line takes after the one the complaint was actually on.
fn mark_on_row(
    start: usize,
    end: usize,
    len: usize,
    row: (usize, usize),
) -> Option<(usize, usize)> {
    let start = start.min(len);
    let end = end.min(len).max(start + 1);
    let (start, end) = (start.max(row.0), end.min(row.1));
    (end > start).then_some((start, end))
}

/// Underline a character range, one segment per visual row it covers — a
/// wrapped link is still one link. Bounded by the rows on screen, like
/// everything else here.
fn underline(
    painter: &egui::Painter,
    m: &Metrics,
    layout: &Layout,
    range: (usize, usize),
    color: egui::Color32,
    kind: Underline,
) {
    for (index, row) in layout.rows.iter().enumerate() {
        let line = &layout.lines[row.line];
        let (row_start, row_end) = (line.start + row.range.0, line.start + row.range.1);
        let (from, to) = (line.underlined_from(range.0).max(row_start), range.1.min(row_end));
        if from >= to {
            continue;
        }
        let y = m.top + (index + 1) as f32 * m.row_h - m.frac * m.row_h - m.lead - 1.5;
        underline_at(painter, layout.x_of(m, row, from), layout.x_of(m, row, to), y, color, kind);
    }
}

/// Whichever of `a` and `b` is farther in brightness from `from`.
fn farther(from: Color32, a: Color32, b: Color32) -> Color32 {
    let level = |c: Color32| {
        let [r, g, b, _] = c.to_srgba_unmultiplied();
        0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32
    };
    match (level(a) - level(from)).abs() >= (level(b) - level(from)).abs() {
        true => a,
        false => b,
    }
}

/// One line under text from `x1` to `x2`, in any of the ways Sublime draws one.
fn underline_at(painter: &egui::Painter, x1: f32, x2: f32, y: f32, color: Color32, kind: Underline) {
    let stroke = Stroke::new(1.0, color);
    match kind {
        Underline::None => {}
        Underline::Plain => {
            painter.line_segment([Pos2::new(x1, y), Pos2::new(x2, y)], stroke);
        }
        Underline::Stippled => {
            let mut x = x1;
            while x < x2 {
                painter.line_segment([Pos2::new(x, y), Pos2::new((x + 1.5).min(x2), y)], stroke);
                x += 3.0;
            }
        }
        Underline::Squiggly => {
            let mut points = Vec::new();
            let mut x = x1;
            let mut up = true;
            while x < x2 {
                points.push(Pos2::new(x, if up { y - 1.0 } else { y + 1.0 }));
                x += 2.0;
                up = !up;
            }
            points.push(Pos2::new(x2, if up { y - 1.0 } else { y + 1.0 }));
            painter.add(egui::Shape::line(points, stroke));
        }
    }
}

/// What a run of text is drawn like once the scheme, the selection and the
/// marked brackets and tags have all had their say.
#[derive(Copy, Clone, Debug, PartialEq)]
struct Drawn {
    fg: Color32,
    bg: Option<Color32>,
    font: Font,
    struck: bool,
}

/// A run of one row drawn alike, in character offsets into its line.
struct Run {
    from: usize,
    to: usize,
    drawn: Drawn,
}

/// What `text_runs` needs to know about one row.
struct RowText<'a> {
    scheme: &'a crate::user::color_scheme::ColorScheme,
    doc: &'a Document,
    line: &'a LineLayout,
    spans: &'a [crate::syntax::Span],
    palette: Option<&'a [Style]>,
    /// The row, in character offsets into its line.
    row: (usize, usize),
    /// Selections reaching the row, absolute.
    selections: &'a [(usize, usize)],
    /// The scheme's own selection foreground; transparent says none.
    selection_fg: Color32,
    /// Marked brackets, and marked tag names, absolute.
    brackets: &'a [usize],
    around: &'a [usize],
    tags: &'a [(usize, usize)],
    /// Other places the search matches, absolute.
    matches: &'a [(usize, usize)],
    /// What the server says the names on screen are, absolute and sorted.
    meant: &'a [Meant],
    /// What it says is unused or deprecated on this line, absolute.
    told: &'a [Told],
}

/// Code a server says nobody uses, or nobody should.
struct Told {
    start: usize,
    end: usize,
    unused: bool,
    deprecated: bool,
}

/// How much of its colour text nobody uses keeps.
const FADED: f32 = 0.5;

/// The runs of a row, each drawn alike, neighbours of one look merged: a
/// string and the quotes round it are one draw call. Cut wherever a
/// selection, a marked bracket or a marked tag starts or stops, since each can
/// change how the text under it is drawn.
fn text_runs(row: &RowText) -> Vec<Run> {
    let RowText { scheme, doc, line, spans, palette, .. } = *row;
    let g = scheme.globals();
    let (row_start, row_end) = row.row;
    let plain = Style { fg: g.foreground, ..Style::default() };
    let style_of = |scope: u32| palette.and_then(|p| p.get(scope as usize).copied()).unwrap_or(plain);
    // The brackets marked in the text itself, and how: those round a caret last.
    let is_in_text = |marks: &GlobalMarks| marks.foreground || marks.bold || marks.italic;
    let bracket_marks: Vec<(&[usize], GlobalMarks, Color32)> = [
        (row.brackets, g.brackets_options, g.brackets_foreground),
        (row.around, g.bracket_contents_options, g.bracket_contents_foreground),
    ]
    .into_iter()
    .filter(|(at, marks, _)| !at.is_empty() && is_in_text(marks))
    .collect();
    let local = |abs: usize| abs.saturating_sub(line.start).clamp(row_start, row_end);
    let mut cuts: Vec<usize> = Vec::new();
    for &(s, e) in row.selections {
        cuts.extend([local(s), local(e)]);
    }
    for &at in bracket_marks.iter().flat_map(|(at, ..)| *at) {
        cuts.extend([local(at), local(at + 1)]);
    }
    if g.tags_options.foreground {
        for &(s, e) in row.tags {
            cuts.extend([local(s), local(e)]);
        }
    }
    let match_fg = (g.find_highlight_foreground.a() > 0).then_some(g.find_highlight_foreground);
    if match_fg.is_some() {
        for &(s, e) in row.matches {
            cuts.extend([local(s), local(e)]);
        }
    }
    let (from, to) = (line.start + row_start, line.start + row_end);
    let first = row.meant.partition_point(|meant| meant.end <= from);
    let meant = &row.meant[first..];
    let meant = &meant[..meant.partition_point(|meant| meant.start < to)];
    for &Meant { start, end, .. } in meant {
        cuts.extend([local(start), local(end)]);
    }
    for told in row.told {
        cuts.extend([local(told.start), local(told.end)]);
    }
    // The runs this line wants heavier: a hover's emphasis, and nothing at all
    // in a file.
    let emphasis = doc.emphasis_on(line.line);
    for run in emphasis {
        cuts.extend([run.start as usize, run.end as usize]);
    }
    cuts.sort_unstable();
    cuts.dedup();
    // The pieces the spans make, gaps between them in the plain style, each
    // with the whole token it is part of.
    struct Piece {
        from: usize,
        to: usize,
        style: Style,
        token: Option<(usize, usize)>,
    }
    let mut pieces: Vec<Piece> = Vec::new();
    let mut col = row_start;
    // From the first that reaches this row: a long line wrapped into many rows
    // has all its spans here, once for each of them.
    let first = spans.partition_point(|span| span.end as usize <= row_start);
    for span in spans[first..].iter().take_while(|span| (span.start as usize) < row_end) {
        let (s, e) = ((span.start as usize).max(row_start), (span.end as usize).min(row_end));
        if s > col {
            pieces.push(Piece { from: col, to: s, style: plain, token: None });
        }
        if e > s {
            let token = Some((span.start as usize, span.end as usize));
            pieces.push(Piece { from: s, to: e, style: style_of(span.scope), token });
        }
        col = e.max(col);
    }
    if col < row_end {
        pieces.push(Piece { from: col, to: row_end, style: plain, token: None });
    }
    let mut runs: Vec<Run> = Vec::new();
    for Piece { from, to, style, token } in pieces {
        // A hashed foreground is picked by the whole token's text, not by the
        // part this row shows — clamped to the line, since a map may still
        // describe the text before an edit.
        let fg = match (style.hashed, token.map(|(s, e)| (s, e.min(line.end - line.start)))) {
            (Some(_), Some((s, e))) if s < e => {
                let token: String = doc.text.slice(line.start + s..line.start + e).chars().collect();
                scheme.hashed(&style, &token)
            }
            _ => style.fg,
        };
        let mut at = from;
        let first = cuts.partition_point(|&c| c <= from);
        for &cut in cuts[first..].iter().take_while(|&&c| c < to).chain(std::iter::once(&to)) {
            let abs = line.start + at;
            let mut drawn = Drawn { fg, bg: style.bg, font: style.font, struck: false };
            for run in emphasis.iter().filter(|run| (run.start as usize..run.end as usize).contains(&at)) {
                drawn.font.bold |= !run.slanted;
                drawn.font.italic |= run.slanted;
            }
            let named = meant[..meant.partition_point(|meant| meant.start <= abs)].last().filter(|meant| abs < meant.end);
            if let Some(color) = named.and_then(|meant| scheme.of_named(meant.scope)) {
                drawn.fg = color;
            }
            for told in row.told.iter().filter(|told| abs >= told.start && abs < told.end) {
                drawn.struck |= told.deprecated;
                if told.unused {
                    drawn.fg = g.background.lerp_to_gamma(drawn.fg, FADED);
                }
            }
            // A selected match is a selection, drawn as one.
            if row.selections.iter().any(|&(s, e)| abs >= s && abs < e) {
                let own = style.selection_fg.or((row.selection_fg.a() > 0).then_some(row.selection_fg));
                if let Some(c) = own {
                    drawn.fg = c;
                }
            } else if let Some(c) = match_fg
                && row.matches.iter().any(|&(s, e)| abs >= s && abs < e)
            {
                drawn.fg = c;
            }
            if let Some((_, marks, color)) = bracket_marks.iter().find(|(at, ..)| at.contains(&abs)) {
                if marks.foreground {
                    drawn.fg = *color;
                }
                drawn.font.bold |= marks.bold;
                drawn.font.italic |= marks.italic;
            }
            if g.tags_options.foreground && row.tags.iter().any(|&(s, e)| abs >= s && abs < e) {
                drawn.fg = g.tags_foreground;
            }
            match runs.last_mut() {
                Some(last) if last.to == at && last.drawn == drawn => last.to = cut,
                _ => runs.push(Run { from: at, to: cut, drawn }),
            }
            at = cut;
        }
    }
    runs
}

/// Slanted, but for what joins.
fn slanted(text: &str, font: &FontId, color: Color32) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob { break_on_newline: false, ..Default::default() };
    let format = egui::TextFormat::simple(font.clone(), color);
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        let upright = joins(first);
        let (piece, after) = rest.split_at(rest.find(|c| joins(c) != upright).unwrap_or(rest.len()));
        job.append(piece, 0.0, egui::TextFormat { italics: !upright, ..format.clone() });
        rest = after;
    }
    job
}

/// Glyphs in a font style: italic as egui slants it, bold as the same glyphs
/// drawn again (`ink::BOLD`), glow as a faint halo.
fn glyphs(painter: &egui::Painter, at: Pos2, align: Align2, text: &str, font: &FontId, color: Color32, style: Font) {
    let draw = |at: Pos2, color: Color32| {
        if style.italic {
            let galley = painter.layout_job(slanted(text, font, color));
            let rect = align.anchor_size(at, galley.size());
            painter.galley(rect.min, galley, color);
        } else {
            painter.text(at, align, text, font.clone(), color);
        }
    };
    if style.glow {
        let halo = color.gamma_multiply(0.25);
        for (dx, dy) in [(-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0)] {
            draw(at + Vec2::new(dx, dy), halo);
        }
    }
    draw(at, color);
    if style.bold {
        draw(at + Vec2::new(crate::ui::ink::BOLD, 0.0), color);
    }
}

/// The run of identifier characters around a character index; nothing at
/// `at` when it goes on past `WORD_REACH`, since this is asked every frame.
pub fn word_bounds(doc: &Document, at: usize) -> (usize, usize) {
    crate::state::run_around(&doc.text, at, WORD_REACH, |c| c.is_alphanumeric() || c == '_')
}

/// One logical line, laid out for the screen.
///
/// `chars`/`cols` are the tab-expanded form and the display column of each
/// character; `rows` are the character ranges of the visual rows it occupies —
/// exactly one unless word wrap broke it up.
/// Where each column of the gutter starts, and where the gutter ends: a `gap`
/// before each column that is there, and `tail` after the last of them.
///
/// A column with nothing in it has no width and takes no gap — which is what
/// makes turning the numbers, the marks or the arrows off a column and a gap
/// removed rather than a case with its own spacing. The gutter that has none of
/// the three is still the band saying which lines the carets are on, so it
/// keeps both ends' air and nothing between them.
fn gutter_layout(columns: [f32; 3], gap: f32, tail: f32) -> ([f32; 3], f32) {
    let mut x = gap;
    let mut starts = [0.0; 3];
    for (index, width) in columns.iter().enumerate() {
        starts[index] = x;
        if *width > 0.0 {
            x += width + gap;
        }
    }
    // `x` is past the gap the last column left behind, which the tail replaces.
    let edge = match columns.iter().any(|w| *w > 0.0) {
        true => x - gap + tail,
        false => gap + tail,
    };
    (starts, edge)
}

/// How far either side of a row a tab of find results looks for matches to
/// mark, in characters.
const FOUND_REACH: usize = 1024;

struct LineLayout {
    line: usize,
    start: usize,
    end: usize,
    /// The cells of the line, and where each character starts among them, as
    /// far as it is laid out: a line longer than the view is laid out only to
    /// past its edge (`Layout::visible`).
    chars: Vec<char>,
    cols: Vec<u32>,
    /// Sorted by column, and usually empty: what this line has that the text
    /// pass will not draw.
    marks: Vec<Mark>,
    /// Sorted by column: the graphemes the text pass draws one at a time.
    clusters: Vec<Cluster>,
    /// The last line of the block folded away under this one, when this line
    /// heads a fold. What the gutter's arrow and the mark at the end of the
    /// text are drawn from — read off the folds once, here, rather than looked
    /// up again by each of them.
    folded: Option<usize>,
    /// Its indentation, `None` when blank: what says whether a block starts
    /// here, read off the text already in hand (`Layout::foldable`).
    indent: Option<u32>,
    /// How far in the rows after its first start.
    hang: u32,
}

impl LineLayout {
    /// Where its text starts, its indentation passed over.
    fn text_from(&self) -> usize {
        let blank = self.chars.iter().take_while(|c| c.is_whitespace()).count() as u32;
        self.cols.partition_point(|col| *col < blank)
    }

    /// Where a line under a range that starts at `start` is drawn from on this
    /// one: not under the indentation of a line it only goes on over.
    fn underlined_from(&self, start: usize) -> usize {
        match start < self.start {
            true => self.start + self.text_from(),
            false => start,
        }
    }

    /// The column drawn at the left edge of the row starting at `row_start`:
    /// the row's own, less how far in it is drawn.
    fn base(&self, row_start: usize) -> u32 {
        match row_start {
            0 => 0,
            _ => self.col(row_start).saturating_sub(self.hang),
        }
    }

    /// The column character `at` starts at. Past what is laid out, a column
    /// a character from where it stopped, which only a wide one exceeds: the
    /// view follows a caret there, and the next frame lays it out.
    fn col(&self, at: usize) -> u32 {
        let laid = self.cols.len() - 1;
        let at = at.min(self.end - self.start);
        match at.checked_sub(laid) {
            Some(past) => self.cols[laid] + past as u32,
            None => self.cols[at],
        }
    }

    /// The part of a row that can be on screen, `left` columns along: a line of
    /// a megabyte has a million tokens, and a screenful of them to draw.
    fn shown(&self, (start, end): (usize, usize), left: f32) -> (usize, usize) {
        let from = self.cols.partition_point(|col| (*col as f32) <= left).saturating_sub(1);
        let end = end.min(self.cols.len() - 1);
        (start.max(from).min(end), end)
    }
}

struct VisualRow {
    /// Index into `Layout::lines`.
    line: usize,
    /// Character offsets within that line.
    range: (usize, usize),
}

/// Everything on screen, laid out once per frame.
///
/// Bounded by the rows that fit in the rect, never by the document: a wrapped
/// 5000-column line still costs the rows it occupies on screen, because the
/// walk stops as soon as the rect is full. Painting, the caret and hit testing
/// all read this one structure, so they cannot disagree about where a
/// character was drawn.
struct Layout {
    lines: Vec<LineLayout>,
    rows: Vec<VisualRow>,
    /// The last row is the end of the document, so the blank below it is past
    /// the end of the text rather than rows the rect had no room for.
    ends: bool,
}


/// How many carets off each edge of the screen are asked for their pair.
///
/// A pair is worth marking when one of its ends is on screen, and the end on
/// screen may belong to a caret that is not: the caret sits on the `{` at the
/// top of a function and the user scrolls down to the `}`. So the carets just
/// off the edges are asked too — but *how many* of them has to be a number,
/// because "every caret within the scan limit" is a caret per character of it,
/// and each one asked is a scan of the limit. The nearest few are the ones
/// whose partner can plausibly be on screen; a hundred carets above the fold
/// are a hundred pairs nobody is looking at.
const MATCH_OFFSCREEN: usize = 8;

/// The carets whose bracket or tag pair could have an end on screen: the ones
/// inside the laid-out span, plus up to [`MATCH_OFFSCREEN`] either side of it
/// within `limit` characters — the distance past which the scan gives up
/// anyway, so a caret further off than that could not reach the screen.
///
/// Only *placed* carets, never one dragging a selection: a selection already
/// says what it covers, and marking the bracket at its far end says it twice
/// in a fainter colour.
fn matching_carets(
    carets: &[Caret],
    span: (usize, usize),
    limit: usize,
) -> impl Iterator<Item = &Caret> + '_ {
    let (lo, hi) = span;
    // The window the scan can reach out of, then the on-screen part of it: the
    // slice to ask is that part with a few carets of margin at each end.
    let reach = carets_range(carets, lo.saturating_sub(limit), hi.saturating_add(limit));
    let near = &carets[reach];
    let on = carets_range(near, lo, hi);
    let first = on.start.saturating_sub(MATCH_OFFSCREEN);
    let last = (on.end + MATCH_OFFSCREEN).min(near.len());
    near[first..last].iter().filter(|c| c.anchor == c.cursor)
}

/// The slice of carets reaching into `start..=end`. They are sorted and
/// disjoint, so it is contiguous and both ends are a binary search.
fn carets_range(carets: &[Caret], start: usize, end: usize) -> std::ops::Range<usize> {
    let first = carets.partition_point(|c| c.range().1 < start);
    let last = carets.partition_point(|c| c.range().0 <= end);
    first..last.max(first)
}

/// The carets whose selection (or bare position) reaches into `start..=end`.
///
/// Carets are sorted and never overlap, so the answer is one contiguous slice:
/// a binary search for the first one that reaches `start`, then forward until
/// one starts past `end`. That keeps per-row caret work proportional to the
/// carets actually on that row, not to how many exist.
fn carets_touching(
    carets: &[Caret],
    start: usize,
    end: usize,
) -> impl Iterator<Item = &Caret> + '_ {
    let lo = carets.partition_point(|c| c.range().1 < start);
    carets[lo..].iter().take_while(move |c| c.range().0 <= end)
}

/// Whether the line spanning `start..end` is one of the lines in play: a caret
/// stands on it, or a selection reaches into it.
///
/// What the current-line band asks, in the text and in the gutter, so the two
/// can never disagree about which lines are lit. A selection is where the work
/// is about to happen just as much as a bare caret is, so three lines selected
/// is three lines banded rather than only the one the cursor ended on — and a
/// selection that merely *ends* at this line's first character has taken
/// nothing from it, so `to > start` and not `>=`.
///
/// Bounded by the carets that reach this line, found by binary search: a caret
/// on every line still costs one lookup per row on screen.
fn in_play(carets: &[Caret], start: usize, end: usize) -> bool {
    carets_touching(carets, start, end).any(|c| {
        let (from, to) = c.range();
        (c.cursor >= start && c.cursor <= end) || (from <= end && to > start)
    })
}

/// How far each laid-out line's indentation reaches, in display columns.
///
/// A blank line has no indentation of its own, and drawing nothing on it would
/// break every guide on the screen at every empty line in a function — which is
/// most of them. So it borrows: the narrower of the nearest indented line above
/// and the nearest below, which is the level the block it sits in is at.
///
/// Both neighbours are looked for *within the layout*, never in the document.
/// It costs two passes over the lines on screen and never a walk to find where
/// a block started, which could be the length of the file. The price is that a
/// run of blank lines at the very top of the window takes its level from below
/// alone until the line above it scrolls in — a guide that grows a little as
/// you scroll, rather than a scroll that reads the file to avoid it.
fn indents(layout: &Layout) -> Vec<u32> {
    let own: Vec<Option<u32>> = layout
        .lines
        .iter()
        .map(|line| {
            line.chars
                .iter()
                .position(|c| *c != ' ')
                .map(|col| col as u32)
        })
        .collect();
    let mut out = vec![0u32; own.len()];
    let mut above = 0u32;
    for (i, indent) in own.iter().enumerate() {
        if let Some(col) = indent {
            above = *col;
        }
        out[i] = above;
    }
    let mut below = 0u32;
    for i in (0..own.len()).rev() {
        match own[i] {
            Some(col) => {
                below = col;
                out[i] = col;
            }
            None => out[i] = out[i].min(below),
        }
    }
    out
}

/// The guide of the block a caret is in, and the laid-out lines it runs down.
struct ActiveGuide {
    col: u32,
    lines: std::ops::Range<usize>,
}

/// One for each line on screen with a caret in a block. A block whose caret is
/// off the screen has none: finding it is a walk of the file.
fn active_guides(layout: &Layout, indents: &[u32], carets: &[Caret], tab_stop: u32) -> Vec<ActiveGuide> {
    let (start, end) = layout.span();
    let mut found: Vec<ActiveGuide> = Vec::new();
    let mut last = None;
    for caret in carets_touching(carets, start, end).filter(|caret| (start..=end).contains(&caret.cursor)) {
        let Some(at) = layout.lines.partition_point(|line| line.start <= caret.cursor).checked_sub(1) else { continue };
        if last.replace(at) == Some(at) {
            continue;
        }
        // The first level has no guide: it is the edge of the text.
        let col = indents[at].saturating_sub(1) / tab_stop * tab_stop;
        if col == 0 || found.iter().any(|guide| guide.col == col && guide.lines.contains(&at)) {
            continue;
        }
        let is_out = |indent: &u32| *indent <= col;
        let first = indents[..at].iter().rposition(is_out).map_or(0, |out| out + 1);
        let end = indents[at..].iter().position(is_out).map_or(indents.len(), |out| at + out);
        found.push(ActiveGuide { col, lines: first..end });
    }
    found
}

impl Layout {
    /// Character span the laid-out lines cover — what can possibly be drawn.
    fn span(&self) -> (usize, usize) {
        match (self.lines.first(), self.lines.last()) {
            (Some(first), Some(last)) => (first.start, last.end),
            _ => (0, 0),
        }
    }

    /// `first_line` is a *document* line — the one the top row shows. What
    /// follows it is what the view is not hiding: a fold's head is laid out and
    /// the walk resumes past its last line, so the rows are the rows on screen
    /// and nothing below a collapsed block is read at all.
    /// `skip` is how many rows of that first line are above the top edge —
    /// what wrapping alone can have, and the only thing here that is about
    /// where the view is rather than what is in it. `right` is the column the
    /// view's right edge is at when it does not wrap.
    ///
    /// A line is laid out only as far as it can be drawn: to the edge, or to
    /// the last row on screen. A minified file is one line of megabytes, and
    /// laying it out whole was most of every frame of it.
    // Nine independent inputs to a layout: the document, what is folded in
    // it, and seven numbers about how this one view is drawing it. A struct of
    // them would have to be built at the one call site and taken apart here.
    #[expect(clippy::too_many_arguments, reason = "each is a thing of its own that the caller has in hand")]
    fn visible(
        doc: &Document,
        folds: &Folds,
        tab_width: usize,
        first_line: usize,
        skip: usize,
        max_rows: usize,
        wrap: Option<usize>,
        right: f32,
        whitespace: bool,
    ) -> Layout {
        let mut layout = Layout {
            lines: Vec::new(),
            rows: Vec::new(),
            ends: false,
        };
        let line_count = doc.len_lines();
        let mut line = first_line;
        // One buffer for every line on screen rather than a String each, and
        // one walk down the rope rather than a descent per line.
        let mut raw = String::new();
        let mut walk = LineWalk::new(&doc.text, true);
        while line < line_count && layout.rows.len() < max_rows {
            let (start, n, whole) = walk.at(line);
            let end = start + n;
            let index = layout.lines.len();
            let hang = doc.hang(line);
            let above = if index == 0 { skip } else { 0 };
            let wanted = above + max_rows - layout.rows.len();
            // A first guess at how much of the line is drawn, doubled until it
            // covers that: a column holds at most one character but for the
            // zero-width ones, which is what the doubling is for.
            let mut laid = match wrap {
                Some(width) => (wanted + 1).saturating_mul(width.max(1)),
                None => (right.max(0.0).ceil() as usize).saturating_add(1),
            }
            .min(n);
            let (Expanded { chars, cols, marks, clusters }, mut ranges) = loop {
                raw.clear();
                if laid == n {
                    // The whole line, its terminator off: no descent to cut it.
                    whole.chunks().for_each(|chunk| raw.push_str(chunk));
                    raw.truncate(crate::state::needle::without_break(&raw).len());
                } else {
                    whole.slice(..laid).chunks().for_each(|chunk| raw.push_str(chunk));
                }
                let expanded = expand(&raw, tab_width, whitespace);
                let ranges = match wrap {
                    Some(width) => wrap_rows(&raw, &expanded.cols, laid, width.max(1), hang),
                    None => vec![(0, n)],
                };
                // Past the rows wanted, the last of them is whole.
                let enough = match wrap {
                    Some(_) => ranges.len() > wanted,
                    None => expanded.cols[laid] as f32 >= right,
                };
                if laid == n || enough {
                    break (expanded, ranges);
                }
                laid = laid.max(1).saturating_mul(2).min(n);
            };
            if laid < n && wrap.is_some() {
                // Where the laying out stopped, not where the row does.
                ranges.pop();
            }
            // Only the first line has rows above the top edge, and a `skip`
            // past its last row is a line that has been edited shorter since
            // the scroll was taken — the last row of it, never nothing.
            let skip = above.min(ranges.len().saturating_sub(1));
            layout.lines.push(LineLayout {
                line,
                start,
                end,
                chars,
                cols,
                marks,
                clusters,
                folded: folds.fold_at(line),
                // Out of what is in hand, unless the line was cut short of it.
                hang: wrap.map_or(0, |width| hang.min(width / 2)) as u32,
                indent: match laid == n {
                    true => crate::state::fold::indent_of(raw.chars(), tab_width),
                    false => crate::state::fold::indent_of(whole.chars(), tab_width),
                },
            });
            for range in ranges.into_iter().skip(skip) {
                if layout.rows.len() >= max_rows {
                    break;
                }
                layout.rows.push(VisualRow { line: index, range });
            }
            line = folds.next_line(line);
        }
        // Running out of lines is not enough: the rect can fill partway
        // through the last one.
        layout.ends = line >= line_count
            && layout.rows.last().is_none_or(|row| {
                let last = &layout.lines[row.line];
                row.range.1 == last.end - last.start
            });
        layout
    }

    /// Whether a block starts on the line at `index`: `fold::foldable`,
    /// answered from the lines laid out below it, and from the rope only when
    /// the question runs past them — the last rows, or a fold in the way.
    fn foldable(&self, index: usize, text: &ropey::Rope, tab_width: usize) -> bool {
        let entry = &self.lines[index];
        let Some(own) = entry.indent else {
            return false;
        };
        for (want, next) in (entry.line + 1..).zip(&self.lines[index + 1..]) {
            if want > entry.line + crate::state::fold::HEAD_GAP {
                return false;
            }
            if next.line != want {
                break;
            }
            if let Some(col) = next.indent {
                return col > own;
            }
        }
        crate::state::fold::foldable(text, tab_width, entry.line)
    }

    /// Widest laid-out line, in display columns. What is on screen is all we
    /// may look at: measuring the document would be a scan of the document.
    /// How many characters into its line the furthest row on screen draws:
    /// each wrapped row whole, or an unwrapped one as far as the column at
    /// `right`. A character the edge cuts through is drawn.
    fn reach(&self, right: Option<f32>) -> usize {
        self.rows
            .iter()
            .map(|row| match right {
                Some(right) => {
                    let cols = &self.lines[row.line].cols;
                    let drawn = cols[..row.range.1.min(cols.len())].partition_point(|col| (*col as f32) < right);
                    drawn.max(row.range.0)
                }
                None => row.range.1,
            })
            .max()
            .unwrap_or(0)
    }

    fn widest(&self) -> f32 {
        self.lines
            .iter()
            .map(|l| l.col(l.end - l.start) as f32)
            .fold(0.0, f32::max)
    }

    /// Visual row under a point, as an index into `rows`.
    fn row_at(&self, m: &Metrics, pos: Pos2) -> usize {
        let rel = (pos.y - m.top) / m.row_h + m.frac;
        (rel.floor().max(0.0) as usize).min(self.rows.len().saturating_sub(1))
    }

    /// Document line under a point.
    fn line_at(&self, m: &Metrics, pos: Pos2) -> usize {
        match self.rows.get(self.row_at(m, pos)) {
            Some(row) => self.lines[row.line].line,
            None => m.first_line,
        }
    }

    /// Character index under a point — the inverse of where painting put it.
    /// Below the end of the document is the end of it, whatever the column, so
    /// a press out there and a drag upwards selects everything.
    fn char_at(&self, m: &Metrics, pos: Pos2) -> usize {
        let index = self.row_at(m, pos);
        let Some(row) = self.rows.get(index) else {
            return 0;
        };
        let line = &self.lines[row.line];
        let below = (pos.y - m.top) / m.row_h + m.frac >= self.rows.len() as f32;
        if self.ends && below {
            return line.start + row.range.1;
        }
        let (row_start, row_end) = row.range;
        let cols = &line.cols;
        let base = line.base(row_start);
        let want = ((pos.x - m.text_x0) / m.char_w).round().max(0.0) as u32 + base;

        // cols is non-decreasing: find the character whose column is nearest,
        // and never leave this row.
        let idx = match cols.binary_search(&want) {
            Ok(i) => i,
            Err(i) => {
                if i == 0 {
                    0
                } else if i >= cols.len() {
                    cols.len() - 1
                } else if want - cols[i - 1] <= cols[i] - want {
                    i - 1
                } else {
                    i
                }
            }
        };
        line.start + grapheme_start(cols, idx.clamp(row_start, row_end))
    }

    /// Character index under a point, or `None` when the point is not over a
    /// character at all: past the end of that row's text, before its first
    /// column, or below the last row.
    ///
    /// `char_at` clamps, and has to — a click past the end of a line means the
    /// end of that line. A *hover* there means nothing, and answering it with
    /// the last character is how a popup about the last word of a line came up
    /// with the pointer sitting out in the blank margin beside it.
    fn char_under(&self, m: &Metrics, pos: Pos2) -> Option<usize> {
        let rel = (pos.y - m.top) / m.row_h + m.frac;
        if rel < 0.0 {
            return None;
        }
        let row = self.rows.get(rel.floor() as usize)?;
        let line = &self.lines[row.line];
        let (row_start, row_end) = row.range;
        let base = line.base(row_start);
        let x = (pos.x - m.text_x0) / m.char_w;
        if x < 0.0 {
            return None;
        }
        // The column the pointer is *in*, not the boundary it is nearest: this
        // is a containment test, so the cell after the last character is out.
        let col = x.floor() as u32 + base;
        if col < line.col(row_start) || col >= line.col(row_end) {
            return None;
        }
        // The character whose cells hold that column: the last to start at or
        // before it, taken back to the start of its grapheme.
        let at = line.cols.partition_point(|&c| c <= col).saturating_sub(1);
        Some(line.start + grapheme_start(&line.cols, at.clamp(row_start, row_end.saturating_sub(1))))
    }

    /// The line whose mark in the gutter is at this height, where it has one:
    /// for a problem of its own, or in what is folded under it.
    fn mark_under(&self, m: &Metrics, doc: &Document, pos: Pos2) -> Option<usize> {
        let rel = (pos.y - m.top) / m.row_h + m.frac;
        let row = self.rows.get(rel.floor() as usize).filter(|row| rel >= 0.0 && row.range.0 == 0)?;
        let line = &self.lines[row.line];
        let last = line.folded.unwrap_or(line.line);
        (!doc.diagnostics_in(line.line..last + 1).is_empty()).then_some(line.line)
    }

    /// Where a character sits across a given row. Only ever asked about a
    /// character that row holds, which the caller establishes from the row's
    /// own range — so it is arithmetic, not a search.
    fn x_of(&self, m: &Metrics, row: &VisualRow, abs: usize) -> f32 {
        let line = &self.lines[row.line];
        let n = line.end - line.start;
        let base = line.base(row.range.0) as f32;
        let offset = abs.saturating_sub(line.start).min(n);
        m.text_x0 + (line.col(offset) as f32 - base) * m.char_w
    }

    /// Which row the caret is on and where across it, or `None` when it is not
    /// on screen at all.
    fn caret(&self, m: &Metrics, cursor: usize) -> Option<(usize, f32)> {
        for (index, row) in self.rows.iter().enumerate() {
            let line = &self.lines[row.line];
            let (row_start, row_end) = row.range;
            let (abs_start, abs_end) = (line.start + row_start, line.start + row_end);
            if cursor < abs_start {
                continue;
            }
            // The caret at a wrap point belongs to the row that ends there
            // only when nothing follows: otherwise it sits at the start of the
            // next row, where typing would continue.
            let last = index + 1 == self.rows.len()
                || self.rows[index + 1].line != row.line;
            if cursor > abs_end || (cursor == abs_end && !last && row_end != line.end - line.start)
            {
                continue;
            }
            let n = line.end - line.start;
            let base = line.base(row_start) as f32;
            let offset = (cursor - line.start).min(n);
            return Some((index, m.text_x0 + (line.col(offset) as f32 - base) * m.char_w));
        }
        None
    }
}

/// Whether a line may be broken between these two, with no space there: on
/// either side of an ideograph or a kana, but for the marks that go with what
/// is before or after them. Korean is written with spaces, and breaks at them.
fn breaks_between(before: char, after: char) -> bool {
    const NEVER_FIRST: &str = "、。，．・：；？！）」』】〕〉》〗〙〛｝］｠ー々〻ゝゞヽヾぁぃぅぇぉっゃゅょゎゕゖァィゥェォッャュョヮヵヶ…‥’”)]},.:;!?%";
    const NEVER_LAST: &str = "（「『【〔〈《〖〘〚｛［｟‘“([{";
    let wide = |c: char| {
        matches!(c, '\u{2e80}'..='\u{312f}' | '\u{3190}'..='\u{a4cf}' | '\u{f900}'..='\u{faff}' | '\u{ff01}'..='\u{ff9f}' | '\u{20000}'..='\u{3ffff}')
    };
    (wide(before) || wide(after)) && !NEVER_LAST.contains(before) && !NEVER_FIRST.contains(after)
}

/// Break one line into rows no wider than `width` display columns, preferring
/// to break after a space so words stay whole. A word longer than the width is
/// cut, because the alternative is a row wider than the window. Rows after the
/// first are `hang` narrower. The space a row is broken after may be past its
/// end, where there is nothing of it to see.
fn wrap_rows(raw: &str, cols: &[u32], n: usize, width: usize, hang: usize) -> Vec<(usize, usize)> {
    if n == 0 || (cols[n] as usize) <= width {
        return vec![(0, n)];
    }
    let hang = hang.min(width / 2);
    // `i` only ever steps forward by one, so the chars are walked alongside it.
    let mut chars = raw.chars();
    let mut ch = chars.next();
    let mut before = None;
    let mut rows = Vec::new();
    let mut start = 0usize;
    let mut last_break: Option<usize> = None;
    let mut i = 0usize;
    while i < n {
        let room = if start == 0 { width } else { width - hang };
        if let (Some(before), Some(after)) = (before, ch)
            && breaks_between(before, after)
        {
            last_break = Some(i);
        }
        let past = (cols[i + 1] - cols[start]) as usize;
        let unseen = ch == Some(' ') && past == room + 1 && i + 1 < n;
        if past > room && !unseen && i > start {
            let cut = last_break.filter(|b| *b > start && *b <= i).unwrap_or(i);
            // Never inside a grapheme: before it, or after it when it is wider
            // than the row on its own.
            let cut = match grapheme_start(cols, cut) {
                inside if inside > start => inside,
                _ => (cut + 1..=n).find(|&b| b == n || cols[b] > cols[b - 1]).unwrap_or(n),
            };
            rows.push((start, cut));
            start = cut;
            last_break = None;
            while i < cut {
                i += 1;
                before = ch;
                ch = chars.next();
            }
            continue;
        }
        if matches!(ch, Some(' ' | '\t')) {
            last_break = Some(i + 1);
        }
        i += 1;
        before = ch;
        ch = chars.next();
    }
    rows.push((start, n));
    rows
}

/// The window a scroll bound is measured against: the whole of it, or — with
/// `scroll_past_end` — the top half.
///
/// Room after the last line is for the line you are working on to be up where
/// you can see it, and half a window is that; a whole one is a screenful of
/// nothing with the end of the file balanced on the top edge. Never less than
/// a row, so the bound stays a bound in a window one row tall.
pub fn scroll_bound_rows(rows: usize, past_end: bool) -> usize {
    let rows = rows.max(1);
    if past_end { rows - rows / 2 } else { rows }
}

/// The furthest first-line a view may scroll to with `scroll_past_end` off:
/// the line at the top when the last row of the file is on the bottom one.
///
/// Counted in the rows the text *occupies*, which is not the same as lines:
/// with wrap on one line can be many rows, so stopping `rows` lines short of
/// the end leaves the last of them below the bottom edge — the end of the file
/// that nothing could scroll to. Walks back a window's rows from the end, so
/// it costs the height of the window and never the length of the file.
fn tail_line(
    doc: &Document,
    folds: &Folds,
    tab_width: usize,
    wrap: Option<usize>,
    rows: usize,
) -> usize {
    // The end of the file is the last row of the last line: the whole of that
    // line has to fit, however many rows it wraps to. A last line hidden inside
    // a fold is not the end of anything on screen — the head that hides it is,
    // and `to_visible` says so. A line above taller than what is left of the
    // window is where the tail starts, part way in (`tail_row`).
    let last = folds.to_visible(doc.len_lines().saturating_sub(1));
    let last_row = wrap.map_or(0, |width| line_rows(doc, tab_width, width.max(1), folds.to_doc(last), None).max(1) - 1);
    step_rows(doc, folds, tab_width, wrap, (last as f64, last_row), -(rows.saturating_sub(1) as f32)).0 as usize
}

/// Move a view `dy` rows from where it is, as the line it lands on and the row
/// inside that line.
///
/// The unit a scroll counts in is the *row*: what one notch of the wheel moves
/// is one line of text as it is drawn, and a line wrapped to five rows is five
/// of them. Without wrapping the two are the same thing and this is addition;
/// with it, the rows have to be counted line by line, which is why it takes
/// the document.
///
/// `from` is `(line, row)` — the line in the numbering the folds leave, its
/// fraction being what the top row is scrolled up by, and how many rows of it
/// are above the top edge. The answer is the same pair, and the fraction rides
/// along untouched: a smooth scroll is a distance, not a place.
///
/// Costs the rows it travels and nothing else: a wheel notch is three, a page
/// is a window, and the lines those rows fall in are laid out one at a time
/// and dropped. It is the widget that steps the view and the state that
/// applies the step, so both call this and they cannot disagree about where a
/// scroll lands.
///
/// It stops at the first line and at the last: how far *down* a view may go is
/// the caller's — the widget measures it, the state clamps with it — and is
/// not a question about rows.
pub fn step_rows(
    doc: &Document,
    folds: &Folds,
    tab_width: usize,
    wrap: Option<usize>,
    from: (f64, usize),
    dy: f32,
) -> (f64, usize) {
    let (scroll_y, scroll_row) = from;
    let Some(width) = wrap.map(|w| w.max(1)) else {
        return ((scroll_y + dy as f64).max(0.0), 0);
    };
    let visible_last = folds
        .visible_lines(doc.len_lines())
        .saturating_sub(1);
    let mut line = (scroll_y.max(0.0).floor() as usize).min(visible_last);
    let frac = scroll_y.max(0.0).fract() as f32;
    let rows_of = |visible: usize| {
        line_rows(doc, tab_width, width, folds.to_doc(visible), None).max(1)
    };
    // Where the top of the view is, in rows below the top of the line it is
    // in, plus where it is going. Walked a line at a time from there, because
    // how many rows a line is worth is a question about that line.
    let mut at = scroll_row as f32 + frac + dy;
    loop {
        let rows = rows_of(line) as f32;
        if at >= rows {
            if line >= visible_last {
                // The last line of the file, and nothing below it: the view
                // stops with its last row at the top. Whether it may go even
                // that far is the caller's clamp, not this walk's.
                at = at.min(rows - 1.0);
                break;
            }
            at -= rows;
            line += 1;
        } else if at < 0.0 {
            if line == 0 {
                at = 0.0;
                break;
            }
            line -= 1;
            at += rows_of(line) as f32;
        } else {
            break;
        }
    }
    (line as f64 + at.fract() as f64, at.floor().max(0.0) as usize)
}

/// A scroll no further than `max`, the last line and the row of it a view may
/// stop on. Compared as a pair, fraction included: a view part way into the
/// last line is not past it, and one past its last row is at that row.
pub fn clamp_scroll((y, row): (f64, usize), (max, max_row): (f64, usize)) -> (f64, usize) {
    if y.floor() > max || (y.floor() == max && row as f64 + y.fract() > max_row as f64) {
        return (max, max_row);
    }
    (y, row)
}

/// A scroll as a position in lines: the line at the top, plus how far through
/// its rows the view is. What the rail measures, because a wrapped line can be
/// a screenful of rows and a rail counting whole lines cannot move through it.
/// Unwrapped, a line is a row and this is `scroll_y`.
pub fn line_position(
    doc: &Document,
    folds: &Folds,
    tab_width: usize,
    wrap: Option<usize>,
    (scroll_y, scroll_row): (f64, usize),
) -> f64 {
    let Some(width) = wrap else {
        return scroll_y;
    };
    let line = scroll_y.max(0.0).floor();
    let rows = line_rows(doc, tab_width, width.max(1), folds.to_doc(line as usize), None).max(1) as f64;
    line + ((scroll_row as f64 + scroll_y.max(0.0).fract()) / rows).min(1.0)
}

/// The inverse of `line_position`: the scroll and the row inside its line that
/// a position in lines stands for.
pub fn at_line_position(
    doc: &Document,
    folds: &Folds,
    tab_width: usize,
    wrap: Option<usize>,
    position: f64,
) -> (f64, usize) {
    let Some(width) = wrap else {
        return (position, 0);
    };
    let last = folds.visible_lines(doc.len_lines()).saturating_sub(1);
    let line = (position.max(0.0).floor() as usize).min(last);
    let rows = line_rows(doc, tab_width, width.max(1), folds.to_doc(line), None).max(1) as f64;
    let at = ((position - line as f64).clamp(0.0, 1.0) * rows).min(rows - 1.0);
    // A row went through a fraction of its line, and may come back a hair short
    // of itself: taken for the row above, a view would be sent there for ever.
    let at = if (at - at.round()).abs() < 1e-4 { at.round() } else { at };
    (line as f64 + at.fract(), at as usize)
}

/// How many lines a window `rows` tall shows from this scroll, as positions:
/// the thumb's height. Past the last line each blank row counts as a line, the
/// way the minimap draws them. Walks the rows on screen and no further.
pub fn lines_shown(
    doc: &Document,
    folds: &Folds,
    tab_width: usize,
    wrap: Option<usize>,
    (scroll_y, scroll_row): (f64, usize),
    rows: f32,
) -> f32 {
    let Some(width) = wrap else {
        return rows;
    };
    let lines = folds.visible_lines(doc.len_lines());
    let mut line = scroll_y.max(0.0).floor() as usize;
    let mut into = scroll_row as f32 + scroll_y.max(0.0).fract() as f32;
    let (mut left, mut shown) = (rows, 0.0);
    while left > 0.0 && line < lines {
        let total = line_rows(doc, tab_width, width.max(1), folds.to_doc(line), None).max(1) as f32;
        let take = (total - into).min(left);
        shown += take / total;
        left -= take;
        into = 0.0;
        line += 1;
    }
    shown + left
}

/// How far into the line `max_line` the scroll may go, in rows: a line worth a
/// screenful is scrolled through rather than jumped over, until the end of the
/// file is on the bottom of a window `fits` rows tall. Walks that window's rows
/// and the line at its top, never the file.
pub fn tail_row(
    doc: &Document,
    folds: &Folds,
    tab_width: usize,
    width: usize,
    fits: usize,
    max_line: f64,
) -> usize {
    let rows_of = |visible: usize| wrap_ranges(doc, tab_width, width, folds.to_doc(visible)).len().max(1);
    let last = folds.visible_lines(doc.len_lines()).saturating_sub(1);
    let here = (max_line.max(0.0) as usize).min(last);
    let ceiling = rows_of(here).saturating_sub(1);
    let mut rows = 0usize;
    let mut line = here;
    loop {
        rows += rows_of(line);
        // Everything past this point is rows the clamp below throws away
        // anyway, so the walk stops rather than counting the rest of a very
        // long line it already knows the answer for.
        if line >= last || rows >= fits + ceiling {
            break;
        }
        line += 1;
    }
    rows.saturating_sub(fits).min(ceiling)
}

/// Where a view `rows` tall stops scrolling: its first line, and that as the
/// rails measure it, in positions, since the bound of a wrapped view goes on
/// into the rows of its line (`tail_row`).
///
/// Two windows of rows to walk when lines wrap, and the same answer until the
/// text, the folds or the width move, so a scroll finds it where the last frame
/// left it.
fn tail(doc: &Document, folds: &Folds, tab_width: usize, wrap: Option<usize>, rows: usize) -> (f64, f64) {
    let line = || tail_line(doc, folds, tab_width, wrap, rows) as f64;
    let Some(width) = wrap else {
        let line = line();
        return (line, line);
    };
    doc.wraps.tail(doc.version, (rows, width, tab_width), folds, || {
        let line = line();
        let row = tail_row(doc, folds, tab_width, width.max(1), rows, line);
        (line, line_position(doc, folds, tab_width, wrap, (line, row)))
    })
}

/// Past this many characters of a line each is taken for one column, so that
/// moving in a file of one enormous line does not lay all of it out.
const LAID: usize = 10_000;

/// The columns of the first characters of a line, `most` of them at the most.
fn first_columns(doc: &Document, tab_width: usize, line: usize, most: usize) -> Vec<u32> {
    let (start, end) = doc.line_range(line);
    expand(&doc.text.slice(start..end.min(start + most.min(LAID))).to_string(), tab_width.max(1), false).cols
}

/// The column of the screen the character `at` places into a line starts at,
/// were the line one row.
pub fn column_at(doc: &Document, tab_width: usize, line: usize, at: usize) -> usize {
    let cols = first_columns(doc, tab_width, line, at);
    let laid = cols.len() - 1;
    cols[laid] as usize + at.saturating_sub(laid)
}

/// The same, going on from a place of the line that is at a tab stop: how many
/// columns `at` is past it.
pub fn columns_from(doc: &Document, tab_width: usize, line: usize, stop: usize, at: usize) -> usize {
    let start = doc.text.line_to_char(line);
    let laid = at.min(LAID).max(stop);
    expand(&doc.text.slice(start + stop..start + laid).to_string(), tab_width.max(1), false).cols.last().map_or(0, |col| *col as usize) + at - laid
}

/// And back: how far into a line the place nearest to a column is.
pub fn place_at(doc: &Document, tab_width: usize, line: usize, column: usize) -> usize {
    let (start, end) = doc.line_range(line);
    let mut most = column + 1;
    let cols = loop {
        let cols = first_columns(doc, tab_width, line, most);
        // Several characters may be in one column, so more may be needed.
        if cols.len() <= most || cols[cols.len() - 1] as usize > column {
            break cols;
        }
        most *= 2;
    };
    let laid = cols.len() - 1;
    let after = cols.partition_point(|&col| col as usize <= column);
    if after > laid {
        return (laid + column - cols[laid] as usize).min(end - start);
    }
    let before = grapheme_start(&cols, after.saturating_sub(1));
    match column - cols[before] as usize > cols[after] as usize - column {
        true => after,
        false => before,
    }
}

/// The character ranges of the visual rows one line wraps to at `width`,
/// relative to the start of the line — what `Layout::visible` computes for the
/// lines on screen, for one line that may not be.
///
/// One line's worth of work. It is what moving a caret by a *row* is measured
/// in (`resolve_motion`), so the wrapping the keyboard steps through and the
/// wrapping on the screen are the same function and cannot disagree.
pub fn wrap_ranges(
    doc: &Document,
    tab_width: usize,
    width: usize,
    line: usize,
) -> std::sync::Arc<[(usize, usize)]> {
    // One descent of the rope for the line, where `line_range` is two more.
    let Some(whole) = doc.text.get_line(line) else {
        return std::sync::Arc::from([(0, 0)]);
    };
    let n = crate::state::document::content_len(whole);
    let slice = whole.slice(..n);
    if fits_plainly(slice, tab_width, width.max(1)) {
        return std::sync::Arc::from([(0, n)]);
    }
    let wrap = || {
        let raw: String = slice.to_string();
        let cols = expand(&raw, tab_width, false).cols;
        std::sync::Arc::from(wrap_rows(&raw, &cols, n, width.max(1), doc.hang(line)))
    };
    match n < WrapCache::LONG {
        true => wrap(),
        false => doc.wraps.get(doc.version, (line, width, tab_width), wrap),
    }
}

/// The wrapped rows of a document's long lines, for the version of the text
/// they were worked out from. Scrolling, the minimap and the frame each ask
/// for a line's rows, and a minified line is megabytes to wrap every time.
#[derive(Default)]
pub struct WrapCache {
    rows: std::cell::RefCell<WrapRows>,
    tails: std::cell::RefCell<(u64, Vec<Tail>)>,
}

/// What [`tail`] answered, and what it was asked.
struct Tail {
    rows_width_tab: (usize, usize, usize),
    folds: Folds,
    at: (f64, f64),
}

/// The version, and the rows by line, width and tab width.
type WrapRows = (u64, std::collections::HashMap<(usize, usize, usize), std::sync::Arc<[(usize, usize)]>>);

impl WrapCache {
    /// Characters a line holds before its rows are worth keeping.
    const LONG: usize = 1024;
    /// Lines kept before they are all let go, so scrolling through a file of
    /// long lines cannot grow it.
    const KEPT: usize = 256;
    /// Ends kept: a couple a view, and a resize asks about a new one a frame.
    const TAILS: usize = 8;

    fn tail(
        &self,
        version: u64,
        rows_width_tab: (usize, usize, usize),
        folds: &Folds,
        measure: impl FnOnce() -> (f64, f64),
    ) -> (f64, f64) {
        let mut cache = self.tails.borrow_mut();
        let (at, tails) = &mut *cache;
        if *at != version {
            *at = version;
            tails.clear();
        }
        if let Some(known) = tails.iter().find(|t| t.rows_width_tab == rows_width_tab && t.folds == *folds) {
            return known.at;
        }
        let at = measure();
        if tails.len() >= Self::TAILS {
            tails.remove(0);
        }
        tails.push(Tail { rows_width_tab, folds: folds.clone(), at });
        at
    }

    fn get(
        &self,
        version: u64,
        key: (usize, usize, usize),
        wrap: impl FnOnce() -> std::sync::Arc<[(usize, usize)]>,
    ) -> std::sync::Arc<[(usize, usize)]> {
        let mut cache = self.rows.borrow_mut();
        let (at, rows) = &mut *cache;
        if *at != version || rows.len() >= Self::KEPT {
            *at = version;
            rows.clear();
        }
        rows.entry(key).or_insert_with(wrap).clone()
    }
}

/// How many columns the widest row of a line comes to, wrapped at `width`:
/// wrapped at that instead, it breaks in the same places.
pub fn widest_row(doc: &Document, tab_width: usize, width: usize, line: usize) -> usize {
    let Some(whole) = doc.text.get_line(line) else { return 0 };
    let raw = whole.slice(..crate::state::document::content_len(whole)).to_string();
    let cols = expand(&raw, tab_width, false).cols;
    let hang = doc.hang(line).min(width / 2);
    let across = |&(start, end): &(usize, usize)| (cols[end] - cols[start]) as usize + if start > 0 { hang } else { 0 };
    wrap_ranges(doc, tab_width, width, line).iter().map(across).max().unwrap_or(0)
}

/// Whether a line is one row without laying it out: printable ASCII is a column
/// a character and a tab at most `tab_width`, so when that bound fits the row
/// so does the line. Most lines of code are this, and `expand` is not cheap.
fn fits_plainly(line: ropey::RopeSlice, tab_width: usize, width: usize) -> bool {
    let mut cols = 0;
    for chunk in line.chunks() {
        for byte in chunk.bytes() {
            cols += match byte {
                b'\t' => tab_width,
                0x20..=0x7e => 1,
                _ => return false,
            };
            if cols > width {
                return false;
            }
        }
    }
    true
}

/// Which of those rows a character offset is on. The same tie as
/// `Layout::caret`: an offset at a wrap point belongs to the row that *starts*
/// there, which is where it is drawn and where typing would continue.
pub fn row_of(rows: &[(usize, usize)], offset: usize) -> usize {
    rows.iter()
        .position(|(start, end)| offset >= *start && offset < *end)
        .unwrap_or(rows.len().saturating_sub(1))
}

/// How many rows a line takes when wrapped at `width`, or — given a character
/// offset into it — how many of them reach that character. One line's worth of
/// work, asked only about the lines a scroll is being measured against.
fn line_rows(
    doc: &Document,
    tab_width: usize,
    width: usize,
    line: usize,
    upto: Option<usize>,
) -> usize {
    let rows = wrap_ranges(doc, tab_width, width, line);
    match upto {
        None => rows.len(),
        Some(offset) => row_of(&rows, offset) + 1,
    }
}

/// What a rail is laid out against, all in one unit: a line for the bar and
/// for a map whose rows cannot be counted, a row of the map otherwise.
#[derive(Clone)]
struct Scale {
    /// Where the view is.
    at: f32,
    /// What the viewport shows.
    shown: f32,
    max: f32,
    /// Where the text ends: the scroll that puts the last line on the bottom
    /// row. Equal to `max` with `scroll_past_end` off, and short of it by a
    /// screenful when it is on.
    content: f32,
    unit: Unit,
}

impl Scale {
    /// Measured in lines, which are rows when nothing wraps.
    fn lines(at: f64, shown: f32, max: f64, content: f64) -> Scale {
        Scale { at: at as f32, shown, max: max as f32, content: content as f32, unit: Unit::Lines }
    }

    /// The map's scale for a wrapped view whose `shown` is screen rows: rows
    /// counted from the top when the file has no more than `cap` of them, and
    /// estimated (`Estimate`) when it has.
    fn wrapped(self, doc: &Document, folds: &Folds, tab_width: usize, width: usize, cap: usize) -> Scale {
        let unit = match row_starts(doc, folds, tab_width, width, cap) {
            Some(starts) => Unit::Rows(starts),
            None => Unit::Estimated(Estimate { text: doc.text.clone(), folds: folds.clone(), width: width as f32 }),
        };
        Scale {
            at: unit.of_position(self.at),
            max: unit.of_position(self.max),
            content: unit.of_position(self.content),
            unit,
            ..self
        }
    }
}

/// What one step of a rail is: whatever it is, a position in lines
/// (`line_position`) converts to it and back.
#[derive(Clone)]
enum Unit {
    /// A line, which is a row of the map when nothing wraps.
    Lines,
    /// A row of the map, counted from the top (`row_starts`).
    Rows(Vec<f32>),
    /// Roughly a row of the map, for a file with too many to count.
    Estimated(Estimate),
}

impl Unit {
    /// Whether one step is exactly one row of the map.
    fn counted(&self) -> bool {
        !matches!(self, Unit::Estimated(_))
    }

    fn of_position(&self, position: f32) -> f32 {
        match self {
            Unit::Lines => position,
            Unit::Rows(starts) => to_rows(starts, position),
            Unit::Estimated(estimate) => estimate.of_position(position),
        }
    }

    fn to_position(&self, unit: f32) -> f32 {
        match self {
            Unit::Lines => unit,
            Unit::Rows(starts) => from_rows(starts, unit),
            Unit::Estimated(estimate) => estimate.to_position(unit),
        }
    }
}

/// Rows estimated without wrapping anything: each line one, plus every
/// `width` characters before it one more. O(log n) a question, and within a
/// line a position is spread over its characters, which is how its rows are
/// filled — so a minified line is as long on the rail as on the screen, where
/// counting it as one line made the thumb race through the short lines around
/// it. Text inside a fold still counts.
#[derive(Clone)]
struct Estimate {
    text: ropey::Rope,
    folds: Folds,
    width: f32,
}

impl Estimate {
    fn lines(&self) -> usize {
        self.folds.visible_lines(self.text.len_lines()).max(1)
    }

    /// Where visible line `visible` starts; the end of the text past the last.
    fn at_line(&self, visible: usize) -> f32 {
        let chars = match visible < self.lines() {
            true => self.text.line_to_char(self.folds.to_doc(visible)),
            false => self.text.len_chars(),
        };
        visible as f32 + chars as f32 / self.width
    }

    fn of_position(&self, position: f32) -> f32 {
        let line = (position.max(0.0).floor() as usize).min(self.lines() - 1);
        let (from, to) = (self.at_line(line), self.at_line(line + 1));
        from + (position - line as f32).clamp(0.0, 1.0) * (to - from)
    }

    fn to_position(&self, unit: f32) -> f32 {
        // The last line starting at or before `unit`, by bisection.
        let (mut low, mut high) = (0usize, self.lines() - 1);
        while low < high {
            let mid = (low + high).div_ceil(2);
            match self.at_line(mid) <= unit {
                true => low = mid,
                false => high = mid - 1,
            }
        }
        let (from, to) = (self.at_line(low), self.at_line(low + 1));
        low as f32 + ((unit - from) / (to - from).max(f32::EPSILON)).clamp(0.0, 1.0)
    }
}

/// Where each line starts, in wrapped rows from the top of the file, with the
/// total last — or `None` once the file has more rows than `cap`. Only a file
/// that fits in the strip is counted, so this costs the strip and not the file.
fn row_starts(
    doc: &Document,
    folds: &Folds,
    tab_width: usize,
    width: usize,
    cap: usize,
) -> Option<Vec<f32>> {
    let lines = folds.visible_lines(doc.len_lines());
    // A row holds at most `width` characters, so more than this many cannot
    // fit in `cap` rows and nothing has to be wrapped to say so.
    if lines > cap || doc.len_chars() > cap.saturating_mul(width + 1) {
        return None;
    }
    let mut starts = Vec::with_capacity(lines + 1);
    let mut total = 0.0;
    starts.push(total);
    for visible in 0..lines {
        total += line_rows(doc, tab_width, width, folds.to_doc(visible), None).max(1) as f32;
        if total > cap as f32 {
            return None;
        }
        starts.push(total);
    }
    Some(starts)
}

/// A position in lines as rows of `starts`; unchanged when there is no table.
fn to_rows(starts: &[f32], position: f32) -> f32 {
    let Some(last) = starts.len().checked_sub(2) else {
        return position;
    };
    let line = (position.max(0.0).floor() as usize).min(last);
    starts[line] + (position - line as f32) * (starts[line + 1] - starts[line])
}

/// The inverse of `to_rows`.
fn from_rows(starts: &[f32], rows: f32) -> f32 {
    let Some(last) = starts.len().checked_sub(2) else {
        return rows;
    };
    let line = starts.partition_point(|s| *s <= rows).saturating_sub(1).min(last);
    line as f32 + (rows - starts[line]) / (starts[line + 1] - starts[line]).max(1.0)
}

/// One row of the minimap: a visible line, which of its wrapped rows, how many
/// it has, and the characters of the line that row holds.
#[derive(Clone)]
struct MapRow {
    line: usize,
    row: usize,
    of: usize,
    range: (usize, usize),
    /// Where the row's line starts in the document, found once when the
    /// window is walked rather than looked up again by everything that draws.
    start: usize,
    /// A hash of the line's text, taken on the same walk: what the row draws
    /// is a function of it, so an edit elsewhere leaves the row's key alone.
    text: u64,
}

impl MapRow {
    /// The characters this row holds, as document offsets.
    fn span(&self) -> (usize, usize) {
        (self.start + self.range.0, self.start + self.range.1)
    }
}

/// The lines of a document one after another in one direction, each with
/// where it starts and how long it is before its terminator. A step is O(1)
/// where `line_range` is a descent of the rope, and the minimap asks about
/// every line it shows on every frame.
struct LineWalk<'a> {
    text: &'a ropey::Rope,
    lines: ropey::iter::Lines<'a>,
    /// The line the next step yields.
    line: usize,
    /// Walking down, where that line starts; walking up, where the line
    /// after it starts.
    at: usize,
    down: bool,
}

impl<'a> LineWalk<'a> {
    fn new(text: &'a ropey::Rope, down: bool) -> LineWalk<'a> {
        // Pointed nowhere: the first question seeks.
        LineWalk { text, lines: text.lines_at(0), line: usize::MAX, at: 0, down }
    }

    /// Where `line` starts, how many characters it holds before its
    /// terminator, and the line whole. Cheap when it is the next line in this
    /// walk's direction; anything else seeks.
    fn at(&mut self, line: usize) -> (usize, usize, ropey::RopeSlice<'a>) {
        if line != self.line {
            let from = if self.down { line } else { line + 1 };
            self.lines = self.text.lines_at(from);
            self.at = self.text.line_to_char(from);
            self.line = line;
        }
        let slice = match self.down {
            true => self.lines.next(),
            false => self.lines.prev(),
        };
        let Some(slice) = slice else {
            return (self.text.len_chars(), 0, self.text.slice(0..0));
        };
        let len = slice.len_chars();
        let start = match self.down {
            true => {
                let start = self.at;
                self.at += len;
                self.line = line + 1;
                start
            }
            false => {
                self.at -= len;
                self.line = line.wrapping_sub(1);
                self.at
            }
        };
        (start, crate::state::document::content_len(slice), slice)
    }
}

/// A hash of a stretch of text. Chunked as the rope happens to hold it, so the
/// same text can hash two ways — which costs a cache a miss, never a wrong hit.
fn text_hash(text: ropey::RopeSlice) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = rustc_hash::FxHasher::default();
    for chunk in text.chunks() {
        chunk.hash(&mut hasher);
    }
    hasher.finish()
}

/// The rows the minimap draws, top to bottom, and the y of the first.
#[derive(Clone, Default)]
struct MapWindow {
    top: f32,
    rows: Vec<MapRow>,
}

/// The rows of one visible line into `ranges` — its wrapped rows, or the
/// whole line — and where the line starts and the hash of its text.
#[expect(clippy::too_many_arguments, reason = "each is a thing of its own that the caller has in hand")]
fn rows_of_line(
    doc: &Document,
    folds: &Folds,
    tab_width: usize,
    wrap: Option<usize>,
    visible: usize,
    walk: &mut LineWalk,
    wraps: &mut MapMemory,
    ranges: &mut Vec<(usize, usize)>,
) -> (usize, u64) {
    let line = folds.to_doc(visible);
    let (start, len, whole) = walk.at(line);
    // Sliced only to be hashed: cutting a slice is a descent of its own.
    let text = wraps.hash(visible, || text_hash(whole.slice(..len)));
    // Into the caller's buffer: unwrapped, a line is one range, and a list
    // allocated for it on every line of every frame was the walk's own cost.
    ranges.clear();
    if let Some(width) = wrap {
        ranges.extend(wraps.rows(text, || wrap_ranges(doc, tab_width, width.max(1), line)).iter());
    }
    if ranges.is_empty() {
        ranges.push((0, len));
    }
    (start, text)
}

/// What the minimap worked out last frame, kept for the next.
///
/// The window of rows whole, while everything it was made from holds — the
/// text's version, the scroll, the strip, the folds, the wrap and tab widths
/// (`Walked`) — so a still frame walks nothing. And the wrapped rows of each
/// line by the hash of its text, so a frame that walks again — a scroll, a
/// keystroke — lays out only the lines it has not seen; those are tied to the
/// rest of what a wrap is made of, the width and the tab width.
#[derive(Clone, Default)]
struct MapMemory {
    walked: Option<(Walked, Folds)>,
    window: MapWindow,
    widths: (usize, usize),
    last: rustc_hash::FxHashMap<u64, std::sync::Arc<[(usize, usize)]>>,
    now: rustc_hash::FxHashMap<u64, std::sync::Arc<[(usize, usize)]>>,
    /// Last walk's rows while a new one runs, when the text and the folds are
    /// the ones they were walked over: their hashes still hold, so a scroll
    /// hashes only the lines it brings in.
    prior: Vec<MapRow>,
}

/// The inputs of a walk that are plain numbers; the folds are compared beside.
/// The document is named as well as versioned: two documents merged into one
/// leave a view looking at another document, whose version may be the same.
type Walked = (crate::state::document::DocId, u64, (u64, usize), [u32; 6], Option<usize>, usize);

/// Every view's, in egui's memory, with when each was last drawn: one let go
/// once its view has been off screen for `MAP_TEXTURE_KEPT`, like its texture.
#[derive(Clone, Default)]
struct MapMemories(std::collections::HashMap<TabId, (f64, MapMemory)>);

impl MapMemory {

    /// The rows for this rail, from last frame when nothing they were made of
    /// has moved, walked again otherwise.
    #[expect(clippy::too_many_arguments, reason = "each is a thing of its own that the caller has in hand")]
    fn window(
        ctx: &egui::Context,
        tab: TabId,
        rail: &Rail,
        (doc_id, doc): (crate::state::document::DocId, &Document),
        folds: &Folds,
        tab_width: usize,
        wrap: Option<usize>,
        here: (f64, usize),
    ) -> MapWindow {
        let walked: Walked = (
            doc_id,
            doc.version,
            (here.0.to_bits(), here.1),
            [
                rail.rect.min.x.to_bits(),
                rail.rect.min.y.to_bits(),
                rail.rect.max.x.to_bits(),
                rail.rect.max.y.to_bits(),
                rail.thumb.top().to_bits(),
                rail.row.to_bits(),
            ],
            wrap,
            tab_width,
        );
        let id = egui::Id::unique("minimap-memories");
        let now = ctx.input(|i| i.time);
        let mut memories: MapMemories = ctx.data_mut(|d| d.remove_temp(id)).unwrap_or_default();
        memories.0.retain(|_, (used, _)| now - *used < MAP_TEXTURE_KEPT);
        let (used, memory) = memories.0.entry(tab).or_default();
        *used = now;
        if !memory.walked.as_ref().is_some_and(|(was, at)| *was == walked && at == folds) {
            let widths = (wrap.unwrap_or(0), tab_width);
            memory.last = match memory.widths == widths {
                true => std::mem::take(&mut memory.now),
                false => Default::default(),
            };
            memory.now.clear();
            memory.widths = widths;
            // What of the last walk still holds: all of it over the same text,
            // and after an edit the rows above it — when no fold is in the way,
            // since a fold moves under an edit and its version with it.
            let still = match &memory.walked {
                Some((was, at)) if was.0 == doc_id && was.1 == doc.version && at == folds => Some(usize::MAX),
                Some((was, at)) if was.0 == doc_id && at.is_empty() && folds.is_empty() => {
                    doc.changed_since(was.1)
                }
                _ => None,
            };
            memory.prior = match still {
                Some(above) => {
                    let mut rows = std::mem::take(&mut memory.window.rows);
                    rows.retain(|row| row.line < above);
                    rows
                }
                None => Vec::new(),
            };
            memory.window = map_window(rail, doc, folds, tab_width, wrap, here, memory);
            memory.walked = Some((walked, folds.clone()));
            memory.prior = Vec::new();
        }
        let window = memory.window.clone();
        ctx.data_mut(|d| d.insert_temp(id, memories));
        window
    }

    /// The hash of a visible line's text, from the last walk when it had the
    /// line, otherwise worked out by `text`. The rows are in line order, so a
    /// lookup is a binary search.
    fn hash(&self, visible: usize, text: impl FnOnce() -> u64) -> u64 {
        match self.prior.binary_search_by_key(&visible, |row| row.line) {
            Ok(at) => self.prior[at].text,
            Err(_) => text(),
        }
    }

    /// A line's wrapped rows, laid out only when last frame did not have them.
    /// Bounded by the lines the strip shows: what this walk did not ask for
    /// is gone by the next.
    fn rows(
        &mut self,
        text: u64,
        wrap: impl FnOnce() -> std::sync::Arc<[(usize, usize)]>,
    ) -> std::sync::Arc<[(usize, usize)]> {
        let rows = match self.last.remove(&text).or_else(|| self.now.get(&text).cloned()) {
            Some(rows) => rows,
            None => wrap(),
        };
        self.now.insert(text, rows.clone());
        rows
    }
}

/// The rows under the strip, hung off the thumb: the row at the top of the
/// screen is drawn at the top of the thumb, and the rest are walked up and
/// down from it until the strip is full. Costs the rows the strip shows.
fn map_window(
    rail: &Rail,
    doc: &Document,
    folds: &Folds,
    tab_width: usize,
    wrap: Option<usize>,
    (scroll_y, scroll_row): (f64, usize),
    wraps: &mut MapMemory,
) -> MapWindow {
    let lines = folds.visible_lines(doc.len_lines());
    if lines == 0 {
        return MapWindow::default();
    }
    let mut rows_of = |visible: usize, walk: &mut LineWalk, ranges: &mut Vec<(usize, usize)>| {
        rows_of_line(doc, folds, tab_width, wrap, visible, walk, wraps, ranges)
    };
    let (mut up, mut down) = (LineWalk::new(&doc.text, false), LineWalk::new(&doc.text, true));
    let anchor = (scroll_y.max(0.0).floor() as usize).min(lines - 1);
    let mut anchor_rows = Vec::new();
    let (anchor_start, anchor_text) = rows_of(anchor, &mut down, &mut anchor_rows);
    let anchor_row = scroll_row.min(anchor_rows.len() - 1);
    let anchor_y = rail.thumb.top() - scroll_y.max(0.0).fract() as f32 * rail.row;
    let above = ((anchor_y - rail.rect.top()) / rail.row).ceil().max(0.0) as usize;
    let below = ((rail.rect.bottom() - anchor_y) / rail.row).ceil().max(0.0) as usize;

    let mut rows = Vec::with_capacity(above + below);
    let (mut line, mut row, mut start, mut text, mut ranges) =
        (anchor, anchor_row, anchor_start, anchor_text, anchor_rows.clone());
    while rows.len() < above {
        if row == 0 {
            if line == 0 {
                break;
            }
            line -= 1;
            (start, text) = rows_of(line, &mut up, &mut ranges);
            row = ranges.len();
        }
        row -= 1;
        rows.push(MapRow { line, row, of: ranges.len(), range: ranges[row], start, text });
    }
    rows.reverse();
    let top = anchor_y - rows.len() as f32 * rail.row;

    let (mut line, mut row, mut start, mut text, mut ranges) =
        (anchor, anchor_row, anchor_start, anchor_text, anchor_rows);
    for _ in 0..below {
        rows.push(MapRow { line, row, of: ranges.len(), range: ranges[row], start, text });
        row += 1;
        if row == ranges.len() {
            line += 1;
            if line == lines {
                break;
            }
            row = 0;
            (start, text) = rows_of(line, &mut down, &mut ranges);
        }
    }
    MapWindow { top, rows }
}

/// The strip on the right that shows where the viewport is and can be dragged
/// to move it: a plain scrollbar, or the minimap when it is on.
///
/// Both are the same control, so both share one bit of geometry: a thumb whose
/// top is `t * span` from the top of the strip, where `t` is the scroll
/// position as a fraction. Dragging is the inverse of that, which is what makes
/// the thumb sit exactly under the pointer instead of drifting away from it.
struct Rail {
    rect: Rect,
    thumb: Rect,
    /// Travel available to the thumb's top edge.
    span: f32,
    /// The scroll that travel is worth: `max_scroll` for the bar, and for the
    /// map the scroll the *text* ends at. Every scroll here is a position in
    /// lines (`line_position`), so a wrapped line is travelled through.
    travel: f32,
    /// Strip left below the thumb once the text has run out — how much further
    /// it may go, at one map row per line, over the blank space past the last
    /// line. Zero for the plain bar.
    overrun: f32,
    max_scroll: f32,
    /// The scroll this rail was laid out at — what a drag holds when the thumb
    /// is against the bottom of the strip and can say nothing more.
    scroll: f32,
    /// The rows the minimap draws, hung off the thumb: the row at its top is
    /// the row at the top of the screen. Empty for the plain scrollbar.
    window: MapWindow,
    /// What a scroll is measured in on this rail.
    unit: Unit,
    /// One row of the minimap, in points — `minimap_row`, carried rather than
    /// read again because every one of the sums below is in map rows and the
    /// rail is passed around without the metrics beside it.
    row: f32,
    /// What the viewport shows, in this rail's unit — what the thumb is
    /// worth. Kept apart from `thumb.height()`, which is clipped to the strip.
    shown: f32,
    minimap: bool,
    /// Whether this strip runs to the right edge of the view. A press to the
    /// right of a strip belongs to it only when there is nothing beyond it: with
    /// the bar drawn beside the minimap, the two are side by side and each
    /// answers for its own column.
    edge: bool,
}

impl Rail {
    /// `None` when there is nothing to scroll and no minimap to show.
    fn layout(
        m: &Metrics,
        scale: Scale,
        line_count: usize,
        // `Some(width)` is the minimap, at the width it was last dragged to;
        // `None` is the plain scrollbar. One argument, because the strip is
        // one control and its width is the only thing that differs.
        minimap: Option<f32>,
        // How much of the right edge is already taken by another strip — the
        // bar, when it is drawn beside the minimap. Zero for the strip that
        // owns the edge.
        right_inset: f32,
    ) -> Option<Rail> {
        let Scale { at: position, shown, max: max_scroll, content: content_max, unit } = scale;
        // Whether the text fits, never how much of it shows from here: a bar that
        // came with a scroll would wrap the text again under it.
        if minimap.is_none() && content_max <= 0.0 {
            return None;
        }
        let width = minimap.unwrap_or(m.scrollbar);
        let rect = Rect::from_min_size(
            Pos2::new(m.rect.right() - right_inset - width, m.rect.top()),
            Vec2::new(width, m.rect.height()),
        );
        let thumb_h = if minimap.is_some() {
            // The thumb covers the lines the viewport shows, drawn at the map's
            // own scale — so it sits over exactly the code it is showing.
            shown * m.map_row
        } else {
            (rect.height() * (shown / line_count as f32).clamp(0.02, 1.0)).max(24.0)
        };
        // Both thumbs travel the strip and stop with their bottom edge at the
        // bottom of it — a thumb whose bottom leaves the strip is a thumb the
        // strip has swallowed, and then there is nothing left to say where the
        // view is.
        //
        // What that travel is *worth* is where they differ. The bar stands for
        // the whole scroll, blank space past the last line included, the way
        // every other scrollbar on the desktop does. The map stands for the
        // text: its bottom is the end of the file, so it is at the bottom of
        // the strip once the end of the file is on screen, and it stays there
        // while the view scrolls on into the nothing after it — which is
        // exactly what the screen is doing.
        let (span, travel) = if minimap.is_some() {
            let content_max = content_max.clamp(0.0, max_scroll);
            // A file shorter than the strip is drawn at the top of it and never
            // slides, so the thumb travels the rows the map actually has and
            // stops at the last of them — the bottom of the strip is not the
            // end of a file that ends halfway up it.
            // Counted in lines, a wrapped file has more rows than the strip
            // does, so the thumb has the whole strip to travel.
            let rows = if unit.counted() { content_max * m.map_row } else { f32::INFINITY };
            (rows.min(rect.height() - thumb_h), content_max)
        } else {
            (rect.height() - thumb_h, max_scroll)
        };
        let span = span.max(0.0);
        // What is left of the strip once the text has run out: the room the
        // thumb has to go on down over the blank rows past the last line, one
        // map row per line, before its bottom edge reaches the bottom of the
        // strip and it can go no further. Zero for the bar, and zero for a map
        // whose file already fills the strip — there the thumb is at the bottom
        // the moment the end of the file is on screen.
        let overrun = if minimap.is_some() {
            (rect.height() - thumb_h - span).max(0.0)
        } else {
            0.0
        };

        let mut rail = Rail {
            rect,
            row: m.map_row,
            thumb: Rect::NOTHING,
            span: span.max(1.0),
            travel,
            overrun,
            max_scroll,
            scroll: position,
            window: MapWindow::default(),
            unit,
            shown,
            minimap: minimap.is_some(),
            edge: right_inset <= 0.0,
        };
        // The map is hung off the thumb (`map_window`): the row at the top of
        // the screen is the row at the top of the thumb, whatever the thumb's
        // own travel says. So the code under the thumb is the code on screen
        // at every scroll position — and past the end of the text, where the
        // thumb has stopped, the map keeps sliding under it.
        let top = rail.thumb_top(position);
        rail.thumb = Rect::from_min_size(Pos2::new(rect.left(), top), Vec2::new(rect.width(), thumb_h));
        Some(rail)
    }

    /// Where the thumb's top edge sits for `scroll`: the fraction of the span
    /// the text is worth, and past the text one map row per line of the blank
    /// space after it, for as long as `overrun` lasts.
    fn thumb_top(&self, scroll: f32) -> f32 {
        let t = if self.travel > 0.0 {
            (scroll / self.travel).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let past = ((scroll - self.travel).max(0.0) * self.row).min(self.overrun);
        self.rect.top() + t * self.span + past
    }

    /// Scroll position that puts the thumb's top edge at `y`: the inverse of
    /// `thumb_top`, in the same three pieces.
    fn scroll_at(&self, y: f32) -> f32 {
        let dy = y - self.rect.top();
        if dy >= self.span + self.overrun {
            // Against the bottom of the strip the thumb has nowhere further to
            // go, so a drag there says nothing about how far past the end of
            // the text the view is. Hold what it has rather than yanking it
            // back the moment the thumb is touched.
            let least = self.travel + self.overrun / self.row;
            return self.scroll.max(least).min(self.max_scroll);
        }
        if dy > self.span {
            return self.travel + (dy - self.span) / self.row;
        }
        (dy / self.span).clamp(0.0, 1.0) * self.travel
    }

    /// Where a press off the thumb jumps to. On the minimap that is the line
    /// actually drawn under the pointer, brought to the middle of the screen —
    /// the map shows real code, so clicking a piece of it has to land on *that*
    /// code, not merely somewhere proportional. A plain scrollbar has no lines
    /// to point at, so it centres the thumb on the pointer instead.
    fn jump_to(&self, y: f32) -> f32 {
        if !self.minimap {
            return self.scroll_at(y - self.thumb.height() * 0.5);
        }
        if self.unit.counted() {
            let row = self.map_top() + (y - self.rect.top()) / self.row;
            return (row - self.shown * 0.5).clamp(0.0, self.max_scroll);
        }
        // Rows that cannot be counted from the top of the file are counted
        // from the ones drawn: half a screen above the pressed one.
        let rows = &self.window.rows;
        let Some(last) = rows.len().checked_sub(1) else {
            return self.scroll;
        };
        let pressed = (((y - self.window.top) / self.row).max(0.0) as usize).min(last);
        let row = &rows[pressed.saturating_sub((self.shown * 0.5) as usize)];
        self.unit.of_position(row.line as f32 + row.row as f32 / row.of as f32).clamp(0.0, self.max_scroll)
    }

    /// The row of the map at the top of the strip, in this rail's unit. Only
    /// a unit that is a row has one.
    fn map_top(&self) -> f32 {
        (self.scroll - (self.thumb.top() - self.rect.top()) / self.row).max(0.0)
    }

    /// And back: what a scroll in this rail's unit is as a position in lines.
    fn to_position(&self, unit: f32) -> f32 {
        self.unit.to_position(unit)
    }
}

/// Mark every line holding a match, down whichever strip is on the right.
///
/// The one thing drawn from the whole document rather than from the rows on
/// screen — which is what "mark every match" asks for — and it still costs the
/// strip rather than the file: a mark is at most a pixel row, so the loop is
/// over the *pixels* of the strip and each one asks the sorted list whether
/// anything falls in the lines it stands for. Two binary searches a pixel, a
/// few hundred pixels, whether the file has four matches in it or forty
/// thousand.
///
/// The minimap and the bar stand for different things and are marked
/// accordingly: the map is a sliding window over the lines it is showing, and
/// the bar is the whole file at once. With both on screen the map says where
/// the matches are in what you are reading and the bar says where they are in
/// the file.
#[expect(clippy::too_many_arguments, reason = "each is a thing of its own that the caller has in hand")]
fn draw_match_marks(
    painter: &egui::Painter,
    (color, selected): (Color32, Color32),
    current: Option<usize>,
    rail: &Rail,
    doc: &Document,
    folds: &Folds,
    visible_count: usize,
    found: &Matches,
) {
    if found.at.is_empty() || visible_count == 0 {
        return;
    }
    // What one pixel row of the strip stands for, in the lines the folds
    // leave visible: a row of the map, or a slice of the whole file.
    let rows = (rail.rect.height().floor().max(1.0)) as usize;
    let (x0, x1) = (rail.rect.left() + 2.0, rail.rect.right() - 1.0);
    let mut painted = f32::NEG_INFINITY;
    let mut mark = |(from, to): (usize, usize), y: f32, height: f32| {
        // Two marks a pixel apart are one mark: at a thousand lines to a
        // hundred pixels every row would otherwise be painted ten times over.
        // The selected match is drawn wherever it falls.
        let here = current.is_some_and(|at| at >= from && at < to.max(from + 1));
        if (y < painted + 1.0 && !here) || found.touching(from, to).is_empty() {
            return;
        }
        painted = y;
        painter.rect_filled(
            Rect::from_min_max(Pos2::new(x0, y), Pos2::new(x1, y + height)),
            0.0,
            if here { selected } else { color },
        );
    };
    if rail.minimap {
        for (i, row) in rail.window.rows.iter().enumerate() {
            let y = rail.window.top + i as f32 * rail.row;
            mark(row.span(), y, rail.row.max(1.0));
        }
        return;
    }
    let scale = visible_count as f32 / rows as f32;
    for step in 0..rows {
        let first = ((step as f32 * scale) as usize).min(visible_count - 1);
        let last = ((((step + 1) as f32 * scale) as usize).max(first + 1)).min(visible_count);
        let from = doc.line_range(folds.to_doc(first)).0;
        let to = doc.line_range(folds.to_doc(last.saturating_sub(1))).1;
        mark((from, to), rail.rect.top() + step as f32, 2.0);
    }
}

/// What a change is marked in.
fn change_color(g: &crate::user::color_scheme::Globals, kind: diff::Kind) -> Color32 {
    match kind {
        diff::Kind::Added => g.line_diff_added,
        diff::Kind::Modified => g.line_diff_modified,
        diff::Kind::Deleted => g.line_diff_deleted,
    }
}

/// Mark the lines that are not as git has them, down the left edge of a strip,
/// where no match is marked. Costs its pixels, as those do.
fn draw_change_marks(painter: &egui::Painter, g: &crate::user::color_scheme::Globals, rail: &Rail, doc: &Document, folds: &Folds, visible_count: usize) {
    let mark = |lines: std::ops::Range<usize>, y: f32, height: f32| {
        if let Some(kind) = doc.against.kind_of(lines) {
            let at = Pos2::new(rail.rect.left(), y);
            painter.rect_filled(Rect::from_min_size(at, Vec2::new(2.0, height)), 0.0, change_color(g, kind));
        }
    };
    if rail.minimap {
        for (i, row) in rail.window.rows.iter().enumerate() {
            mark(row.line..row.line + 1, rail.window.top + i as f32 * rail.row, rail.row.max(1.0));
        }
        return;
    }
    let rows = rail.rect.height().floor().max(1.0) as usize;
    for step in 0..rows {
        let line = |step: usize| (step * visible_count / rows).min(visible_count.saturating_sub(1));
        // Of a file shorter than the strip every line is many of its pixels.
        let (first, last) = (line(step), line(step + 1).max(line(step) + 1));
        mark(folds.to_doc(first)..folds.to_doc(last - 1) + 1, rail.rect.top() + step as f32, 2.0);
    }
}

/// The thumb sits on the scheme's page, so it is the page's dim colour.
fn draw_scrollbar(painter: &egui::Painter, g: &crate::user::color_scheme::Globals, rail: &Rail) {
    painter.rect_filled(
        Rect::from_min_size(
            Pos2::new(rail.rect.left() + 2.0, rail.thumb.top()),
            Vec2::new(5.0, rail.thumb.height()),
        ),
        2.5,
        g.gutter_foreground.gamma_multiply(0.5),
    );
}

/// Paint the minimap: one row per row of the screen, wrapped as the text is.
/// Never more rows than the strip has pixels for, and never more than
/// `MAP_MAX_CHARS` of any one line.
///
/// The text is one texture, drawn again only when what it shows moved
/// (`map_key`): as rectangles it was thousands of shapes tessellated on every
/// frame of typing or scrolling, measured at nearly two milliseconds.
// Ten, for the same reason `paint_row` has eight: every one is something the
// caller holds already and the map needs to draw a line.
#[expect(clippy::too_many_arguments, reason = "each is a thing of its own that the caller has in hand")]
fn draw_minimap(
    painter: &egui::Painter,
    tab: TabId,
    theme: &Theme,
    g: &crate::user::color_scheme::Globals,
    rail: &Rail,
    doc: &Document,
    folds: &Folds,
    tab_width: usize,
    carets: &[Caret],
    current_line: bool,
    border: bool,
    // What this window's scheme makes of the map's scopes, worked out where
    // the map arrived. The diagram is the same colours as the text it is a
    // diagram of, so it is handed the same column rather than looking one up.
    highlights: Option<&crate::syntax::HighlightMap>,
    scheme: u64,
) {
    let palette = highlights.and_then(|map| map.palette(scheme));
    painter.rect_filled(rail.rect, 0.0, g.background);
    crate::ui::shadow_x(
        painter,
        rail.rect.left(),
        -theme.metrics.shadow_width,
        g.shadow,
        rail.rect.y_range(),
    );

    let x0 = rail.rect.left() + 2.0;
    let col_w = theme.metrics.minimap_column;
    let cols = (((rail.rect.width() - 2.0) / col_w).floor().max(1.0) as usize)
        .min(MAP_MAX_CHARS);

    // The band under the caret's rows, beneath the text as it is in the editor.
    if current_line {
        for (i, map_row) in rail.window.rows.iter().enumerate() {
            let (row_start, row_end) = map_row.span();
            let last_row = map_row.row + 1 == map_row.of;
            if carets_touching(carets, row_start, row_end).any(|caret| {
                caret.cursor >= row_start && (caret.cursor < row_end || last_row && caret.cursor == row_end)
            }) {
                painter.rect_filled(
                    Rect::from_min_size(
                        Pos2::new(rail.rect.left() + 1.0, rail.window.top + i as f32 * rail.row),
                        Vec2::new(rail.rect.width() - 2.0, rail.row),
                    ),
                    0.0,
                    g.line_highlight,
                );
            }
        }
    }

    let ppp = painter.ctx().pixels_per_point();
    let grid = MapGrid { cols, row_px: rail.row * ppp, ink_px: (rail.row - 1.0) * ppp };
    let height = (rail.window.rows.len() as f32 * grid.row_px).round() as usize;
    if !rail.window.rows.is_empty() && height > 0 {
        let spans = |line: usize| highlights.map(|h| h.line(line)).unwrap_or(&[]);
        let keys = map_keys(folds, &rail.window.rows, &spans, palette, g.foreground, tab_width, &grid);
        let texture = map_texture(painter.ctx(), tab, &keys, &grid, height, |i, texels| {
            map_row_texels(doc, folds, &rail.window.rows[i], &spans, palette, g.foreground, tab_width, texels)
        });
        // On whole pixels, or nearest sampling would move a row's edge by one
        // as the map scrolls.
        let snap = |v: f32| (v * ppp).round() / ppp;
        painter.with_clip_rect(rail.rect.intersect(painter.clip_rect())).image(
            texture,
            Rect::from_min_size(
                Pos2::new(snap(x0), snap(rail.window.top)),
                Vec2::new(cols as f32 * col_w, height as f32 / ppp),
            ),
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );
    }

    painter.rect_filled(rail.thumb, 0.0, theme.accent.gamma_multiply(MAP_VIEWPORT));
    if border {
        let color = match g.minimap_border {
            Color32::TRANSPARENT => map_border(theme.accent, g.background),
            said => said,
        };
        // Inside the pane, or the one at an end of the strip would be cut off.
        let line = Vec2::new(rail.thumb.width(), theme.metrics.border.min(rail.thumb.height()));
        for corner in [rail.thumb.left_top(), rail.thumb.left_bottom() - Vec2::new(0.0, line.y)] {
            painter.rect_filled(Rect::from_min_size(corner, line), 0.0, color);
        }
    }
}

/// The accent, brighter; darker on a light page, where brighter would fade.
fn map_border(accent: Color32, page: Color32) -> Color32 {
    let away = if page.intensity() > 0.5 { Color32::BLACK } else { Color32::WHITE };
    accent.lerp_to_gamma(away, MAP_BORDER)
}

/// How the map's text is laid out in texels: one per column across, and down
/// each row its share of the strip's physical pixels, the last of them left
/// blank so the rows read as lines.
struct MapGrid {
    cols: usize,
    row_px: f32,
    ink_px: f32,
}

/// Everything the map's texture is drawn from, hashed: once for what every
/// row shares, and once per row. Two rows with one key are the same texels,
/// which is what lets a scroll keep the rows it still shows.
struct MapKeys {
    whole: u64,
    rows: Vec<u64>,
}

fn map_keys<'a>(
    folds: &Folds,
    rows: &[MapRow],
    spans: &impl Fn(usize) -> &'a [crate::syntax::Span],
    palette: Option<&[Style]>,
    text: Color32,
    tab_width: usize,
    grid: &MapGrid,
) -> MapKeys {
    use std::hash::{Hash, Hasher};
    // Not the text's version: each row hashes its own line, so a keystroke
    // redraws the rows it changed and copies the rest.
    let mut shared = rustc_hash::FxHasher::default();
    (tab_width, grid.cols, grid.row_px.to_bits(), grid.ink_px.to_bits()).hash(&mut shared);
    (text, palette).hash(&mut shared);
    let shared = shared.finish();
    let keys: Vec<u64> = rows
        .iter()
        .map(|row| {
            let mut hasher = rustc_hash::FxHasher::default();
            (shared, row.text, row.range).hash(&mut hasher);
            let line = folds.to_doc(row.line);
            // Only the spans under the characters it draws: a wrapped minified
            // line is thousands of rows, each of which hashed all of them.
            let spans = spans(line);
            let (from, to) = (row.range.0, row.range.1.min(row.range.0 + MAP_MAX_CHARS));
            let first = spans.partition_point(|span| (span.end as usize) <= from);
            let last = first + spans[first..].partition_point(|span| (span.start as usize) < to);
            spans[first..last].hash(&mut hasher);
            hasher.finish()
        })
        .collect();
    let mut whole = rustc_hash::FxHasher::default();
    (shared, &keys).hash(&mut whole);
    MapKeys { whole: whole.finish(), rows: keys }
}

/// One row's texels: each non-blank character one texel wide in its colour,
/// dimmed, and blank where the text is.
#[expect(clippy::too_many_arguments, reason = "each is a thing of its own that the caller has in hand")]
fn map_row_texels<'a>(
    doc: &Document,
    folds: &Folds,
    map_row: &MapRow,
    spans: &impl Fn(usize) -> &'a [crate::syntax::Span],
    palette: Option<&[Style]>,
    text: Color32,
    tab_width: usize,
    texels: &mut [Color32],
) {
    let line = folds.to_doc(map_row.line);
    let (row_start, row_end) = map_row.span();
    let end = row_end.min(row_start + MAP_MAX_CHARS);
    let spans = spans(line);
    let offset = map_row.range.0;
    let mut span_at = 0usize;
    let mut col = 0usize;
    for (i, ch) in doc.text.slice(row_start..end).chars().enumerate() {
        let i = i + offset;
        if col >= texels.len() {
            break;
        }
        if ch == '\t' {
            col += tab_width - (col % tab_width);
            continue;
        }
        if ch.is_whitespace() {
            col += 1;
            continue;
        }
        while span_at < spans.len() && (spans[span_at].end as usize) <= i {
            span_at += 1;
        }
        let scope = match spans.get(span_at) {
            Some(span) if (span.start as usize) <= i => Some(span.scope),
            _ => None,
        };
        texels[col] = scope
            .and_then(|scope| palette?.get(scope as usize).map(|style| style.fg))
            .unwrap_or(text)
            .gamma_multiply(MAP_DIM);
        col += 1;
    }
}

/// The texels of every row of a map, one line of them a row, under the keys
/// they were drawn for.
#[derive(Clone)]
struct MapTexels {
    keys: Vec<u64>,
    cols: usize,
    texels: Vec<Color32>,
}

impl MapTexels {
    /// Each row's texels: copied from `last` where it drew a row with the same
    /// key, drawn by `draw` otherwise.
    fn build(
        keys: &MapKeys,
        cols: usize,
        last: Option<&MapTexels>,
        mut draw: impl FnMut(usize, &mut [Color32]),
    ) -> MapTexels {
        let last = last.filter(|last| last.cols == cols);
        let mut found: rustc_hash::FxHashMap<u64, usize> = Default::default();
        if let Some(last) = last {
            for (at, key) in last.keys.iter().enumerate() {
                found.entry(*key).or_insert(at);
            }
        }
        let mut texels = vec![Color32::TRANSPARENT; keys.rows.len() * cols];
        for (i, key) in keys.rows.iter().enumerate() {
            let row = &mut texels[i * cols..(i + 1) * cols];
            match last.zip(found.get(key)) {
                Some((last, &at)) => row.copy_from_slice(&last.texels[at * cols..(at + 1) * cols]),
                None => draw(i, row),
            }
        }
        MapTexels { keys: keys.rows.clone(), cols, texels }
    }

    /// As an image: each row's texels down its share of the strip's pixels,
    /// the last of them left blank so the rows read as lines.
    fn image(&self, grid: &MapGrid, height: usize) -> egui::ColorImage {
        let cols = self.cols;
        let mut image = egui::ColorImage::filled([cols, height], Color32::TRANSPARENT);
        for i in 0..self.keys.len() {
            let y0 = (i as f32 * grid.row_px).round() as usize;
            let y1 = ((i as f32 * grid.row_px + grid.ink_px).round() as usize).min(height);
            for y in y0..y1.max(y0) {
                image.pixels_mut()[y * cols..(y + 1) * cols]
                    .copy_from_slice(&self.texels[i * cols..(i + 1) * cols]);
            }
        }
        image
    }
}

/// A view's map as drawn last: its texture, its texels, and when it was drawn.
#[derive(Clone)]
struct MapTexture {
    whole: u64,
    used: f64,
    texels: MapTexels,
    texture: egui::TextureHandle,
}

/// The textures of the maps drawn lately, one per view, in egui's memory.
#[derive(Clone, Default)]
struct MapTextures(std::collections::HashMap<TabId, MapTexture>);

/// How long a view's map texture outlives its last frame on screen, in
/// seconds: long enough that switching tabs back does not redraw it.
const MAP_TEXTURE_KEPT: f64 = 2.0;

/// The texture for `tab`'s map under `keys`, redrawn only when they moved and
/// then only in the rows that did. Textures of views not drawn for a while are
/// let go here too.
fn map_texture(
    ctx: &egui::Context,
    tab: TabId,
    keys: &MapKeys,
    grid: &MapGrid,
    height: usize,
    draw: impl FnMut(usize, &mut [Color32]),
) -> egui::TextureId {
    let id = egui::Id::unique("minimap-textures");
    let now = ctx.input(|i| i.time);
    // Taken out and put back: allocating a texture locks the context, which
    // `data_mut` is already holding.
    let mut maps: MapTextures = ctx.data_mut(|d| d.remove_temp(id)).unwrap_or_default();
    maps.0.retain(|_, map| now - map.used < MAP_TEXTURE_KEPT);
    let options = egui::TextureOptions::NEAREST;
    let texture = match maps.0.get_mut(&tab) {
        Some(map) => {
            if map.whole != keys.whole {
                map.texels = MapTexels::build(keys, grid.cols, Some(&map.texels), draw);
                map.texture.set(map.texels.image(grid, height), options);
                map.whole = keys.whole;
            }
            map.used = now;
            map.texture.id()
        }
        None => {
            let texels = MapTexels::build(keys, grid.cols, None, draw);
            let texture = ctx.load_texture(format!("minimap-{}", tab.0), texels.image(grid, height), options);
            let at = texture.id();
            maps.0.insert(tab, MapTexture { whole: keys.whole, used: now, texels, texture });
            at
        }
    };
    ctx.data_mut(|d| d.insert_temp(id, maps));
    texture
}

#[derive(Clone, Copy)]
struct Glide {
    /// Columns and rows still to travel.
    left: Vec2,
    /// Where the last step put the view — its scroll, and the row inside the
    /// line it is parked in. The view still being there is what says this
    /// glide is still the thing moving it.
    at: (f32, f64),
    row: usize,
}

/// How long the glide takes to cover most of the distance, in seconds. Short
/// enough that it reads as the wheel moving the text rather than as the text
/// deciding when to arrive.
const GLIDE_TAU: f32 = 0.06;


#[expect(clippy::too_many_arguments, reason = "each is a thing of its own that the caller has in hand")]
fn glide(
    ui: &egui::Ui,
    tab: TabId,
    view: &EditorView,
    doc: &Document,
    folds: &Folds,
    tab_width: usize,
    wrap: Option<usize>,
    (dx, dy): (f32, f32),
    (max_x, (max_y, max_row)): (f32, (f64, usize)),
) -> Option<Action> {
    let id = ui.scope_id().with(("scroll_glide", tab));
    let here = (view.scroll_x, view.scroll_y);
    let mut glide = ui
        .data(|d| d.get_temp::<Glide>(id))
        .filter(|g| (g.at.0 - here.0).abs() < 0.001 && (g.at.1 - here.1).abs() < 0.001 && g.row == view.scroll_row);
    if dx != 0.0 || dy != 0.0 {
        let mut left = glide.map(|g| g.left).unwrap_or(Vec2::ZERO) + Vec2::new(dx, dy);
        // Never further than there is to go: sideways the widget knows where
        // the text ends, and down so does a view that does not wrap. Wrapped,
        // `left` is rows and the bound is lines, so the clamp on each step
        // ends the glide the way the top of the file does.
        left.x = (here.0 + left.x).clamp(0.0, max_x.max(0.0)) - here.0;
        if wrap.is_none() {
            left.y = ((here.1 + left.y as f64).clamp(0.0, max_y.max(0.0)) - here.1) as f32;
        }
        glide = Some(Glide { left, at: here, row: view.scroll_row });
    }
    let glide = glide?;
    // Exponential, so the step is proportional to what is left: it starts at
    // the speed of the notch and settles rather than stopping dead. Framerate
    // independent, because the wall clock is what the eye is watching.
    let dt = ui.input(|i| i.stable_dt).clamp(0.0, 0.1);
    let ease = 1.0 - (-dt / GLIDE_TAU).exp();
    let mut step = glide.left * ease;
    // Inside a hundredth of a row is arrived: the remainder would be frames
    // spent redrawing the same pixels.
    if (glide.left - step).length() < 0.01 {
        step = glide.left;
    }
    // Where that step lands — the same walk the state will do when it applies
    // it, so the check at the top of the next frame is comparing against the
    // place this glide actually asked for.
    let (mut y, mut row) = step_rows(doc, folds, tab_width, wrap, (view.scroll_y, view.scroll_row), step.y);
    (y, row) = clamp_scroll((y, row), (max_y, max_row));
    y = y.max(0.0);
    let next = ((view.scroll_x + step.x).max(0.0), y);
    if next == here && row == view.scroll_row {
        ui.data_mut(|d| d.remove::<Glide>(id));
        return None;
    }
    ui.data_mut(|d| d.insert_temp(id, Glide { left: glide.left - step, at: next, row }));
    // The text is still on its way, so there is another frame to draw.
    ui.ctx().request_repaint();
    Some(Action::Scroll { tab, dx: step.x, dy: step.y })
}

/// Dragging the rail. The grab offset — where inside the thumb the pointer
/// went down — is remembered in egui's own transient memory, never in
/// `AppState`: it is a property of the gesture, not of the document.
fn rail_input(
    ui: &egui::Ui,
    response: &egui::Response,
    rail: &Rail,
    tab: TabId,
    view: &EditorView,
) -> Option<Action> {
    // One grab per strip: the bar and the minimap can both be on screen, and a
    // drag on one must not be read as a drag on the other.
    let id = response.id.with(("rail_grab", rail.minimap));
    let pos = response.interact_pointer_pos()?;

    if ui.input(|i| i.pointer.any_pressed()) {
        // Everything from the strip's left edge rightwards is its own, except
        // where another strip is beyond it — then the press stops at its right
        // edge and the strip out there answers instead.
        let mine = pos.x >= rail.rect.left() && (rail.edge || pos.x < rail.rect.right());
        let grab = if mine {
            // On the thumb: keep the point under the pointer. Off it: jump
            // where the press points, then remember the offset the thumb ends
            // up with, so the drag that follows continues from the new
            // position instead of snapping back.
            Some(if rail.thumb.contains(pos) {
                pos.y - rail.thumb.top()
            } else {
                let target = rail.jump_to(pos.y);
                pos.y - rail.thumb_top(target)
            })
        } else {
            None
        };
        ui.data_mut(|d| match grab {
            Some(grab) => {
                d.insert_temp(id, grab);
            }
            None => d.remove::<f32>(id),
        });
    }

    let grab: f32 = ui.data(|d| d.get_temp(id))?;
    Some(Action::ScrollTo {
        tab,
        y: rail.to_position(rail.scroll_at(pos.y - grab)) as f64,
        x: view.scroll_x,
        follow: false,
    })
}

/// The horizontal scrollbar, along the bottom of the text.
///
/// Its range is the widest line *on screen*, not in the document: finding the
/// longest line of a file is a scan of the file, and this editor does not scan
/// files to draw a frame. The consequence is honest — the range grows as
/// longer lines scroll into view — and the thumb still tracks the pointer
/// exactly, which is what dragging one is for.
struct HRail {
    rect: Rect,
    thumb: Rect,
    span: f32,
    max_scroll: f32,
}

impl HRail {
    fn layout(
        m: &Metrics,
        gutter_w: f32,
        height: f32,
        text_right: f32,
        scroll_x: f32,
        view_cols: f32,
        layout: &Layout,
    ) -> Option<HRail> {
        // Where we already are counts as content: scrolling right must not
        // shrink the range out from under the thumb.
        let content_cols = layout.widest().max(scroll_x + view_cols);
        let max_scroll = content_cols - view_cols;
        if max_scroll <= 0.5 {
            return None;
        }
        let rect = Rect::from_min_max(
            Pos2::new(m.rect.left() + gutter_w, m.rect.bottom() - height),
            Pos2::new(text_right, m.rect.bottom()),
        );
        if rect.width() <= 0.0 {
            return None;
        }
        let thumb_w = (rect.width() * (view_cols / content_cols).clamp(0.02, 1.0)).max(24.0);
        let span = (rect.width() - thumb_w).max(1.0);
        let t = (scroll_x / max_scroll).clamp(0.0, 1.0);
        Some(HRail {
            rect,
            thumb: Rect::from_min_size(
                Pos2::new(rect.left() + t * span, rect.top()),
                Vec2::new(thumb_w, rect.height()),
            ),
            span,
            max_scroll,
        })
    }

    fn scroll_at(&self, x: f32) -> f32 {
        ((x - self.rect.left()) / self.span).clamp(0.0, 1.0) * self.max_scroll
    }
}

fn draw_hscrollbar(painter: &egui::Painter, g: &crate::user::color_scheme::Globals, rail: &HRail) {
    painter.rect_filled(
        Rect::from_min_size(
            Pos2::new(rail.thumb.left(), rail.rect.top() + 2.0),
            Vec2::new(rail.thumb.width(), (rail.rect.height() - 4.0).max(1.0)),
        ),
        2.5,
        g.gutter_foreground.gamma_multiply(0.5),
    );
}

/// Same gesture as the vertical rail, along the other axis.
fn hrail_input(
    ui: &egui::Ui,
    response: &egui::Response,
    rail: &HRail,
    tab: TabId,
    view: &EditorView,
) -> Option<Action> {
    let id = response.id.with("hrail_grab");
    let pos = response.interact_pointer_pos()?;

    if ui.input(|i| i.pointer.any_pressed()) {
        let grab = if rail.rect.contains(pos) {
            Some(if rail.thumb.contains(pos) {
                pos.x - rail.thumb.left()
            } else {
                // Off the thumb: centre it on the press, then continue the
                // drag from where it actually landed.
                let target = rail.scroll_at(pos.x - rail.thumb.width() * 0.5);
                let t = (target / rail.max_scroll).clamp(0.0, 1.0);
                pos.x - (rail.rect.left() + t * rail.span)
            })
        } else {
            None
        };
        ui.data_mut(|d| match grab {
            Some(grab) => {
                d.insert_temp(id, grab);
            }
            None => d.remove::<f32>(id),
        });
    }

    let grab: f32 = ui.data(|d| d.get_temp(id))?;
    Some(Action::ScrollTo {
        tab,
        y: view.scroll_y,
        x: rail.scroll_at(pos.x - grab),
        follow: false,
    })
}

/// What a copy puts on the clipboard when something is selected: every caret's
/// selection, in document order, one per line. Every caret — a copy that took
/// only the primary's would be a copy of a document nobody is looking at.
pub(crate) fn copied_selection(view: &EditorView, doc: &Document) -> Copied {
    let len = doc.len_chars();
    let parts = view
        .carets()
        .iter()
        .filter(|c| c.has_selection())
        .map(|c| {
            let (a, b) = c.range();
            doc.text.slice(a.min(len)..b.min(len)).to_string()
        })
        .collect();
    Copied { parts, lines: false }
}

/// Hand what is selected to the desktop for a middle click to paste, once the
/// buttons and the keys that were selecting it are let go, and only when it is
/// not what was handed over last: another program may have selected since.
fn offer_selection(ui: &egui::Ui, tab: TabId, view: &EditorView, doc: &Document) {
    /// What a selection may take to copy without a command asking for it.
    const OFFERED: usize = 1 << 20;
    let (selecting, offered) = (egui::Id::unique(("selecting", tab)), egui::Id::unique(("offered", tab)));
    let is_busy = ui.input(|i| i.pointer.any_down() || i.modifiers.any());
    let was_busy = ui.data_mut(|d| std::mem::replace(d.get_temp_mut_or_default::<bool>(selecting), is_busy));
    if is_busy || !was_busy {
        return;
    }
    let chars: usize = view.carets().iter().map(|caret| caret.range().1 - caret.range().0).sum();
    if chars == 0 || chars > OFFERED {
        ui.data_mut(|d| d.remove::<u64>(offered));
        return;
    }
    let text = copied_selection(view, doc).text();
    let mark = crate::workers::fs::mark(&text);
    if ui.data_mut(|d| d.get_temp::<u64>(offered) != Some(mark)) {
        ui.data_mut(|d| d.insert_temp(offered, mark));
        ui.output_mut(|out| out.commands.push(egui::OutputCommand::TextSelectionSettled(text)));
    }
}

/// And when nothing is selected: the line each caret is on, terminator
/// included, the way every editor with this gesture behaves. A line two carets
/// share is one line, not two copies of it, and the last line of a file gets
/// the terminator it does not have on disk — a line pasted back without one is
/// not a line.
fn copied_lines(view: &EditorView, doc: &Document) -> Copied {
    let len = doc.len_chars();
    let text = &doc.text;
    let mut parts = Vec::new();
    let mut last: Option<usize> = None;
    for caret in view.carets() {
        let line = text.char_to_line(caret.cursor.min(len));
        if last.is_some_and(|last| line <= last) {
            continue;
        }
        // With what is folded into it, as a cut takes that away too.
        let through = view.folds.fold_at(line).unwrap_or(line);
        last = Some(through);
        let start = text.line_to_char(line);
        let end = if through + 1 < text.len_lines() {
            text.line_to_char(through + 1)
        } else {
            len
        };
        let mut part = text.slice(start..end).to_string();
        if !part.ends_with('\n') {
            part.push('\n');
        }
        parts.push(part);
    }
    Copied { parts, lines: true }
}

/// What an input method is composing into a view.
#[derive(Clone, Default)]
struct Composing {
    text: String,
    /// The part being converted, in characters.
    active: Option<std::ops::Range<usize>>,
    /// Typed already, by a press: the input method may still hand it over.
    settled: Option<String>,
}

/// Where a view keeps what an input method is composing into it.
fn composition(tab: TabId) -> egui::Id {
    egui::Id::unique(("composition", tab))
}

/// A press anywhere ends what is being composed, which stays where it was
/// being typed: asked before the press moves the carets.
fn settle(ui: &egui::Ui, tab: TabId) -> Option<Action> {
    if !ui.input(|i| i.pointer.any_pressed()) {
        return None;
    }
    let composing: Composing = ui.data(|d| d.get_temp(composition(tab)))?;
    if composing.text.is_empty() {
        return None;
    }
    let text = composing.text;
    ui.data_mut(|d| {
        d.insert_temp(composition(tab), Composing { settled: Some(text.clone()), ..Composing::default() });
    });
    ui.memory_mut(|mem| mem.interrupt_ime());
    Some(Action::Edit { tab, op: EditOp::Insert(text) })
}

/// The text an input method is putting together, drawn over the line it will
/// land in, and the word to the platform that there is somewhere to put it:
/// without that no composing happens at all, and Chinese, Japanese and Korean
/// cannot be typed. The buffer is not touched until it is committed (`typed`).
fn compose(
    ui: &egui::Ui,
    painter: &egui::Painter,
    tab: TabId,
    rect: Rect,
    at: Rect,
    font: &egui::FontId,
    g: &crate::user::color_scheme::Globals,
) {
    let Composing { text, active, .. } = ui.data(|d| d.get_temp(composition(tab))).unwrap_or_default();
    let mut end = at;
    if !text.is_empty() {
        let galley = painter.layout_no_wrap(text, font.clone(), g.foreground);
        // For whoever reads the screen, `tools/desktop-mac` too: it is in no buffer yet.
        ui.interact(Rect::from_min_size(at.min, galley.size()), composition(tab).with("said"), Sense::hover())
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, galley.text()));
        let over = Rect::from_min_size(at.min, Vec2::new(galley.size().x, at.height()));
        let x_of = |index| over.left() + galley.pos_from_cursor(egui::text::CCursor::new(index)).left();
        let part = active.map(|part| (x_of(part.start), x_of(part.end)));
        painter.rect_filled(over, 0.0, g.background);
        painter.galley(over.min, galley, g.foreground);
        painter.line_segment([over.left_bottom(), over.right_bottom()], Stroke::new(1.0, g.caret));
        // The part being converted is what the candidates are for.
        if let Some((from, to)) = part.filter(|(from, to)| to > from) {
            painter.line_segment([Pos2::new(from, over.bottom()), Pos2::new(to, over.bottom())], Stroke::new(3.0, g.caret));
        }
        end = at.translate(Vec2::new(part.map_or(over.width(), |(from, _)| from - over.left()), 0.0));
    }
    ui.output_mut(|out| {
        out.ime = Some(egui::output::IMEOutput {
            purpose: egui::IMEPurpose::Normal,
            rect,
            cursor_rect: Rect::from_min_size(end.min, Vec2::new(1.0, end.height())),
            should_interrupt_composition: false,
        });
    });
}

/// What was typed, pasted, copied or cut into the view. Every other key is a
/// chord in `keymap.json`.
fn typed(
    cx: &Ctx<'_>,
    ui: &mut egui::Ui,
    id: egui::Id,
    tab: TabId,
    view: &EditorView,
    doc: &Document,
) -> Vec<Action> {
    // Let real egui widgets (the search box, a menu) keep the keyboard: the
    // keys are ours only while the text area is what holds the focus.
    if ui.memory(|mem| mem.focused()) != Some(id) {
        ui.data_mut(|d| d.remove_temp::<Composing>(composition(tab)));
        return Vec::new();
    }

    let mut actions = Vec::new();
    let events = ui.input(|i| i.events.clone());

    let copied = || match view.has_selection() {
        true => copied_selection(view, doc),
        false => copied_lines(view, doc),
    };

    for event in events {
        // The next key is past whatever the input method still had to say.
        if matches!(event, egui::Event::Key { pressed: true, .. }) {
            ui.data_mut(|d| d.get_temp_mut_or_default::<Composing>(composition(tab)).settled = None);
        }
        match event {
            egui::Event::Text(text) if !text.is_empty() => {
                actions.push(Action::Edit {
                    tab,
                    op: EditOp::Insert(text),
                });
            }
            egui::Event::Ime(egui::ImeEvent::Preedit { text, active_range_chars: active }) => {
                ui.data_mut(|d| {
                    let kept: &mut Composing = d.get_temp_mut_or_default(composition(tab));
                    // An empty one is also how it says it was interrupted.
                    let settled = kept.settled.take().filter(|_| text.is_empty());
                    *kept = Composing { text, active, settled };
                });
            }
            egui::Event::Ime(egui::ImeEvent::Commit(text)) => {
                let was: Option<Composing> = ui.data_mut(|d| d.remove_temp(composition(tab)));
                if !text.is_empty() && was.and_then(|was| was.settled).as_ref() != Some(&text) {
                    actions.push(Action::Edit { tab, op: EditOp::Insert(text) });
                }
            }
            egui::Event::Paste(text) => {
                actions.push(Action::Edit {
                    tab,
                    op: EditOp::Paste(text),
                });
            }
            egui::Event::Copy => {
                if let Some(text) = cx.state.selected_aside() {
                    ui.ctx().copy_text(text);
                } else {
                    let copied = copied();
                    ui.ctx().copy_text(copied.text());
                    actions.push(Action::Copied(copied));
                }
            }
            egui::Event::Cut => {
                let copied = copied();
                ui.ctx().copy_text(copied.text());
                let op = match copied.lines {
                    true => EditOp::DeleteLines,
                    false => EditOp::DeleteSelection,
                };
                actions.extend([Action::Copied(copied), Action::Edit { tab, op }]);
            }
            _ => {}
        }
    }

    actions
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A word is read as far as a name goes, and a run longer than any is none.
    #[test]
    fn a_word_without_an_end_is_not_read_to_it() {
        let doc = Document::new(None, ropey::Rope::from_str(&format!("a né_1 {}", "x".repeat(3 * WORD_REACH))));
        assert_eq!(word_bounds(&doc, 4), (2, 6));
        assert_eq!(word_bounds(&doc, 6), (2, 6));
        assert_eq!(word_bounds(&doc, 7 + WORD_REACH), (7 + WORD_REACH, 7 + WORD_REACH));
    }

    /// The headers pinned over the top rows are in front of the text, so the
    /// caret is kept below them wherever it is sent, a line at a time or at once.
    #[test]
    fn the_caret_is_never_parked_under_the_pinned_headers() {
        let (workers, _rx) = crate::workers::Workers::new();
        let ctx = egui::Context::default();
        let size = egui::vec2(900.0, 600.0);
        // Blocks within blocks, and between them lines inside fewer of them.
        let mut text = String::new();
        for outer in 0..3 {
            text.push_str(&format!("class A{outer} {{\n"));
            for inner in 0..4 {
                text.push_str(&format!("    fn f{inner}() {{\n        if a {{\n            if b {{\n"));
                text.push_str(&"                one()\n\n".repeat(5));
                text.push_str("            }\n        }\n    }\n\n");
            }
            text.push_str("}\n\n");
        }
        let mut state = crate::state::AppState::default();
        state.apply(Action::NewFile, &workers);
        let tab = state.active_tab_id().unwrap();
        let doc = state.views[&tab].doc;
        state.docs[doc].text = ropey::Rope::from_str(&text);
        let last = state.docs[doc].len_lines() - 2;

        let mut held = 0;
        for scroll_off in [0, 2, 100] {
            state.settings.scroll_off = scroll_off;
            // Up a line at a time, then across the file and back.
            let walk = (last - 70..=last).rev().chain((0..=last).step_by(37)).chain((0..=last).rev().step_by(41));
            for line in walk {
                let pos = state.docs[doc].line_range(line).0;
                state.apply(Action::PlaceCursor { tab, pos, extend: false }, &workers);
                let mut asked = true;
                for _ in 0..4 {
                    let raw = egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                        ..Default::default()
                    };
                    let mut actions = Vec::new();
                    crate::testing::frame(&ctx, raw, |ui| actions = crate::ui::render(&state, ui));
                    asked = actions.iter().any(|action| matches!(action, Action::ScrollTo { .. }));
                    for action in actions {
                        state.apply(action, &workers);
                    }
                }
                assert!(!asked, "line {line} is still being scrolled to");
                let view = &state.views[&tab];
                let first = view.scroll_y.floor() as usize;
                let most = state.settings().sticky_header_lines.min(view.rows / 2);
                let pinned = crate::state::fold::heads(&state.docs[doc].text, 4, first, most).len();
                held += pinned;
                let row = line as f64 - view.scroll_y;
                assert!(
                    row >= pinned as f64 && row < view.rows as f64,
                    "line {line} is on row {row} of {}, under {pinned} headers (scroll_off {scroll_off})",
                    view.rows
                );
            }
        }
        assert!(held > 0, "nothing was ever pinned");
    }

    /// Wrapping puts the caret somewhere else on the screen. The view goes there
    /// once and rests, and the wheel then takes it away and is not fought.
    #[test]
    fn a_view_that_starts_wrapping_settles_and_leaves_the_wheel_alone() {
        let (workers, _rx) = crate::workers::Workers::new();
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(700.0, 600.0));
        let mut state = crate::state::AppState::default();
        state.apply(Action::NewFile, &workers);
        let tab = state.active_tab_id().unwrap();
        let doc = state.views[&tab].doc;
        let text: String = (0..200).map(|line| format!("{line} {}\n", "ripe pears and plums ".repeat(line * 7 % 23))).collect();
        state.docs[doc].text = ropey::Rope::from_str(&text);
        let frame = |state: &mut crate::state::AppState, events: Vec<egui::Event>| {
            let raw = egui::RawInput { screen_rect: Some(screen), focused: true, events, ..Default::default() };
            let mut actions = Vec::new();
            crate::testing::frame(&ctx, raw, |ui| actions = crate::ui::render(state, ui));
            let is_following = actions.iter().any(|action| matches!(action, Action::ScrollTo { follow: true, .. }));
            for action in actions {
                state.apply(action, &workers);
            }
            is_following
        };
        let wheel = || {
            vec![
                egui::Event::PointerMoved(screen.center()),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    delta: egui::vec2(0.0, 3.0),
                    source: egui::MouseWheelSource::Wheel,
                    phase: egui::TouchPhase::Move,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };
        for line in (20..180).step_by(7) {
            state.views.get_mut(&tab).unwrap().prefs.word_wrap = Some(false);
            let pos = state.docs[doc].line_range(line).1;
            state.apply(Action::PlaceCursor { tab, pos, extend: false }, &workers);
            for _ in 0..3 {
                frame(&mut state, Vec::new());
            }
            state.views.get_mut(&tab).unwrap().prefs.word_wrap = Some(true);
            for _ in 0..5 {
                frame(&mut state, Vec::new());
            }
            assert!(!frame(&mut state, Vec::new()), "line {line} is still being scrolled to");
            let place = |state: &crate::state::AppState| (state.views[&tab].scroll_y, state.views[&tab].scroll_row);
            let before = place(&state);
            for _ in 0..20 {
                frame(&mut state, wheel());
            }
            assert_ne!(place(&state), before, "the wheel moves nothing at line {line}");
        }
    }

    /// As a touchpad says it, a little at a time, the page goes as far as by a wheel.
    #[test]
    fn many_small_steps_scroll_as_far_as_one_big_one() {
        let (workers, _rx) = crate::workers::Workers::new();
        let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(700.0, 600.0));
        let after = |steps: usize, by: Vec2, unit| {
            let ctx = egui::Context::default();
            let mut state = crate::state::AppState::default();
            state.apply(Action::NewFile, &workers);
            let tab = state.active_tab_id().unwrap();
            let doc = state.views[&tab].doc;
            state.docs[doc].text = ropey::Rope::from_str(&format!("{}\n", "plum ".repeat(60)).repeat(300));
            let mut most = 0.0f64;
            for n in 0..steps + 3 {
                let mut events = vec![egui::Event::PointerMoved(screen.center())];
                if n >= 3 {
                    events.push(egui::Event::MouseWheel { unit, delta: by, source: egui::MouseWheelSource::Wheel, phase: egui::TouchPhase::Move, modifiers: egui::Modifiers::NONE });
                }
                let raw = egui::RawInput { screen_rect: Some(screen), focused: true, events, ..Default::default() };
                let mut actions = Vec::new();
                crate::testing::frame(&ctx, raw, |ui| actions = crate::ui::render(&state, ui));
                let before = state.views[&tab].scroll_y;
                for action in actions {
                    state.apply(action, &workers);
                }
                most = most.max(state.views[&tab].scroll_y - before);
            }
            (state.views[&tab].scroll_y, state.views[&tab].scroll_x, most)
        };
        let line = egui::MouseWheelUnit::Line;
        assert_eq!(after(1, Vec2::new(0.0, -5.0), line), (15.0, 0.0, 15.0));
        assert_eq!(after(50, Vec2::new(0.0, -0.1), line), (15.0, 0.0, 1.0));
        assert_eq!(after(200, Vec2::new(-0.025, -0.025), line), (15.0, 15.0, 1.0));
        let (down, _, most) = after(100, Vec2::new(0.0, -2.0), egui::MouseWheelUnit::Point);
        assert!((8.0..=20.0).contains(&down) && most == 1.0, "{down} rows, {most} at once");
    }

    /// The part of the minimap on screen has a line at its top and its bottom,
    /// unless the setting says otherwise.
    #[test]
    fn the_visible_part_of_the_minimap_is_bordered() {
        let (workers, _rx) = crate::workers::Workers::new();
        for border in [true, false] {
            let mut state = crate::state::AppState::default();
            state.settings.minimap_border = border;
            state.apply(Action::NewFile, &workers);
            let doc = state.views[&state.active_tab_id().unwrap()].doc;
            state.docs[doc].text = ropey::Rope::from_str(&"pears and plums\n".repeat(300));
            let ctx = egui::Context::default();
            let raw = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(900.0, 600.0))), ..Default::default() };
            let rects = |fill: Color32| -> Vec<Rect> {
                let out = crate::testing::frame(&ctx, raw.clone(), |ui| _ = crate::ui::render(&state, ui));
                out.shapes.iter().filter_map(|shape| match &shape.shape {
                    egui::Shape::Rect(rect) if rect.fill == fill => Some(rect.rect),
                    _ => None,
                }).collect()
            };
            let pane = rects(state.theme().accent.gamma_multiply(MAP_VIEWPORT));
            let pane = pane.iter().find(|rect| rect.width() == state.metrics().minimap_width).expect("the pane");
            let lines: Vec<Rect> = rects(map_border(state.theme().accent, state.scheme().globals().background)).into_iter().filter(|rect| rect.x_range() == pane.x_range()).collect();
            match border {
                true => assert_eq!((lines.len(), lines[0].top(), lines[1].bottom()), (2, pane.top(), pane.bottom())),
                false => assert!(lines.is_empty(), "{lines:?}"),
            }
        }
    }

    #[test]
    fn the_minimap_border_stands_out_more_than_the_accent() {
        let accent = Color32::from_rgb(0x56, 0x9c, 0xd6);
        assert!(map_border(accent, Color32::BLACK).intensity() > accent.intensity());
        assert!(map_border(accent, Color32::WHITE).intensity() < accent.intensity());
    }

    /// Every row of a wrapped line is found again by its position in lines.
    #[test]
    fn a_row_of_a_wrapped_line_is_the_one_its_position_says() {
        let text: String = (1..60).map(|rows| format!("{}\n", "a".repeat(rows * 10))).collect();
        let doc = Document::new(None, ropey::Rope::from_str(&text));
        let folds = Folds::default();
        for line in 0..59 {
            for row in 0..=line {
                let here = (line as f64, row);
                let position = line_position(&doc, &folds, 4, Some(10), here);
                assert_eq!(at_line_position(&doc, &folds, 4, Some(10), position), here);
            }
        }
    }

    /// The guide of the block a caret is in is the active one, over the lines of
    /// that block alone, and the ones around it are the stack's where a scheme says.
    #[test]
    fn the_guide_of_the_block_a_caret_is_in_is_active() {
        let (workers, _rx) = crate::workers::Workers::new();
        let ctx = egui::Context::default();
        let mut state = crate::state::AppState::default();
        state.apply(Action::NewFile, &workers);
        let tab = state.active_tab_id().unwrap();
        let doc = state.views[&tab].doc;
        let text = "a\n    b\n        c\n            d\n\n            e\n        f\n    g\n            h\n";
        state.docs[doc].text = ropey::Rope::from_str(text);
        let g = state.scheme().globals().clone();
        assert_ne!(g.guide, g.active_guide);
        let lit = |state: &mut crate::state::AppState, carets: &[&str]| {
            let carets = carets.iter().map(|word| Caret::at(text.find(word).unwrap())).collect();
            state.views.get_mut(&tab).unwrap().set_carets(carets);
            let raw = || egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(900.0, 600.0))), ..Default::default() };
            let _ = crate::testing::frame(&ctx, raw(), |ui| {
                crate::ui::render(state, ui);
            });
            let out = crate::testing::frame(&ctx, raw(), |ui| {
                crate::ui::render(state, ui);
            });
            let mut lines: Vec<(f32, f32)> = Vec::new();
            for shape in &out.shapes {
                if let egui::Shape::LineSegment { points, stroke } = &shape.shape
                    && stroke.color == g.active_guide
                    && points[0].x == points[1].x
                {
                    lines.push((points[0].x, points[0].y));
                }
            }
            let columns: std::collections::BTreeSet<i32> = lines.iter().map(|(x, _)| *x as i32).collect();
            (lines.len(), columns.len())
        };
        assert_eq!(lit(&mut state, &["d"]), (3, 1), "with the blank line between");
        assert_eq!(lit(&mut state, &["d", "e"]), (3, 1), "one block, however many carets");
        assert_eq!(lit(&mut state, &["d", "h"]), (4, 1), "a block for each");
        assert_eq!(lit(&mut state, &["c"]), (5, 1));
        assert_eq!(lit(&mut state, &["c", "e"]), (8, 2));
        assert_eq!(lit(&mut state, &["b"]), (0, 0), "the first level has no guide");
    }

    /// The line under the pinned headers is dragged to how many there may be:
    /// this view's answer, that moves no caret and leaves the settings alone.
    #[test]
    fn dragging_the_line_under_the_headers_says_how_many() {
        let (workers, _rx) = crate::workers::Workers::new();
        let ctx = egui::Context::default();
        let mut state = crate::state::AppState::default();
        state.apply(Action::NewFile, &workers);
        let tab = state.active_tab_id().unwrap();
        let doc = state.views[&tab].doc;
        let depth = 4;
        let heads: String = (0..depth).map(|level| format!("{}if a {{\n", "    ".repeat(level))).collect();
        state.docs[doc].text = ropey::Rope::from_str(&format!("{heads}{}", format!("{}one()\n", "    ".repeat(depth)).repeat(200)));
        let frame = |state: &mut crate::state::AppState, events: Vec<egui::Event>| {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(900.0, 600.0))),
                events,
                ..Default::default()
            };
            let mut actions = Vec::new();
            let out = crate::testing::frame(&ctx, raw, |ui| actions = crate::ui::render(state, ui));
            for action in actions {
                state.apply(action, &workers);
            }
            out
        };
        for _ in 0..3 {
            frame(&mut state, vec![]);
        }
        state.apply(Action::Scroll { tab, dx: 0.0, dy: 100.0 }, &workers);
        frame(&mut state, vec![]);
        let out = frame(&mut state, vec![]);
        // The pinned rows are the ones that open a block.
        let mut rows: Vec<f32> = out
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text().contains('{') => Some(text.pos.y),
                _ => None,
            })
            .collect();
        rows.sort_by(f32::total_cmp);
        rows.dedup();
        assert_eq!(rows.len(), depth, "{rows:?}");
        let row_h = rows[1] - rows[0];
        let guide = state.scheme().globals().guide;
        let line = out
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::LineSegment { points, stroke } if stroke.color == guide && points[0].y == points[1].y => Some(points[0]),
                _ => None,
            })
            .expect("a line under the headers")
            .y;
        let (caret, settings) = (state.views[&tab].cursor(), state.settings().sticky_header_lines);
        let button = |pos: Pos2, pressed: bool| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let at = |rows: f32| Pos2::new(400.0, line + rows * row_h);
        let resolved = |state: &crate::state::AppState| state.views[&tab].prefs.sticky_header_lines(state.settings());
        frame(&mut state, vec![egui::Event::PointerMoved(at(0.0))]);
        frame(&mut state, vec![button(at(0.0), true)]);
        // And back to where it began, which is what it was.
        for (rows, wanted) in [(-1.0, depth - 1), (-2.0, depth - 2), (0.0, settings), (4.0, depth + 4), (-9.0, 1), (-2.0, depth - 2)] {
            frame(&mut state, vec![egui::Event::PointerMoved(at(rows))]);
            frame(&mut state, vec![]);
            assert_eq!(resolved(&state), wanted, "dragged {rows} rows");
        }
        frame(&mut state, vec![button(at(-2.0), false)]);
        frame(&mut state, vec![]);
        assert_eq!(state.views[&tab].prefs.sticky_header_lines, Some(depth - 2));
        assert_eq!(state.settings().sticky_header_lines, settings);
        assert_eq!((state.views[&tab].cursor(), state.views[&tab].has_selection()), (caret, false));
    }

    /// Held past an edge with the pointer still, a selection goes on, up as down.
    #[test]
    fn a_selection_held_past_an_edge_scrolls_the_page() {
        let (workers, _rx) = crate::workers::Workers::new();
        for (to, is_up) in [(-5.0, true), (640.0, false)] {
            let ctx = egui::Context::default();
            let mut state = crate::state::AppState::default();
            state.apply(Action::NewFile, &workers);
            let tab = state.active_tab_id().unwrap();
            let doc = state.views[&tab].doc;
            state.docs[doc].text = ropey::Rope::from_str(&"a line\n".repeat(500));
            let frame = |state: &mut crate::state::AppState, events: Vec<egui::Event>| {
                let raw = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(900.0, 600.0))),
                    events,
                    ..Default::default()
                };
                let mut actions = Vec::new();
                let _ = crate::testing::frame(&ctx, raw, |ui| actions = crate::ui::render(state, ui));
                for action in actions {
                    state.apply(action, &workers);
                }
            };
            for _ in 0..3 {
                frame(&mut state, vec![]);
            }
            state.apply(Action::Scroll { tab, dx: 0.0, dy: 200.0 }, &workers);
            for _ in 0..30 {
                frame(&mut state, vec![]);
            }
            let start = Pos2::new(500.0, 300.0);
            let pressed = egui::Event::PointerButton { pos: start, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE };
            for event in [egui::Event::PointerMoved(start), pressed, egui::Event::PointerMoved(Pos2::new(500.0, (300.0 + to) / 2.0)), egui::Event::PointerMoved(Pos2::new(500.0, to))] {
                frame(&mut state, vec![event]);
            }
            let line = |state: &crate::state::AppState| state.docs[doc].text.char_to_line(state.views[&tab].cursor());
            let (was, scrolled) = (line(&state), state.views[&tab].scroll_y);
            for _ in 0..20 {
                frame(&mut state, vec![]);
            }
            let (is, scrolls) = (line(&state), state.views[&tab].scroll_y);
            assert!(if is_up { is < was && scrolls < scrolled } else { is > was && scrolls > scrolled }, "{was} to {is}, {scrolled} to {scrolls}");
        }
    }

    /// A match near the start of its line is shown with it, however far to the
    /// right the last one was; the arrows go a column at a time.
    #[test]
    fn coming_back_from_the_right_shows_the_start_of_the_line() {
        for (col, scroll_x, wanted) in [
            (40.0, 100.0, 0.0),
            (120.0, 200.0, 118.0),
            (101.0, 100.0, 99.0),
            (102.0, 100.0, 100.0),
            (150.0, 100.0, 100.0),
            (180.0, 100.0, 103.0),
            (0.0, 0.0, 0.0),
        ] {
            assert_eq!(across_to(col, scroll_x, 80.0), wanted, "{col} from {scroll_x}");
        }
    }

    /// A drag stretches what its press put down: nothing, after a click that takes
    /// a selection away or one that means nothing.
    #[test]
    fn a_drag_stretches_only_what_its_press_put_down() {
        let add = egui::Modifiers { ctrl: cfg!(not(target_os = "macos")), mac_cmd: cfg!(target_os = "macos"), command: true, ..Default::default() };
        let unbound = egui::Modifiers { alt: true, shift: true, ..Default::default() };
        for (modifiers, second, wanted) in [
            (add, (8, 13), vec![(0, 3)]),
            (add, (14, 18), vec![(0, 3), (9, 12), (14, 18)]),
            (egui::Modifiers::NONE, (14, 18), vec![(9, 12)]),
            (unbound, (14, 18), vec![(0, 3), (14, 18)]),
            // From the caret that was last to where the button goes up.
            (egui::Modifiers::SHIFT, (14, 14), vec![(0, 3), (12, 14)]),
        ] {
            let (workers, _rx) = crate::workers::Workers::new();
            let ctx = egui::Context::default();
            let mut state = crate::state::AppState::default();
            state.apply(Action::NewFile, &workers);
            let tab = state.active_tab_id().unwrap();
            let doc = state.views[&tab].doc;
            state.docs[doc].text = ropey::Rope::from_str("one two three four five\n");
            let place = |(anchor, cursor), primary| Caret { anchor, primary, ..Caret::at(cursor) };
            state.views.get_mut(&tab).unwrap().set_carets(vec![place((0, 3), false), place(second, true)]);
            let frame = |state: &mut crate::state::AppState, events: Vec<egui::Event>| {
                let raw = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(900.0, 600.0))),
                    events,
                    ..Default::default()
                };
                let mut actions = Vec::new();
                let out = crate::testing::frame(&ctx, raw, |ui| actions = crate::ui::render(state, ui));
                for action in actions {
                    state.apply(action, &workers);
                }
                out
            };
            for _ in 0..2 {
                frame(&mut state, vec![]);
            }
            let out = frame(&mut state, vec![]);
            let (text, row) = out
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text().contains("one two") => Some((text.pos, text.galley.rect)),
                    _ => None,
                })
                .expect("the line");
            let column = row.width() / 23.0;
            let at = |col: f32| text + egui::vec2(col * column, row.height() / 2.0);
            let button = |col, pressed| egui::Event::PointerButton { pos: at(col), button: egui::PointerButton::Primary, pressed, modifiers };
            frame(&mut state, vec![egui::Event::ModifiersChanged(modifiers), egui::Event::PointerMoved(at(9.0))]);
            frame(&mut state, vec![button(9.0, true)]);
            for col in [10.0, 11.0, 12.0] {
                frame(&mut state, vec![egui::Event::PointerMoved(at(col))]);
            }
            frame(&mut state, vec![button(12.0, false)]);
            let carets: Vec<_> = state.views[&tab].carets().iter().map(Caret::range).collect();
            assert_eq!(carets, wanted);
        }
    }

    /// Tabs chosen together are so until somebody goes back to the text.
    #[test]
    fn a_click_in_the_text_leaves_no_tabs_chosen() {
        let (workers, _rx) = crate::workers::Workers::new();
        for which in [egui::PointerButton::Primary, egui::PointerButton::Secondary] {
            let ctx = egui::Context::default();
            let mut state = crate::state::AppState::default();
            for name in ["a", "b", "c"] {
                state.apply(Action::FileLoaded { path: format!("/chosen/{name}").into(), text: "text\n".into(), disk: None }, &workers);
            }
            let front = state.active_tab_id();
            let tabs: Vec<_> = state.win().tabs.iter().map(|tab| tab.id).collect();
            state.apply(Action::ChooseTabs(tabs[1..].to_vec()), &workers);
            let frame = |state: &mut crate::state::AppState, events: Vec<egui::Event>| {
                let raw = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(900.0, 600.0))),
                    events,
                    ..Default::default()
                };
                let mut actions = Vec::new();
                let _ = crate::testing::frame(&ctx, raw, |ui| actions = crate::ui::render(state, ui));
                for action in actions {
                    state.apply(action, &workers);
                }
            };
            // On the text: the minimap is scrolled by, and nobody is in it.
            let at = Pos2::new(400.0, 300.0);
            for _ in 0..3 {
                frame(&mut state, vec![egui::Event::PointerMoved(at)]);
            }
            assert_eq!(state.win().chosen, tabs[1..], "not by passing over it");
            for pressed in [true, false] {
                frame(&mut state, vec![egui::Event::PointerButton { pos: at, button: which, pressed, modifiers: egui::Modifiers::NONE }]);
            }
            frame(&mut state, vec![]);
            assert!(state.win().chosen.is_empty(), "{which:?}");
            assert_eq!(state.active_tab_id(), front);
        }
    }

    /// One gap everywhere, whichever of the three columns are on: the air at
    /// the window's edge, between any two of them, and before the rule is the
    /// same number, and a column that is off takes its width and its gap away
    /// together rather than leaving a hole or doubling a gap.
    #[test]
    fn the_gutter_keeps_the_same_air_between_whatever_it_has() {
        let (gap, tail) = (6.0, 6.0);
        // Marks, numbers, arrows.
        let (starts, edge) = gutter_layout([11.0, 24.0, 10.0], gap, tail);
        assert_eq!(starts, [6.0, 23.0, 53.0]);
        assert_eq!(starts[1] - (starts[0] + 11.0), gap, "marks to numbers");
        assert_eq!(starts[2] - (starts[1] + 24.0), gap, "numbers to arrows");
        assert_eq!(edge - (starts[2] + 10.0), tail, "arrows to the rule");
        assert_eq!(edge, 69.0);

        // Each one off in turn: what is left keeps its gaps, and the gutter
        // loses exactly the column and the gap that went with it.
        let (starts, no_marks) = gutter_layout([0.0, 24.0, 10.0], gap, tail);
        assert_eq!(starts[1], gap, "the numbers move to the edge's own air");
        assert_eq!(no_marks, edge - 11.0 - gap);
        let (starts, no_arrows) = gutter_layout([11.0, 24.0, 0.0], gap, tail);
        assert_eq!(starts[1], 23.0, "nothing before them moved");
        assert_eq!(no_arrows, edge - 10.0 - gap);
        let (starts, no_numbers) = gutter_layout([11.0, 0.0, 10.0], gap, tail);
        assert_eq!(starts[2] - (starts[0] + 11.0), gap, "marks to arrows");
        assert_eq!(no_numbers, edge - 24.0 - gap);

        // Nothing in it at all is still a strip: the band that says which lines
        // the carets are on, with both ends' air and nothing between them.
        assert_eq!(gutter_layout([0.0, 0.0, 0.0], gap, tail).1, gap + tail);
    }

    /// A caret above the screen is still asked for its pair: the `{` is off
    /// the top and the `}` it answers is the thing being looked at. Bounded
    /// all the same — by the scan limit, and by how many carets off the edge
    /// are worth asking.
    #[test]
    fn a_caret_off_the_screen_still_marks_the_end_that_is_on_it() {
        let span = (1_000, 2_000);
        let limit = 500;
        let asked = |carets: &[Caret]| -> Vec<usize> {
            matching_carets(carets, span, limit).map(|c| c.cursor).collect()
        };

        // On screen, just off it, and further off than the scan could reach.
        let carets = vec![Caret::at(10), Caret::at(600), Caret::at(1_500), Caret::at(2_400)];
        assert_eq!(asked(&carets), vec![600, 1_500, 2_400]);

        // A caret dragging a selection says what it covers itself.
        let mut dragging = Caret::at(1_500);
        dragging.anchor = 1_400;
        assert!(asked(&[dragging]).is_empty());

        // A crowd off the top: the nearest few are asked, not all of them.
        let crowd: Vec<Caret> = (0..100).map(|i| Caret::at(600 + i * 2)).collect();
        assert_eq!(asked(&crowd).len(), MATCH_OFFSCREEN);
        // And they are the ones nearest the screen.
        assert_eq!(asked(&crowd)[0], 600 + (100 - MATCH_OFFSCREEN) * 2);
    }

    /// A character with no glyph takes the columns of the name it is drawn
    /// under, so everything measured in columns agrees with the screen — and it
    /// does so whether or not whitespace is being shown, because the layout of
    /// a line is not a preference.
    #[test]
    fn an_invisible_character_is_as_wide_as_its_name() {
        for whitespace in [false, true] {
            let Expanded { chars, cols, marks, .. } = expand("a\u{200e}b", 4, whitespace);
            // `a`, eight blanks where `<0x200e>` goes, `b`.
            assert_eq!(chars.len(), 10);
            assert_eq!(cols, vec![0, 1, 9, 10]);
            let named: Vec<_> = marks.iter().filter(|m| m.kind == MarkKind::Named).collect();
            assert_eq!(named.len(), 1);
            assert_eq!(named[0].col, 1);
            assert_eq!(named[0].text, "<0x200e>");
            // Nothing is drawn where the name will be: the two never overprint.
            assert!(chars[1..9].iter().all(|c| *c == ' '));
        }
        // A non-breaking space is one of these; an ordinary space is not.
        assert_eq!(named('\u{00a0}').as_deref(), Some("<0x00a0>"));
        assert_eq!(named(' '), None);
        assert_eq!(named('\t'), None);
        assert_eq!(named('é'), None);
    }

    /// Spaces and tabs are marked only when asked for, a run of spaces is one
    /// mark rather than one each, and none of it moves a column.
    #[test]
    fn whitespace_is_marked_on_request_and_costs_no_columns() {
        let Expanded { cols: plain, marks, .. } = expand("\tif   x", 4, false);
        assert!(marks.is_empty());
        let Expanded { cols: shown, marks, .. } = expand("\tif   x", 4, true);
        assert_eq!(plain, shown);
        let text: Vec<&str> = marks.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(text, ["\u{2192}", "\u{00b7}\u{00b7}\u{00b7}"]);
        // The arrow sits at the tab's own column, the dots where the run starts.
        assert_eq!(marks[0].col, 0);
        assert_eq!(marks[1].col, 6);
    }

    /// A blank line takes the level of the block it sits in, so a guide is not
    /// broken by every empty line in a function — and it is found among the
    /// lines on screen, never by walking the document.
    #[test]
    fn a_blank_line_borrows_the_indentation_around_it() {
        let mut layout = Layout { lines: Vec::new(), rows: Vec::new(), ends: false };
        for (line, text) in ["a", "    b", "", "        c", "", "d"].iter().enumerate() {
            let Expanded { chars, cols, marks, clusters } = expand(text, 4, false);
            layout.lines.push(LineLayout {
                line,
                start: line * 20,
                end: line * 20 + text.len(),
                chars,
                cols,
                marks,
                clusters,
                folded: None,
                indent: None,
                hang: 0,
            });
        }
        // The blank between 4 and 8 takes the narrower of the two; the one
        // between 8 and 0 takes nothing, because the block ended there.
        assert_eq!(indents(&layout), vec![0, 4, 4, 8, 0, 0]);
    }

    // ---- folding, through the layout ------------------------------------
    //
    // The row walk is the one piece of folding every other piece inverts: the
    // paint pass, the caret, and every hit test read the layout it produces, so
    // a fold it gets wrong is a click that lands on the wrong character rather
    // than a fold in the wrong place. These build a real `Document` and real
    // `Folds` rather than the hand-made `flat_layout` above, because the walk
    // itself is what is under test.

    /// Ten lines, with a block at 1..=3 and another at 6..=7.
    fn folded_doc() -> crate::state::document::Document {
        crate::state::document::Document::new(
            None,
            ropey::Rope::from_str(
                "zero\nfn a() {\n    one\n    two\n}\nfive\nfn b() {\n    seven\n}\nnine\n",
            ),
        )
    }

    fn folded_at(doc: &crate::state::document::Document, heads: &[usize]) -> Folds {
        let mut folds = Folds::default();
        folds.set_heads(&doc.text, doc.version, 4, heads);
        folds
    }

    /// The walk lays out the head and resumes past the block: the rows are the
    /// rows on screen, and nothing hidden is read at all.
    #[test]
    fn the_layout_steps_over_a_folded_block() {
        let doc = folded_doc();
        let folds = folded_at(&doc, &[1]);
        assert_eq!(folds.visible_lines(doc.len_lines()), doc.len_lines() - 2);

        let layout = Layout::visible(&doc, &folds, 4, 0, 0, 6, None, f32::INFINITY, false);
        let lines: Vec<usize> = layout
            .rows
            .iter()
            .map(|row| layout.lines[row.line].line)
            .collect();
        assert_eq!(lines, vec![0, 1, 4, 5, 6, 7], "2 and 3 are inside the fold");
        // The head knows what it is hiding — the arrow and the mark in the text
        // are both drawn from this.
        assert_eq!(layout.lines[1].folded, Some(3));
        assert_eq!(layout.lines[0].folded, None);
    }

    /// Two folds, and a first row that is itself past one of them: the walk
    /// starts at the line the scroll names and skips what it meets.
    #[test]
    fn the_layout_starts_where_the_scroll_points_and_skips_from_there() {
        let doc = folded_doc();
        let folds = folded_at(&doc, &[1, 6]);
        // Rows 0..5 are lines 0, 1, 4, 5, 6, 8.
        assert_eq!(folds.to_doc(2), 4);
        assert_eq!(folds.to_doc(5), 8);
        assert_eq!(folds.to_visible(3), 1, "hidden lines draw at their head");

        let layout = Layout::visible(&doc, &folds, 4, folds.to_doc(2), 0, 4, None, f32::INFINITY, false);
        let lines: Vec<usize> = layout
            .rows
            .iter()
            .map(|row| layout.lines[row.line].line)
            .collect();
        assert_eq!(lines, vec![4, 5, 6, 8]);
        assert_eq!(layout.lines[2].folded, Some(7));
    }

    /// And the inverse holds: a click on a row below a fold lands on the
    /// character that was painted there, not on the one the line number would
    /// have put there.
    #[test]
    fn clicks_below_a_fold_land_on_the_line_that_was_painted() {
        let doc = folded_doc();
        let folds = folded_at(&doc, &[1]);
        let m = metrics(0, 0.0);
        let layout = Layout::visible(&doc, &folds, 4, 0, 0, 8, None, f32::INFINITY, false);

        // Third row down is line 4 — the `}` that closed the folded block.
        let y = m.rect.top() + m.row_h * 2.5;
        assert_eq!(layout.line_at(&m, Pos2::new(m.text_x0 + 1.0, y)), 4);
        assert_eq!(
            layout.char_at(&m, Pos2::new(m.text_x0 + 0.1, y)),
            doc.line_range(4).0
        );
        // And the row after it is "five", not line 5's neighbour by number.
        let y = m.rect.top() + m.row_h * 3.5;
        assert_eq!(layout.line_at(&m, Pos2::new(m.text_x0 + 1.0, y)), 5);
        assert_eq!(
            layout.char_at(&m, Pos2::new(m.text_x0 + 2.0 * m.char_w, y)),
            doc.line_range(5).0 + 2
        );
    }

    /// The caret is placed by the same layout, so a caret on a line below a
    /// fold is drawn on the row that line is actually on.
    #[test]
    fn a_caret_below_a_fold_is_drawn_on_its_row() {
        let doc = folded_doc();
        let folds = folded_at(&doc, &[1]);
        let m = metrics(0, 0.0);
        let layout = Layout::visible(&doc, &folds, 4, 0, 0, 8, None, f32::INFINITY, false);
        let at = doc.line_range(5).0 + 1;
        let (row, x) = layout.caret(&m, at).expect("on screen");
        assert_eq!(row, 3, "two lines hidden above it");
        assert_eq!(x, m.text_x0 + m.char_w);
        // A caret inside the fold is not on any row: nothing draws it, which is
        // why `sync_folds` opens the fold rather than leaving it there.
        assert_eq!(layout.caret(&m, doc.line_range(2).0 + 1), None);
    }

    /// Where scrolling stops counts rows, so a fold brings the end of the file
    /// closer — otherwise the last screenful would be blank.
    #[test]
    fn a_fold_brings_the_end_of_the_file_closer() {
        let doc = folded_doc();
        let none = Folds::default();
        // Eleven lines (the trailing newline makes a last empty one), three
        // rows of window: the third from the end is as far as it goes.
        assert_eq!(tail_line(&doc, &none, 4, None, 3), doc.len_lines() - 3);
        let folds = folded_at(&doc, &[1, 6]);
        assert_eq!(
            tail_line(&doc, &folds, 4, None, 3),
            folds.visible_lines(doc.len_lines()) - 3,
            "in rows, which is what a scroll offset counts in"
        );
    }

    fn metrics(first_line: usize, frac: f32) -> Metrics {
        Metrics {
            row_h: 20.0,
            char_w: 8.0,
            rect: Rect::from_min_size(Pos2::new(0.0, 100.0), Vec2::new(800.0, 400.0)),
            lead: 0.0,
            top: 100.0,
            text_x0: 40.0,
            first_line,
            frac,
            map_row: 3.0,
            scrollbar: 9.0,
        }
    }

    /// Where scrolling stops is measured in rows, not lines: with wrap on, a
    /// window's worth of *lines* from the end leaves the end of the file below
    /// the bottom edge — the last line nobody could reach.
    #[test]
    fn scrolling_stops_where_the_last_row_lands_at_the_bottom() {
        let doc = crate::state::document::Document::new(
            None,
            ropey::Rope::from_str("aaaa\nbbbb\ncccc\ndddd\neeee"),
        );
        // Unwrapped: five one-row lines, three of them fit, so the third from
        // the end is as far as it goes.
        let none = Folds::default();
        assert_eq!(tail_line(&doc, &none, 4, None, 3), 2);
        // Wrapped at two columns every line is two rows, so three rows of the
        // tail is the last line and the second row of the one before it.
        assert_eq!(tail_line(&doc, &none, 4, Some(2), 3), 3);
        assert_eq!(tail_row(&doc, &none, 4, 2, 3, 3.0), 1);
        // A window taller than the whole document does not scroll at all.
        assert_eq!(tail_line(&doc, &none, 4, Some(2), 40), 0);
        // And a single line taller than the window is still reachable.
        let long = crate::state::document::Document::new(None, ropey::Rope::from_str("x".repeat(200).as_str()));
        assert_eq!(tail_line(&long, &none, 4, Some(10), 3), 0);
        // A line taller than the window above a short last one is where the
        // tail starts, part way in — not the last line alone at the top.
        let minified = crate::state::document::Document::new(None, ropey::Rope::from_str(&format!("{}\n", "x".repeat(200))));
        assert_eq!(tail_line(&minified, &none, 4, Some(10), 3), 0);
        assert_eq!(tail_row(&minified, &none, 4, 10, 3, 0.0), 18);
    }

    /// The rail measures a wrapped view in lines and the fraction of one, so a
    /// line twenty rows long is twenty places to be rather than one: a file
    /// that is one long line is still somewhere the minimap can scroll.
    #[test]
    fn the_rail_moves_through_a_wrapped_line() {
        let none = Folds::default();
        let long = crate::state::document::Document::new(None, ropey::Rope::from_str("x".repeat(200).as_str()));
        // Two hundred columns at ten is twenty rows.
        assert_eq!(line_position(&long, &none, 4, Some(10), (0.0, 5)), 0.25);
        assert_eq!(at_line_position(&long, &none, 4, Some(10), 0.25), (0.0, 5));
        // Three rows of window show three twentieths of it.
        assert!((lines_shown(&long, &none, 4, Some(10), (0.0, 5), 3.0) - 0.15).abs() < 1e-6);
        // And the furthest the rail goes is the row that puts its end at the
        // bottom of the window, not the top of the line.
        let row = tail_row(&long, &none, 4, 10, 3, 0.0);
        assert_eq!(row, 17);
        assert_eq!(line_position(&long, &none, 4, Some(10), (0.0, row)), 0.85);
        // Unwrapped, a position is the scroll it always was.
        assert_eq!(line_position(&long, &none, 4, None, (3.5, 0)), 3.5);
        assert_eq!(at_line_position(&long, &none, 4, None, 3.5), (3.5, 0));
    }

    /// With wrap on the minimap draws the rows the screen shows, not one per
    /// line: a file that is one long line is a map as tall as its rows, and the
    /// thumb slides down it as the view scrolls through them.
    #[test]
    fn the_minimap_draws_wrapped_rows() {
        let m = metrics(0, 0.0);
        let none = Folds::default();
        let screen = m.rect.height() / m.row_h;
        let cap = (m.rect.height() / m.map_row) as usize;
        let layout = |doc: &crate::state::document::Document, here: (f64, usize)| {
            let at = line_position(doc, &none, 4, Some(10), here);
            let tail = line_position(doc, &none, 4, Some(10), (0.0, tail_row(doc, &none, 4, 10, screen as usize, 0.0)));
            let scale = Scale::lines(at, screen, tail, tail).wrapped(doc, &none, 4, 10, cap);
            let mut rail = Rail::layout(&m, scale, 1, Some(120.0), 0.0).unwrap();
            rail.window = map_window(&rail, doc, &none, 4, Some(10), here, &mut MapMemory::default());
            rail
        };

        // A hundred rows fit in the strip: counted, so the map is still and the
        // thumb moves over it a row at a time.
        let short = crate::state::document::Document::new(None, ropey::Rope::from_str("x".repeat(1000).as_str()));
        let rail = layout(&short, (0.0, 30));
        assert_eq!(rail.window.rows.len(), 100);
        assert_eq!(rail.window.top, rail.rect.top());
        assert_eq!(rail.thumb.top(), rail.rect.top() + 30.0 * rail.row);
        // Pressing row 50 centres it.
        let target = rail.to_position(rail.jump_to(rail.rect.top() + 50.5 * rail.row));
        assert!((target * 100.0 - (50.5 - screen * 0.5)).abs() < 0.01, "{target}");

        // Five hundred do not: the map slides, and the row under the top of
        // the thumb is still the row at the top of the screen.
        let long = crate::state::document::Document::new(None, ropey::Rope::from_str("x".repeat(5000).as_str()));
        let rail = layout(&long, (0.0, 250));
        assert!(rail.thumb.top() > rail.rect.top() && rail.thumb.bottom() < rail.rect.bottom());
        let under = ((rail.thumb.top() - rail.window.top) / rail.row).round() as usize;
        assert_eq!(rail.window.rows[under].row, 250);
        assert!(rail.window.top <= rail.rect.top());
        assert!(rail.window.top + rail.window.rows.len() as f32 * rail.row >= rail.rect.bottom());
    }

    /// Too many rows to count, a line still weighs its rows on the map: two
    /// short lines ahead of a minified one are two rows of travel, not two
    /// thirds of the strip, so scrolling down never leaves the map's top blank
    /// and the map never moves against the scroll.
    #[test]
    fn a_minified_line_weighs_its_rows_on_the_map() {
        let m = metrics(0, 0.0);
        let none = Folds::default();
        let doc = crate::state::document::Document::new(None, ropey::Rope::from_str(&format!("a\nb\n{}\n", "x ".repeat(5000))));
        let screen = m.rect.height() / m.row_h;
        let cap = (m.rect.height() / m.map_row) as usize;
        let tail = line_position(&doc, &none, 4, Some(10), (2.0, tail_row(&doc, &none, 4, 10, screen as usize, 2.0)));
        let unit = Scale::lines(0.0, screen, tail, tail).wrapped(&doc, &none, 4, 10, cap).unit;
        assert!(!unit.counted());
        for position in [0.0, 0.5, 1.0, 2.0, 2.25, 2.9] {
            assert!((unit.to_position(unit.of_position(position)) - position).abs() < 1e-3, "{position}");
        }
        assert!((unit.of_position(2.0) - unit.of_position(0.0) - 2.4).abs() < 0.01);
        let mut here = (0.0f64, 0usize);
        let mut last: Option<(usize, usize, f32)> = None;
        loop {
            let at = line_position(&doc, &none, 4, Some(10), here);
            let scale = Scale::lines(at, screen, tail, tail).wrapped(&doc, &none, 4, 10, cap);
            let mut rail = Rail::layout(&m, scale, 4, Some(120.0), 0.0).unwrap();
            rail.window = map_window(&rail, &doc, &none, 4, Some(10), here, &mut MapMemory::default());
            assert!(rail.window.top <= rail.rect.top() + 0.01, "{here:?}: blank above the map");
            // Last frame's top row, where it is drawn now: never lower.
            if let Some((line, row, y)) = last
                && let Some(i) = rail.window.rows.iter().position(|r| (r.line, r.row) == (line, row)) {
                    assert!(rail.window.top + i as f32 * rail.row <= y + 0.01, "{here:?}: the map moved down");
                }
            let first = &rail.window.rows[0];
            last = Some((first.line, first.row, rail.window.top));
            let next = step_rows(&doc, &none, 4, Some(10), here, 1.0);
            if line_position(&doc, &none, 4, Some(10), next) > tail || next == here {
                break;
            }
            here = next;
        }
    }

    /// The end of a wrapped file is a line and a row of it: a smooth scroll
    /// part way into that line is short of the end, not past it.
    #[test]
    fn a_scroll_is_clamped_as_a_line_and_a_row() {
        assert_eq!(clamp_scroll((2.3, 0), (2.0, 18)), (2.3, 0));
        assert_eq!(clamp_scroll((2.0, 17), (2.0, 18)), (2.0, 17));
        assert_eq!(clamp_scroll((2.5, 18), (2.0, 18)), (2.0, 18));
        assert_eq!(clamp_scroll((2.0, 19), (2.0, 18)), (2.0, 18));
        assert_eq!(clamp_scroll((3.0, 0), (2.0, 18)), (2.0, 18));
        // Unwrapped, the last line is as far as it goes.
        assert_eq!(clamp_scroll((40.5, 0), (40.0, 0)), (40.0, 0));
    }

    /// A short line of plain text is one row whatever the layout would say,
    /// and the shortcut never says one row where the layout would say two.
    #[test]
    fn a_line_that_plainly_fits_is_one_row_and_only_then() {
        for (text, width) in [("let x = 1;", 10), ("\tx", 5), ("\tx", 4), ("caf\u{e9} au lait", 8), ("a b c d e", 4)] {
            let doc = crate::state::document::Document::new(None, ropey::Rope::from_str(text));
            let raw = text.to_string();
            let laid_out = wrap_rows(&raw, &expand(&raw, 4, false).cols, raw.chars().count(), width, 0);
            assert_eq!(*wrap_ranges(&doc, 4, width, 0), laid_out[..], "{text:?} at {width}");
        }
    }

    /// The map's texture puts each character one texel across, a tab to its
    /// stop and a blank left blank, with each row's last pixel left empty —
    /// and its key moves with the text, so an edit is never shown late.
    #[test]
    fn the_minimap_image_is_the_text_and_follows_it() {
        let none = Folds::default();
        let mut doc = crate::state::document::Document::new(None, ropey::Rope::from_str("ab c\n\tx\n"));
        let rows = |doc: &crate::state::document::Document| -> Vec<MapRow> {
            (0..2)
                .map(|line| {
                    let (start, end) = doc.line_range(line);
                    let text = text_hash(doc.text.slice(start..end));
                    MapRow { line, row: 0, of: 1, range: (0, end - start), start, text }
                })
                .collect()
        };
        let grid = MapGrid { cols: 8, row_px: 2.0, ink_px: 1.0 };
        let text = Color32::WHITE;
        let ink = text.gamma_multiply(MAP_DIM);
        let no_spans = |_: usize| -> &[crate::syntax::Span] { &[] };
        let draw = |doc: &crate::state::document::Document, rows: &[MapRow], last: Option<&MapTexels>| {
            let keys = map_keys(&none, rows, &no_spans, None, text, 4, &grid);
            let texels = MapTexels::build(&keys, 8, last, |i, out| {
                map_row_texels(doc, &none, &rows[i], &no_spans, None, text, 4, out)
            });
            (keys, texels)
        };
        let (before, texels) = draw(&doc, &rows(&doc), None);
        let image = texels.image(&grid, 4);
        let row = |y: usize| image.pixels()[y * 8..(y + 1) * 8].to_vec();
        let t = Color32::TRANSPARENT;
        assert_eq!(row(0), [ink, ink, t, ink, t, t, t, t]);
        assert_eq!(row(1), [t; 8], "the gap between rows");
        assert_eq!(row(2), [t, t, t, t, ink, t, t, t], "a tab goes to its stop");

        // Scrolled by a row: the row still shown is the same key, and its
        // texels are the ones drawn for it, wherever it now sits.
        let (down, moved) = draw(&doc, &rows(&doc)[1..], Some(&texels));
        assert_eq!(down.rows[0], before.rows[1]);
        assert_eq!(moved.texels[..8], texels.texels[8..16]);

        assert_eq!(before.whole, draw(&doc, &rows(&doc), None).0.whole);
        doc.text.insert(0, "z");
        doc.version += 1;
        let (after, redrawn) = draw(&doc, &rows(&doc), Some(&texels));
        assert_ne!(before.whole, after.whole);
        assert_eq!(redrawn.texels[..8], [ink, ink, ink, t, ink, t, t, t], "an edit is drawn, not copied");
    }

    /// The fold arrow read off the screen's own lines says what asking the
    /// rope says, wherever the screen starts and however many rows it has —
    /// including the last rows, where the answer lies below what was laid out.
    #[test]
    fn the_layouts_fold_arrow_agrees_with_the_rope() {
        let text = "fn a() {\n\n\n    one\n}\nx\n\tif y {\n\t\tz\n\n\n\n\n\n\t\tw\n\t}\n  \nend";
        let doc = crate::state::document::Document::new(None, ropey::Rope::from_str(text));
        let mut folded = Folds::default();
        folded.fold(&doc.text, doc.version, 6, 14);
        // What is after a fold is under its head on the screen, and heads nothing for that.
        for (folds, first) in [Folds::default(), folded].iter().flat_map(|folds| (0..doc.len_lines()).map(move |first| (folds, first))) {
            for rows in 1..8 {
                let layout = Layout::visible(&doc, folds, 4, first, 0, rows, None, f32::INFINITY, false);
                for (index, entry) in layout.lines.iter().enumerate() {
                    assert_eq!(
                        layout.foldable(index, &doc.text, 4),
                        crate::state::fold::foldable(&doc.text, 4, entry.line),
                        "line {} from {first}, {rows} rows",
                        entry.line
                    );
                }
            }
        }
    }

    /// The end a view stops at is the one measured, kept or not: over edits,
    /// widths, folds and heights.
    #[test]
    fn the_end_kept_is_the_end_measured() {
        let mut doc = crate::state::document::Document::new(None, ropey::Rope::from_str(&"word word word\n\tshort\n".repeat(30)));
        let mut folded = Folds::default();
        folded.fold(&doc.text, doc.version, 50, 58);
        assert!(!folded.is_empty());
        for round in 0..4 {
            for folds in [&Folds::default(), &folded] {
                for (wrap, rows) in [(None, 5), (Some(6), 5), (Some(6), 9), (Some(11), 5), (Some(6), 5)] {
                    let line = tail_line(&doc, folds, 4, wrap, rows) as f64;
                    let row = wrap.map_or(0, |width| tail_row(&doc, folds, 4, width, rows, line));
                    let measured = (line, line_position(&doc, folds, 4, wrap, (line, row)));
                    assert_eq!(tail(&doc, folds, 4, wrap, rows), measured, "{wrap:?} {rows} in round {round}");
                }
            }
            let end = doc.len_chars();
            doc.apply_edit(&crate::state::document::Edit { start: end, removed: String::new(), inserted: "and one long line more\n".into() });
            folded.sync(&doc.text, doc.version);
        }
    }

    /// A minimap row is keyed by its own line's text: an edit to another line
    /// leaves it alone, so a keystroke redraws the rows it touched and no
    /// others — and an edit to it does move it.
    #[test]
    fn a_map_row_key_follows_its_own_line() {
        let none = Folds::default();
        let hashes = |doc: &crate::state::document::Document| -> Vec<u64> {
            let mut walk = LineWalk::new(&doc.text, true);
            let mut memory = MapMemory::default();
            let mut ranges = Vec::new();
            (0..3).map(|line| rows_of_line(doc, &none, 4, None, line, &mut walk, &mut memory, &mut ranges).1).collect()
        };
        let mut doc = crate::state::document::Document::new(None, ropey::Rope::from_str("one\ntwo\nthree\n"));
        let before = hashes(&doc);
        let at = doc.line_range(1).1;
        doc.text.insert(at, "!");
        doc.version += 1;
        let after = hashes(&doc);
        assert_eq!(before[0], after[0]);
        assert_ne!(before[1], after[1]);
        assert_eq!(before[2], after[2]);
    }

    /// A wrapped view scrolls by the row, not by the line: three rows into a
    /// document of two-row lines is the second row of the second line, and the
    /// walk back arrives where it started.
    #[test]
    fn a_wrapped_scroll_counts_rows_and_lands_inside_a_line() {
        let doc = crate::state::document::Document::new(
            None,
            ropey::Rope::from_str("aaaa
bbbb
cccc
dddd
eeee"),
        );
        let none = Folds::default();
        let wrap = Some(2);
        // Every line is two rows at this width. Three rows down from the top
        // is the line after next, one row into it.
        assert_eq!(step_rows(&doc, &none, 4, wrap, (0.0, 0), 3.0), (1.0, 1));
        // And back up again, to exactly where it started.
        assert_eq!(step_rows(&doc, &none, 4, wrap, (1.0, 1), -3.0), (0.0, 0));
        // The top of the file is as far up as it goes, whatever is asked for.
        assert_eq!(step_rows(&doc, &none, 4, wrap, (1.0, 1), -30.0), (0.0, 0));
        // And the last row of the last line is as far down: how much further
        // it may go than that is the clamp's, not this walk's.
        assert_eq!(step_rows(&doc, &none, 4, wrap, (0.0, 0), 30.0), (4.0, 1));
        // Without wrapping a line is a row, and this is addition — a view that
        // does not wrap is never inside a line.
        assert_eq!(step_rows(&doc, &none, 4, None, (0.0, 0), 3.0), (3.0, 0));
        // A fraction is a distance and rides along: two rows and a half is the
        // second line's first row, half a row above the top edge — which is
        // where the fraction lives, beside the line, exactly as it does
        // without wrapping.
        assert_eq!(step_rows(&doc, &none, 4, wrap, (0.0, 0), 2.5), (1.5, 0));
        // And another half of a row from there is into the next row of that
        // same line.
        assert_eq!(step_rows(&doc, &none, 4, wrap, (1.5, 0), 0.5), (1.0, 1));
    }

    /// The rows above the top edge are the ones nobody can see: the layout
    /// starts at the row the view is parked on, not at the top of its line.
    #[test]
    fn a_wrapped_layout_starts_at_the_row_the_view_is_on() {
        let doc = crate::state::document::Document::new(
            None,
            ropey::Rope::from_str("aaaa
bbbb
cccc"),
        );
        let none = Folds::default();
        let layout = Layout::visible(&doc, &none, 4, 0, 1, 3, Some(2), f32::INFINITY, false);
        // Two rows a line, one of them skipped: the first row on screen is the
        // second half of the first line.
        assert_eq!(layout.rows[0].range, (2, 4));
        assert_eq!(layout.lines[layout.rows[0].line].line, 0);
        assert_eq!(layout.rows.len(), 3, "the window is still filled");
        // A skip past the end of the line — the line was edited shorter since
        // the scroll was taken — shows its last row rather than nothing.
        let layout = Layout::visible(&doc, &none, 4, 0, 9, 3, Some(2), f32::INFINITY, false);
        assert_eq!(layout.rows[0].range, (2, 4));
    }

    /// A layout of plain one-row lines, which is what an unwrapped document
    /// produces — enough to test the geometry without a `Document`.
    fn flat_layout(first_line: usize, count: usize) -> Layout {
        let mut layout = Layout {
            lines: Vec::new(),
            rows: Vec::new(),
            ends: false,
        };
        for i in 0..count {
            layout.lines.push(LineLayout {
                line: first_line + i,
                start: i * 10,
                end: i * 10 + 4,
                chars: "abcd".chars().collect(),
                cols: vec![0, 1, 2, 3, 4],
                marks: Vec::new(),
                clusters: Vec::new(),
                folded: None,
                indent: None,
                hang: 0,
            });
            layout.rows.push(VisualRow {
                line: i,
                range: (0, 4),
            });
        }
        layout
    }

    /// Hit testing must invert the row placement exactly, at any scroll
    /// offset: click the pixels a line was painted on, get that line back.
    #[test]
    fn clicks_land_on_the_line_that_was_painted_there() {
        for (first_line, frac) in [(0usize, 0.0f32), (0, 0.5), (12, 0.25), (12, 0.9)] {
            let m = metrics(first_line, frac);
            let layout = flat_layout(first_line, 40);
            for line in first_line..first_line + 10 {
                let top = m.rect.top() + (line - first_line) as f32 * m.row_h - frac * m.row_h;
                if top < m.rect.top() {
                    continue; // partly scrolled off the top
                }
                for offset in [0.1f32, 0.5, 0.9] {
                    let pos = Pos2::new(200.0, top + offset * m.row_h);
                    assert_eq!(
                        layout.line_at(&m, pos),
                        line,
                        "first_line {first_line}, frac {frac}, offset {offset}"
                    );
                }
            }
        }
    }

    /// Wrapping breaks after a space when it can, cuts a too-long word when it
    /// cannot, and always covers the whole line exactly once.
    #[test]
    fn wrapping_breaks_on_words_and_loses_nothing() {
        let check = |text: &str, width: usize| -> Vec<String> {
            let chars: Vec<char> = text.chars().collect();
            let cols = expand(text, 4, false).cols;
            let rows = wrap_rows(text, &cols, chars.len(), width, 0);
            // Contiguous, in order, covering the line.
            assert_eq!(rows.first().unwrap().0, 0);
            assert_eq!(rows.last().unwrap().1, chars.len());
            for pair in rows.windows(2) {
                assert_eq!(pair[0].1, pair[1].0);
            }
            rows.iter()
                .map(|(s, e)| chars[*s..*e].iter().collect())
                .collect()
        };

        assert_eq!(check("the quick brown fox", 10), ["the quick ", "brown fox"]);
        assert_eq!(check("short", 10), ["short"]);
        // No break opportunity: cut rather than overflow the window.
        assert_eq!(check("aaaaaaaaaaaa", 5), ["aaaaa", "aaaaa", "aa"]);
        // Every row fits, but for the space it was broken after.
        for row in check("some reasonably long line of prose here", 12) {
            assert!(row.trim_end().chars().count() <= 12 && row.chars().count() <= 13, "{row:?}");
        }
    }

    #[test]
    fn wrapping_fills_the_row_and_keeps_marks_with_their_words() {
        let check = |text: &str, width: usize| -> Vec<String> {
            let chars: Vec<char> = text.chars().collect();
            let rows = wrap_rows(text, &expand(text, 4, false).cols, chars.len(), width, 0);
            rows.iter().map(|(s, e)| chars[*s..*e].iter().collect()).collect()
        };
        // A word that just fits stays, and the space after it takes no room.
        assert_eq!(check("ripe pears here", 10), ["ripe pears ", "here"]);
        assert_eq!(check("ripe pears  here", 10), ["ripe pears ", " here"]);
        // Between ideographs is as good a place as after a space.
        assert_eq!(check("my 梨と李と桃 jam", 8), ["my 梨と", "李と桃 ", "jam"]);
        assert_eq!(check("梨pears李", 7), ["梨pears", "李"]);
        // Not before what closes or ends, nor after what opens.
        assert_eq!(check("梨と李。桃", 6), ["梨と", "李。桃"]);
        assert_eq!(check("梨と「李」", 6), ["梨と", "「李」"]);
        // Korean has its own spaces.
        assert_eq!(check("배와 사과나무", 10), ["배와 ", "사과나무"]);
        // Brackets and quotes go with the word they are around.
        assert_eq!(check("some (ripe) \"pears\"", 9), ["some ", "(ripe) ", "\"pears\""]);
    }

    /// A wrapped line still hit-tests to the character that was painted: the
    /// second row starts where the first one stopped, not at the line's start.
    #[test]
    fn clicks_on_a_wrapped_row_land_in_the_right_half() {
        let m = metrics(0, 0.0);
        let text = "the quick brown fox";
        let Expanded { chars, cols, .. } = expand(text, 4, false);
        let rows = wrap_rows(text, &cols, chars.len(), 10, 0);
        let layout = Layout {
            lines: vec![LineLayout {
                line: 0,
                start: 100,
                end: 100 + chars.len(),
                chars,
                cols,
                marks: Vec::new(),
                clusters: Vec::new(),
                folded: None,
                indent: None,
                hang: 0,
            }],
            rows: rows
                .into_iter()
                .map(|range| VisualRow { line: 0, range })
                .collect(),
            ends: false,
        };
        assert_eq!(layout.rows.len(), 2);

        // First character of the second row: "brown fox" starts at offset 10.
        let y = m.rect.top() + m.row_h * 1.5;
        let pos = Pos2::new(m.text_x0 + 0.1, y);
        assert_eq!(layout.char_at(&m, pos), 110);
        // Three characters into it.
        let pos = Pos2::new(m.text_x0 + 3.0 * m.char_w, y);
        assert_eq!(layout.char_at(&m, pos), 113);
        // Past the end of the row clamps to the row, not to the line.
        let pos = Pos2::new(m.text_x0 + 400.0, y);
        assert_eq!(layout.char_at(&m, pos), 100 + 19);
    }

    /// A line under a range of many lines leaves their indentation alone, but
    /// for the line it starts on, where it starts where it was said to.
    #[test]
    fn an_underline_going_on_starts_at_the_text() {
        let line = |start: usize, text: &str| {
            let Expanded { chars, cols, .. } = expand(text, 4, false);
            LineLayout { line: 0, start, end: start + text.len(), chars, cols, marks: Vec::new(), clusters: Vec::new(), folded: None, indent: None, hang: 0 }
        };
        assert_eq!(line(10, "\t  ab").underlined_from(4), 13);
        assert_eq!(line(10, "\t  ab").underlined_from(11), 11);
        assert_eq!(line(10, "\t").underlined_from(4), 11);
    }

    /// A hover is a containment test, not a nearest-boundary one: the blank
    /// beyond the last word of a line is not that word, which is what made a
    /// report about it open with the pointer nowhere near it.
    #[test]
    fn nothing_is_under_the_pointer_past_the_end_of_a_line() {
        let m = metrics(0, 0.0);
        let text = "the quick brown fox";
        let Expanded { chars, cols, .. } = expand(text, 4, false);
        let n = chars.len();
        let layout = Layout {
            lines: vec![LineLayout {
                line: 0,
                start: 100,
                end: 100 + n,
                chars,
                cols,
                marks: Vec::new(),
                clusters: Vec::new(),
                folded: None,
                indent: None,
                hang: 0,
            }],
            rows: vec![VisualRow { line: 0, range: (0, n) }],
            ends: false,
        };
        let y = m.rect.top() + m.row_h * 0.5;
        // Over the first character, and over the last one.
        assert_eq!(layout.char_under(&m, Pos2::new(m.text_x0 + 0.1, y)), Some(100));
        let last = m.text_x0 + (n as f32 - 0.5) * m.char_w;
        assert_eq!(layout.char_under(&m, Pos2::new(last, y)), Some(100 + n - 1));
        // One cell past it, and far out in the margin: nothing.
        let past = m.text_x0 + n as f32 * m.char_w + 0.1;
        assert_eq!(layout.char_under(&m, Pos2::new(past, y)), None);
        assert_eq!(layout.char_under(&m, Pos2::new(m.text_x0 + 400.0, y)), None);
        // And below the last row.
        let below = m.rect.top() + m.row_h * 1.5;
        assert_eq!(layout.char_under(&m, Pos2::new(m.text_x0 + 0.1, below)), None);
    }

    /// Grabbing the thumb must not move the view: the scroll position the drag
    /// resolves to at the thumb's own top edge is the one it is already at.
    /// Both rails, at any length, or the view jumps the moment you touch it.
    #[test]
    fn dragging_the_rail_lands_where_the_thumb_already_is() {
        let m = metrics(0, 0.0);
        let rows = m.rect.height() / m.row_h;
        // With and without room to scroll past the last line: past the end the
        // thumb and the map part company, and the drag has to follow the thumb.
        for past_end in [false, true] {
            for minimap in [None, Some(120.0)] {
                for line_count in [50usize, 5_000, 200_000] {
                    let content = (line_count as f32 - rows).max(0.0);
                    let max_scroll = if past_end {
                        (line_count - 1) as f32
                    } else {
                        content
                    };
                    for scroll in [0.0, 17.0, content, max_scroll] {
                        let mut view = EditorView::new(DocId::default());
                        view.scroll_y = scroll as f64;
                        let rail =
                            Rail::layout(&m, Scale::lines(view.scroll_y, m.rect.height() / m.row_h, max_scroll as f64, content as f64), line_count, minimap, 0.0)
                                .unwrap();
                        let back = rail.scroll_at(rail.thumb.top());
                        assert!(
                            (back - scroll).abs() <= 1.0,
                            "past_end {past_end}, minimap {minimap:?}, {line_count} lines, scroll {scroll} -> {back}"
                        );
                    }
                }
            }
        }
    }

    /// What a copy in the text leaves on the clipboard — the leg of cut/copy/
    /// paste that starts and ends in the editor, which is the one nobody thinks
    /// to check because it is the one everybody uses.
    ///
    /// Every caret, not the primary: a multi-caret copy that took one selection
    /// would quietly copy a document nobody is looking at.
    #[test]
    fn a_copy_in_the_text_takes_every_caret_along() {
        use crate::state::tab::Caret;
        let doc = crate::state::document::Document::new(
            None,
            ropey::Rope::from_str("one\ntwo\nthree"),
        );
        let mut view = EditorView::new(DocId::default());

        // Selections: one line per caret, in document order.
        view.set_carets(vec![
            Caret { cursor: 3, anchor: 0, goal_col: None, primary: true },
            Caret { cursor: 7, anchor: 4, goal_col: None, primary: false },
        ]);
        assert_eq!(copied_selection(&view, &doc).text(), "one\ntwo");

        // Nothing selected is not nothing to copy: it is the line the caret is
        // on, terminator included — so pasting it back puts a line back.
        view.set_carets(vec![Caret { cursor: 5, anchor: 5, goal_col: None, primary: true }]);
        assert_eq!(copied_selection(&view, &doc).text(), "");
        assert_eq!(copied_lines(&view, &doc).text(), "two\n");

        // Folded, the line is all it hides: a cut takes that much away.
        view.folds.fold(&doc.text, doc.version, 1, 2);
        assert_eq!(copied_lines(&view, &doc).text(), "two\nthree\n");
        view.folds = Default::default();

        // Two carets on one line are one line, not two copies of it…
        view.set_carets(vec![
            Caret { cursor: 4, anchor: 4, goal_col: None, primary: true },
            Caret { cursor: 6, anchor: 6, goal_col: None, primary: false },
        ]);
        assert_eq!(copied_lines(&view, &doc).text(), "two\n");

        // …and two carets on two lines are both, in the order they are read.
        view.set_carets(vec![
            Caret { cursor: 1, anchor: 1, goal_col: None, primary: true },
            Caret { cursor: 10, anchor: 10, goal_col: None, primary: false },
        ]);
        assert_eq!(copied_lines(&view, &doc).text(), "one\nthree\n");
    }

    /// The bar and the minimap are two strips side by side, not two drawn on
    /// top of each other: the bar keeps the window's edge, the map ends where
    /// the bar starts, and each answers for its own column — a press on the bar
    /// is never also a press on the map, which would leave two thumbs following
    /// one pointer.
    #[test]
    fn the_bar_beside_the_minimap_has_a_column_of_its_own() {
        let m = metrics(0, 0.0);
        let view = EditorView::new(DocId::default());
        let lines = 5_000;
        let tail = (lines - 1) as f32;
        let bar = Rail::layout(&m, Scale::lines(view.scroll_y, m.rect.height() / m.row_h, tail as f64, tail as f64), lines, None, 0.0).unwrap();
        let map =
            Rail::layout(&m, Scale::lines(view.scroll_y, m.rect.height() / m.row_h, tail as f64, tail as f64), lines, Some(120.0), bar.rect.width()).unwrap();
        assert_eq!(bar.rect.right(), m.rect.right());
        assert_eq!(map.rect.right(), bar.rect.left());
        assert!(bar.edge && !map.edge);
        // A press in the bar's column is beyond the map's right edge, so the
        // map does not claim it.
        let x = bar.rect.center().x;
        assert!(x >= map.rect.left() && !(map.edge || x < map.rect.right()));
    }

    /// The bottom of the viewport rectangle reaching the bottom of the strip is
    /// the end of the file: the map's last row is the last line, and the thumb
    /// sits over exactly the rows the screen is showing. Anything else means
    /// the last part of the document is only reachable by dragging the thumb
    /// off the end of the strip.
    ///
    /// Which is the same scroll whether or not the view may go past the end:
    /// the map follows the text, and the screenful of nothing after the last
    /// line is not text. Sliding it over that instead left the end of the file
    /// short of the bottom of the strip exactly when the screen was showing it.
    #[test]
    fn the_bottom_of_the_minimap_is_the_end_of_the_file() {
        let m = metrics(0, 0.0);
        let rows = m.rect.height() / m.row_h;
        for past_end in [false, true] {
            for line_count in [50usize, 5_000, 200_000] {
                // The scroll a document ends at: the last line is the last row
                // on screen. With `scroll_past_end` there is more scroll after
                // it, and the map must already be at the bottom here.
                let tail = (line_count as f32 - rows).max(0.0);
                let max_scroll = if past_end {
                    (line_count - 1) as f32
                } else {
                    tail
                };
                let mut view = EditorView::new(DocId::default());
                view.scroll_y = tail as f64;
                let rail =
                    Rail::layout(&m, Scale::lines(view.scroll_y, m.rect.height() / m.row_h, max_scroll as f64, tail as f64), line_count, Some(120.0), 0.0).unwrap();
                let map_rows = (rail.rect.height() / rail.row).floor();
                // The last row the map draws is the last line of the file.
                let last_drawn = rail.map_top() + map_rows;
                assert!(
                    (last_drawn - line_count as f32).abs() <= 1.0 || line_count as f32 <= map_rows,
                    "past_end {past_end}, {line_count} lines: the map ends at {last_drawn}"
                );
                // And the thumb ends where the strip does.
                let bottom = if (line_count as f32) < map_rows {
                    rail.rect.top() + line_count as f32 * rail.row
                } else {
                    rail.rect.bottom()
                };
                assert!(
                    (rail.thumb.bottom() - bottom).abs() <= rail.row,
                    "past_end {past_end}, {line_count} lines: thumb ends at {}, strip at {bottom}",
                    rail.thumb.bottom()
                );
            }
        }
    }

    /// The thumb is never swallowed by the bottom of the strip. Scrolled as
    /// far as it goes with `scroll_past_end` on, the last line of the file is
    /// the top row of the screen, so it is the top row of the thumb — and the
    /// thumb's bottom edge is exactly at the bottom of the strip, the blank
    /// space after the last line under it, the way the screen has it.
    #[test]
    fn the_thumb_stops_at_the_bottom_of_the_strip() {
        let m = metrics(0, 0.0);
        let rows = m.rect.height() / m.row_h;
        for line_count in [5_000usize, 200_000] {
            let max_scroll = (line_count - 1) as f32;
            let mut view = EditorView::new(DocId::default());
            view.scroll_y = max_scroll as f64;
            let rail = Rail::layout(&m, Scale::lines(view.scroll_y, m.rect.height() / m.row_h, max_scroll as f64, (line_count as f32 - rows).max(0.0) as f64), line_count, Some(120.0), 0.0)
            .unwrap();
            assert!(
                (rail.thumb.bottom() - rail.rect.bottom()).abs() <= rail.row,
                "{line_count} lines: thumb ends at {}, strip at {}",
                rail.thumb.bottom(),
                rail.rect.bottom()
            );
            // The line drawn at the thumb's top edge is the one at the top of
            // the screen: the last line of the file.
            let at_top = rail.map_top() + (rail.thumb.top() - rail.rect.top()) / rail.row;
            assert!(
                (at_top - max_scroll).abs() <= 1.0,
                "{line_count} lines: the thumb starts on line {at_top}, screen on {max_scroll}"
            );
        }
    }

    /// The minimap shows real code, so a press on a piece of it has to bring
    /// *that* line on screen — not a proportionally similar place.
    #[test]
    fn pressing_the_minimap_brings_the_line_pressed_on_screen() {
        let m = metrics(0, 0.0);
        let rows = m.rect.height() / m.row_h;
        for line_count in [50usize, 5_000, 200_000] {
            for scroll in [0.0f32, 17.0, (line_count - 1) as f32] {
                let mut view = EditorView::new(DocId::default());
                view.scroll_y = scroll as f64;
                let rail = Rail::layout(&m, Scale::lines(view.scroll_y, m.rect.height() / m.row_h, (line_count - 1) as f64, (line_count as f32 - rows).max(0.0) as f64), line_count, Some(120.0), 0.0)
                .unwrap();
                for row in [0usize, 5, 40, 100] {
                    let line = rail.map_top() + row as f32;
                    if line >= line_count as f32 {
                        continue;
                    }
                    let target = rail.jump_to(rail.rect.top() + row as f32 * rail.row);
                    assert!(
                        target <= line && line < target + rows,
                        "{line_count} lines at {scroll}: pressing line {line} scrolled to {target}"
                    );
                    // And not merely on screen: in the middle of it, unless
                    // the top or the bottom of the file is in the way.
                    if target > 0.0 && target < rail.max_scroll {
                        assert!(
                            (target + rows * 0.5 - line).abs() <= 1.0,
                            "{line_count} lines at {scroll}: line {line} landed at {target}, \
                             not centred"
                        );
                    }
                }
            }
        }
    }

    /// A press below the last line of the document is its end, not the column
    /// under the pointer — the start of a drag that selects everything. Below
    /// the rect with more document to come, the column still counts.
    #[test]
    fn clicks_below_the_end_of_the_document_land_at_its_end() {
        let m = metrics(0, 0.0);
        let mut layout = flat_layout(0, 3);
        let below = Pos2::new(m.text_x0 + m.char_w + 0.1, m.rect.top() + m.row_h * 5.0);
        let on_last = Pos2::new(below.x, m.rect.top() + m.row_h * 2.5);
        assert_eq!(layout.char_at(&m, below), 21);
        layout.ends = true;
        assert_eq!(layout.char_at(&m, below), 24);
        assert_eq!(layout.char_at(&m, on_last), 21);
    }

    /// The end is known only when the last line was laid out whole.
    #[test]
    fn a_layout_ends_only_where_the_document_does() {
        let doc = crate::state::document::Document::new(None, ropey::Rope::from_str("ab\ncd\nef"));
        let none = Folds::default();
        assert!(Layout::visible(&doc, &none, 4, 0, 0, 8, None, f32::INFINITY, false).ends);
        assert!(!Layout::visible(&doc, &none, 4, 0, 0, 2, None, f32::INFINITY, false).ends);
        let doc = crate::state::document::Document::new(None, ropey::Rope::from_str("ab\ncd ef gh"));
        assert!(!Layout::visible(&doc, &none, 4, 0, 0, 2, Some(3), f32::INFINITY, false).ends);
        assert!(Layout::visible(&doc, &none, 4, 0, 0, 4, Some(3), f32::INFINITY, false).ends);
    }

    #[test]
    fn clicks_above_the_first_row_clamp_rather_than_wrap() {
        let m = metrics(0, 0.0);
        let layout = flat_layout(0, 10);
        let pos = Pos2::new(200.0, m.rect.top() - 50.0);
        assert_eq!(layout.line_at(&m, pos), 0);
    }

    /// A complaint about the second word of a long line marks that word, and
    /// nothing on the rows the line wraps to below it. Clipping the range to
    /// the row before widening it to a character used to leave a mark under the
    /// first character of every row after it.
    #[test]
    fn a_mark_does_not_leak_onto_the_next_wrapped_row() {
        // "aaaa bbbb cccc dddd", wrapped ten columns wide: rows 0..10, 10..20.
        let (line, word) = (19usize, (5usize, 9usize));
        assert_eq!(
            mark_on_row(word.0, word.1, line, (0, 10)),
            Some((5, 9)),
            "the word it is about, on the row it is on"
        );
        assert_eq!(
            mark_on_row(word.0, word.1, line, (10, 19)),
            None,
            "and nothing at all on the row below it"
        );
    }

    /// A complaint with nothing between its ends is still a character wide, on
    /// the row the character it hangs off is on.
    #[test]
    fn a_mark_with_no_width_is_still_drawn_once() {
        assert_eq!(mark_on_row(12, 12, 19, (10, 19)), Some((12, 13)));
        assert_eq!(mark_on_row(12, 12, 19, (0, 10)), None);
        // At a wrap point, it belongs to the row that starts there.
        assert_eq!(mark_on_row(10, 10, 19, (0, 10)), None);
        assert_eq!(mark_on_row(10, 10, 19, (10, 19)), Some((10, 11)));
    }

    /// Grabbing the horizontal thumb must not move the view either.
    #[test]
    fn dragging_the_horizontal_rail_lands_where_the_thumb_already_is() {
        let m = metrics(0, 0.0);
        let mut layout = flat_layout(0, 3);
        // One very long line, so there is something to scroll across.
        layout.lines[0].cols = (0..=600).collect();
        layout.lines[0].end = layout.lines[0].start + 600;
        let view_cols = 80.0;
        for scroll in [0.0f32, 100.0, 520.0] {
            let rail =
                HRail::layout(&m, 40.0, 9.0, m.rect.right(), scroll, view_cols, &layout).unwrap();
            let back = rail.scroll_at(rail.thumb.left());
            assert!((back - scroll).abs() <= 1.0, "scroll {scroll} -> {back}");
        }
        // Nothing wider than the window means no bar at all.
        let short = flat_layout(0, 3);
        assert!(HRail::layout(&m, 40.0, 9.0, m.rect.right(), 0.0, view_cols, &short).is_none());
    }

    /// The line laid out by grapheme: what a terminal would draw two columns
    /// wide is two, a sequence of characters that is one picture is one
    /// place, and every character inside it shares the column it starts at.
    #[test]
    fn an_emoji_sequence_is_one_place_two_columns_wide() {
        let family = "👨\u{200d}👩\u{200d}👧";
        let line = format!("a{family}b");
        let Expanded { chars, cols, marks, clusters } = expand(&line, 4, false);
        // `a`, the five characters of the family at column 1, `b` after it.
        assert_eq!(cols, [0, 1, 1, 1, 1, 1, 3, 4]);
        assert_eq!(chars.len(), 4);
        assert!(marks.is_empty(), "a joiner holding an emoji together is not named");
        assert_eq!(clusters.len(), 1);
        assert_eq!((clusters[0].col, clusters[0].width, clusters[0].text.as_str()), (1, 2, family));

        for (text, width) in [
            ("🫠", 2),             // one wide character
            ("👍🏽", 2),           // a skin tone
            ("🇫🇷", 2),           // a flag
            ("❤\u{fe0f}", 2),      // emoji presentation
            ("日", 2),             // an ideograph
            ("e\u{301}", 1),       // a letter and its accent
        ] {
            let laid = expand(text, 4, false);
            assert_eq!(laid.cols.last(), Some(&width), "{text:?}");
            assert_eq!(laid.clusters.len(), 1, "{text:?}");
            assert!(laid.cols[..text.chars().count()].iter().all(|&c| c == 0), "{text:?}");
        }
    }

    /// A letter from another font moves nothing after it, however wide it is, and
    /// what the text's own font has is still drawn a run at a time.
    #[test]
    fn a_letter_of_another_font_stays_in_its_columns() {
        for (text, places, width) in [("กบ", 2, 2), ("கப", 2, 4), ("ಕಪ", 2, 4), ("✓x", 1, 2), ("жλ—→│", 0, 5)] {
            let laid = expand(text, 4, false);
            assert_eq!((laid.clusters.len(), laid.cols.last()), (places, Some(&width)), "{text}");
        }
    }

    #[test]
    fn lines_of_a_box_are_not_slanted() {
        let job = slanted("ab│__│ c", &FontId::monospace(12.0), Color32::WHITE);
        let pieces: Vec<_> = job.sections.iter().map(|section| (&job.text[section.byte_range.start.0..section.byte_range.end.0], section.format.italics)).collect();
        assert_eq!(pieces, [("ab", true), ("│", false), ("__", true), ("│", false), (" c", true)]);
    }

    /// A joiner between two letters is not an emoji: it stays a character of
    /// its own and is named, as every invisible character is.
    #[test]
    fn a_joiner_that_joins_nothing_is_still_named() {
        let Expanded { cols, marks, clusters, .. } = expand("a\u{200d}b", 4, false);
        assert!(clusters.is_empty());
        assert_eq!(marks.len(), 1);
        assert_eq!(marks[0].text, "<0x200d>");
        assert_eq!(cols, [0, 1, 9, 10]);
    }

    /// The fast path and the slow one agree: an ASCII line comes out as it
    /// would by grapheme, with nothing set aside to draw on its own.
    #[test]
    fn an_ascii_line_is_laid_out_as_it_always_was() {
        let text = "\tfn main() {  let x = 1; }";
        let fast = expand(text, 4, true);
        assert!(fast.clusters.is_empty());
        let mut slow = Expanded { chars: Vec::new(), cols: Vec::new(), marks: Vec::new(), clusters: Vec::new() };
        for ch in text.chars() {
            one(&mut slow, ch, 4, true);
        }
        slow.cols.push(slow.chars.len() as u32);
        assert_eq!((fast.chars, fast.cols), (slow.chars, slow.cols));
    }

    /// A click anywhere on an emoji lands before or after the whole of it,
    /// never between its characters.
    #[test]
    fn a_click_never_lands_inside_a_grapheme() {
        let m = metrics(0, 0.0);
        let text = "a👨\u{200d}👩\u{200d}👧b";
        let Expanded { chars, cols, marks, clusters } = expand(text, 4, false);
        let n = text.chars().count();
        let layout = Layout {
            lines: vec![LineLayout {
                line: 0,
                start: 100,
                end: 100 + n,
                chars,
                cols,
                marks,
                clusters,
                folded: None,
                indent: None,
                hang: 0,
            }],
            rows: vec![VisualRow { line: 0, range: (0, n) }],
            ends: false,
        };
        let y = m.rect.top() + m.row_h * 0.5;
        let boundaries = [100, 101, 106, 107];
        for tenth in 0..=45 {
            let x = m.text_x0 + tenth as f32 / 10.0 * m.char_w;
            let at = layout.char_at(&m, Pos2::new(x, y));
            assert!(boundaries.contains(&at), "{at} at column {}", tenth as f32 / 10.0);
            if let Some(under) = layout.char_under(&m, Pos2::new(x, y)) {
                assert!(boundaries.contains(&under), "{under} under column {}", tenth as f32 / 10.0);
            }
        }
        // Over either half of the emoji is over the emoji.
        let over = |col: f32| layout.char_under(&m, Pos2::new(m.text_x0 + col * m.char_w, y));
        assert_eq!((over(1.2), over(2.8)), (Some(101), Some(101)));
    }

    /// The rows under a list item's first start past its bullet, and are that
    /// much narrower, so they end where the first does.
    #[test]
    fn wrapped_rows_hang() {
        let text = "• aaaa bbbb cccc dddd eeee";
        let cols = expand(text, 4, false).cols;
        let rows = wrap_rows(text, &cols, text.chars().count(), 12, 2);
        assert_eq!(rows, [(0, 12), (12, 22), (22, 26)][..]);
    }

    /// Wrapping never breaks a grapheme across two rows — not where it would
    /// have fallen, and not on a row too narrow to hold it.
    #[test]
    fn wrapping_never_splits_a_grapheme() {
        let text = "ab👨\u{200d}👩\u{200d}👧cd🇫🇷";
        let cols = expand(text, 4, false).cols;
        let n = text.chars().count();
        let inside = |b: usize| b > 0 && b < n && cols[b] == cols[b - 1];
        for width in 1..=8 {
            let rows = wrap_rows(text, &cols, n, width, 0);
            assert_eq!(rows.first().unwrap().0, 0);
            assert_eq!(rows.last().unwrap().1, n);
            for pair in rows.windows(2) {
                assert_eq!(pair[0].1, pair[1].0);
                assert!(pair[0].1 > pair[0].0, "an empty row at width {width}");
                assert!(!inside(pair[0].1), "cut inside a grapheme at width {width}: {rows:?}");
            }
        }
    }

    /// Segmenting only around the characters that need it lays a line out
    /// exactly as segmenting all of it would.
    #[test]
    fn segmenting_by_stretches_is_segmenting_the_line() {
        for line in [
            "plain ascii\twith a tab",
            "café naïve — déjà vu",
            "e\u{301}x a\u{200d}b",
            " \u{301}é\u{301}",
            "👨\u{200d}👩\u{200d}👧🇫🇷🇩🇪x👍🏽",
            "日本語\tテキスト",
            "\u{600}1 ok",
            "ab\r\n",
            "🫠",
            "สวัสดี x வணக்கம் ✓",
        ] {
            let fast = expand(line, 4, true);
            let mut whole = Expanded { chars: Vec::new(), cols: Vec::new(), marks: Vec::new(), clusters: Vec::new() };
            graphemes(&mut whole, line, 4, true);
            whole.cols.push(whole.chars.len() as u32);
            assert_eq!((&fast.chars, &fast.cols), (&whole.chars, &whole.cols), "{line:?}");
            let text = |e: &Expanded| e.clusters.iter().map(|c| (c.col, c.text.clone())).collect::<Vec<_>>();
            assert_eq!(text(&fast), text(&whole), "{line:?}");
        }
    }
}




