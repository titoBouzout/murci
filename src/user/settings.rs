//! Preferences: how the editor looks and behaves, as opposed to what happened
//! to be open last time.
//!
//! `settings.json` is the user's file — hand-editable, layered over the
//! compiled-in defaults, reloaded when it is saved or changed outside. The
//! split from `session.json` is deliberate: zoom, font size and word wrap are
//! *choices* and belong in a file you would put under version control, while
//! the open tabs and the expanded folders are the shape of one work session and
//! get rewritten every time the editor exits.
//!
//! Like the session, every field is optional: a file that mentions one setting
//! keeps the defaults for the rest.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::state::action::Side;
use crate::user::colors::Shade;

pub const DEFAULT_SETTINGS: &str = include_str!("../../assets/settings/settings.json");
pub const DEFAULT_EDITOR: &str = include_str!("../../assets/settings/editor.json");

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Editor text size, in points.
    pub font_size: f32,
    pub tab_width: usize,
    /// Tabs rather than spaces, in a file with nothing indented in it yet.
    pub indent_with_tabs: bool,
    /// Whole-UI zoom factor.
    pub zoom: f32,
    /// The eight below — this one down to `folding` — are what a view draws
    /// with *unless that view says otherwise*. A toggle
    /// in the editor is about the tab it is in and is kept with the file
    /// (`ViewPrefs`, `places.bin`); this file is the answer for every view
    /// that has not said anything, including the ones opened tomorrow. So
    /// changing one here reaches them all and takes nothing back from a tab
    /// somebody wrapped by hand.
    pub word_wrap: bool,
    pub minimap: bool,
    /// Whether the plain scrollbar is drawn beside the minimap when the minimap
    /// is on.
    ///
    /// The minimap says where you are in the file by showing the file, which is
    /// a lot of colour to read a position out of; the bar says it in one mark
    /// and is the shape every other window on the desktop uses for the same
    /// question — so on by default, and the two sit side by side, the bar at
    /// the edge where a bar belongs. Off, the minimap is the only thing on the
    /// right, which is what it was before this existed.
    ///
    /// It says nothing about a view with no minimap: there the scrollbar is the
    /// only thing that can say the document is longer than the window, so it is
    /// always drawn.
    pub minimap_scrollbar: bool,
    /// Whether the part of the minimap that is on screen has a line above and
    /// below it: over a page full of text, its tint alone is hard to make out.
    pub minimap_border: bool,
    /// Band the line the caret is on, selection or not.
    pub current_line: bool,
    /// Draw a dot where a space is and an arrow where a tab is.
    ///
    /// Off by default, and only ever about *ordinary* whitespace: a space and a
    /// tab are the two characters a reader already knows are there, so a screen
    /// of dots between every word is noise until the moment you are counting
    /// them. The characters nobody can see at all — a zero-width space, a
    /// non-breaking space, a bidi override — are named on screen whatever this
    /// says, because those are the ones that make a file behave in a way its
    /// text does not explain.
    pub show_whitespace: bool,
    /// Rule a hairline down each level of indentation.
    pub indent_guides: bool,
    pub show_changes: bool,
    /// Whether the editor draws the strip down its left edge at all — the line
    /// numbers, the band each caret's line carries across it, and the rule
    /// between it and the code. Off, the text starts at the window's edge.
    pub show_gutter: bool,
    /// Whether that strip carries line numbers. Off with the gutter still on,
    /// what is left is the band saying which lines the carets are on, in a
    /// strip a few points wide — which is the answer for someone who wants to
    /// know where they are without counting.
    pub show_line_numbers: bool,
    /// Whether blocks can be folded away in this window at all: the arrows in
    /// the gutter, the commands, and the mark left where a block was folded.
    ///
    /// Turning it off shows everything again — a fold that is remembered but
    /// not in force would be a second answer to "what is on screen", and every
    /// place that asks the folds would have to ask this too. So off means
    /// nothing is folded, and on again starts from a clean file.
    pub folding: bool,
    /// Whether the lines heading the blocks the top of a view is inside stay
    /// pinned above the text.
    pub sticky_headers: bool,
    /// How many of those lines are pinned at most, the innermost ones.
    pub sticky_header_lines: usize,
    /// Whether the types a language server works out are written at the ends
    /// of the lines that leave them out.
    pub inlay_hints: bool,
    /// Whether names are coloured by what the language server says they are,
    /// over what the grammar makes of their spelling.
    pub semantic_colors: bool,
    /// Whether the gutter carries a mark, left of the line number, for each
    /// line the language server has complained about — an error or a warning
    /// icon in that severity's colour.
    ///
    /// The squiggle under the text says *which words* are wrong; this says
    /// which lines are, from the edge of the window, where it can be read
    /// without following the code across. Off for someone who wants the
    /// squiggle and nothing else.
    pub gutter_diagnostics: bool,
    /// The color scheme: what the code and the page it is on are drawn in. The
    /// name of a `.tmTheme` or `.sublime-color-scheme` in `color-schemes/`, or
    /// of one compiled in; `<name> (original)` is that scheme as shipped, with
    /// nothing of the user's laid over it. A name nothing answers to leaves the built-in
    /// default in force rather than being an error — the editor still has to
    /// be readable enough to fix the typo.
    ///
    /// The window around the page is `theme/colors.json`, which no scheme
    /// reaches.
    pub color_scheme: String,
    /// The same, in the light mode (`Settings::scheme`).
    pub color_scheme_light: String,
    /// Syntaxes kept ready from the start, by the name the status bar gives
    /// them, whether or not a file in one is open: the colourer compiles them
    /// while it has nothing else to do and never gives them back.
    pub warm_syntaxes: Vec<String>,
    /// Whether the fenced example in a doc comment — JSDoc, rustdoc, a
    /// docstring — is coloured as the code it is. The rest of the comment,
    /// fences and prose alike, stays the comment.
    pub doc_examples: bool,
    /// Whether the `{type}` after a JSDoc block tag is coloured as a
    /// TypeScript type.
    pub jsdoc_types: bool,
    /// Whether a string after a `language=sql` comment — on the line above it,
    /// or before it on its own line — is coloured as that language.
    pub language_comments: bool,
    /// Which template tags embed which language, `tag=Syntax` each: a tag is
    /// the word before a template's backtick, or the first word of a chain
    /// (`styled` in `styled.div`).
    pub template_tags: Vec<String>,
    /// Whether doc examples, JSDoc types, tagged templates and `language=`
    /// strings are read even where the syntax definition already colours them.
    pub embed_over_definition: bool,
    /// The font to draw with: the name of a file in `fonts/`, or a path to one
    /// anywhere on disk. Empty — the default — is the font that ships with the
    /// editor, which is the answer that needs nothing installed.
    ///
    /// It goes ahead of the built-in fonts rather than replacing them, so a
    /// font missing a character still falls through to one that has it, and the
    /// icons in the chrome keep working whatever is chosen. A name nothing
    /// answers to leaves the built-in font in force: a typo here must not leave
    /// a window nobody can read well enough to fix it.
    ///
    /// Changing it rebuilds the glyph atlas, which happens on the frame the
    /// setting is reloaded and not again.
    pub font: String,
    /// How heavy that font is drawn, as CSS counts it: the nearest face there
    /// is, or exactly that where the font is variable.
    pub font_weight: u16,
    /// A font for what neither `font` nor the built-in ones have, Chinese most
    /// often, ahead of whichever the system would pick. Named as `font` is.
    pub font_fallback: String,
    /// The columns a vertical line is ruled down, in every view: `[80, 100]`.
    /// Drawn in the color scheme's `rulers` colour.
    pub rulers: Vec<usize>,
    /// Dark, light, or whichever the desktop is.
    pub appearance: Appearance,
    /// Which of the editor's own jobs the progress list and the log hold.
    pub background_tasks: Background,
    /// Whether closing the tab in front goes to the last one used before it, and
    /// not to the one beside it.
    pub close_to_last_used: bool,
    /// What a window's title says: see [`crate::state::window::title`].
    pub window_title: String,
    pub sidebar_side: Side,
    pub sidebar_visible: bool,
    /// Whether a row in the sidebar's tree slides to where it now belongs
    /// instead of simply being there.
    ///
    /// Off by default. Expanding a folder is an answer to a click, and an
    /// answer that takes an eighth of a second to arrive is one the eye follows
    /// instead of reads — the rows below the one clicked all move at once, which
    /// is the most motion the interface ever makes for the least information.
    pub tree_animation: bool,
    /// Whether the folders a row hangs under stay pinned to the top of the
    /// sidebar once they have scrolled off it, so what you are looking at
    /// always says where it is.
    ///
    /// The pinned stack costs one row per level of depth, and the levels are
    /// found by walking up from the first row on screen — never by scanning
    /// the tree.
    pub tree_sticky_parents: bool,
    /// What the rows of a folder are in order of.
    pub tree_order: TreeOrder,
    pub tree_folders_first: bool,
    /// `image2` before `image10`.
    pub tree_natural_numbers: bool,
    /// What the status line shows: see [`StatusItem`].
    pub status_line_number: bool,
    pub status_column_number: bool,
    pub status_selection: bool,
    pub status_carets: bool,
    pub status_line_count: bool,
    pub status_file_size: bool,
    pub status_messages: bool,
    pub status_progress: bool,
    pub status_problems: bool,
    pub status_language_server: bool,
    pub status_branch: bool,
    pub status_indentation: bool,
    pub status_syntax: bool,
    pub status_picture_dimensions: bool,
    pub status_picture_zoom: bool,
    pub status_picture_type: bool,
    /// Whether a view may scroll past the last line, leaving the end of the
    /// file above the bottom of the window. Off means the last line stops at
    /// the bottom, which is where scrolling ends.
    pub scroll_past_end: bool,
    /// How many lines are kept between a caret and the top or bottom edge of
    /// the view: put the caret closer than this and the view scrolls to leave
    /// that much context beyond it.
    ///
    /// `0` — the default — means a view only scrolls when the caret would
    /// otherwise be off screen. Anything else moves the text under a click that
    /// landed near an edge, which is the pointer asking for a place and the
    /// editor answering with a different one. It is worth having for the
    /// keyboard, where the caret walks off the edge a line at a time and the
    /// lines it is walking towards are the ones you want to see.
    ///
    /// Bounded by half the view when it is used, so a number larger than the
    /// window cannot leave the two edges pulling against each other.
    pub scroll_off: usize,
    /// Whether a notch of the wheel slides into place or lands there.
    ///
    /// One answer for everything that scrolls: the editor, the sidebar, the
    /// palette, a menu, a popup. They were not consistent before this existed
    /// — the editor moved by whole rows at once while every list egui draws
    /// eased over several frames — and "why does that one glide and this one
    /// jump" is not a question an editor should make anyone ask.
    ///
    /// Off by default. A jump is where the text *is*, immediately; a glide is
    /// a few frames during which the screen says something that is on its way
    /// to being true.
    pub smooth_scrolling: bool,
    /// How long one whole blink of the caret takes, in milliseconds — on,
    /// faded out, off, faded back. `0` leaves the caret solid, which is what a
    /// blink that distracts more than it locates is worth. It fades rather than
    /// snaps either way: an edge appearing and vanishing in one frame is what
    /// the eye is built to notice, and the caret is not the thing being read.
    pub caret_blink_ms: u64,
    /// Whether that blink fades or snaps. Fading is the default and the reason
    /// the blink is bearable: an edge that appears and vanishes between two
    /// frames is exactly the event peripheral vision is built to catch, and
    /// the caret is not the thing being read. Snapping is what a terminal
    /// does, and some people read the fade as the caret being out of focus.
    pub caret_blink_smooth: bool,
    /// What shape the caret is: a line between two characters, a block over
    /// the character it is on, or a bar under it.
    ///
    /// A line is where text *goes*, which is why it is the default and why it
    /// sits between the characters rather than on one. A block says which
    /// character you are on, which is what a modal editor and a terminal mean
    /// by a cursor; the character under it is redrawn in the background colour
    /// so it can still be read.
    pub caret_style: CaretStyle,
    /// How long the mouse pointer stays out of the way after a keystroke, in
    /// milliseconds. `0` leaves it visible always.
    ///
    /// The pointer is parked wherever it was last used, which while you are
    /// typing is usually somewhere over the words being written — an arrow
    /// sitting on the line you are reading, in the one place the eye is already
    /// looking. It goes as the first key lands and comes back the moment the
    /// pointer is *moved*, which is the only moment anyone wants it: this delay
    /// is only for the pointer nobody touches, so a pause for thought does not
    /// have to end with the arrow reappearing over the text.
    pub pointer_hide_ms: u64,
    /// Where "Search the Web" goes, with `{query}` standing for the words.
    pub web_search: String,
    /// Whether a popup bands the line its caret is on, the way `current_line`
    /// does for a tab. Off by default: a popup is read rather than edited.
    pub popup_current_line: bool,
    /// Whether each row of the completion list carries the mark of what kind
    /// of thing it is — a function, a field, a module — left of the name, in
    /// the colour that kind is drawn in the code.
    ///
    /// On by default: the kind is the fastest thing to read on a row and it
    /// costs a column that would otherwise be white space. Off, the names
    /// start at the edge of the list and the box is that much narrower, which
    /// is the answer for a list read as a list of words.
    pub completion_icons: bool,
    /// What to do with a file that has no text in it — a PNG, an archive, a
    /// compiled binary. Decided by a NUL byte in the first few kilobytes rather
    /// than by the extension, because the extension is a name and this is the
    /// file.
    pub binary_files: BinaryFiles,
    /// The program Open in Browser hands a file's address to; empty is the
    /// desktop's own handler for it.
    pub browser: String,
    /// Programs to run on a file, by name.
    pub tools: Vec<Tool>,
    /// Whether typing the `>` that finishes an opening tag writes the closing
    /// one after it and leaves the caret between the two.
    ///
    /// It reads the text rather than the syntax, which is what lets it work in
    /// every language rather than only in the ones with an HTML grammar — a tag
    /// in JSX, in a Vue template, in a docstring, in a file nobody has written
    /// a definition for. The cost is that it cannot tell `a < b && c >` from a
    /// tag and will close it as one; one Ctrl+Z takes it back, because the
    /// closing tag arrived as part of the same keystroke.
    ///
    /// Void elements (`<br>`, `<img>`, `<input>`…) are left alone, and so is a
    /// `>` inside a quoted attribute value.
    pub auto_close_tags: bool,
    /// Rename the other half of a tag along with the half being typed in. Read
    /// off the text like the closing of one, so it needs no language server and
    /// works in every file with tags in it, from the first character on.
    pub rename_tags: bool,
    /// Which of the two pastes Ctrl+V is: the one that lays the text out for
    /// where it lands, or the one that puts back exactly what was copied.
    ///
    /// It decides the *keystroke*, and nothing else. Paste And Indent and
    /// Paste Plain are both still commands, both bindable and both in the
    /// palette, and each does what its name says whatever this is set to — so
    /// the other one is always a name away, and this only says which of them
    /// the user reaches for without thinking.
    pub paste_indents: bool,
    /// Whether Return follows the language's own indentation rules — the
    /// `increaseIndentPattern` and friends out of its `.tmPreferences`, the
    /// unclosed bracket, and the closing brace that takes a line of its own
    /// when Return is pressed between a pair.
    ///
    /// Off, the new line starts exactly where the one above it starts, which is
    /// what a plain text file gets and what the editor did before it read any
    /// of that metadata. The rules themselves are the language's and are never
    /// edited here; this says whether they are listened to.
    pub auto_indent: bool,
    /// Whether typing a token that closes a block moves the line to the column
    /// it belongs in — a `}`, a `case`, an `else`, whatever this language's
    /// `decreaseIndentPattern` names.
    ///
    /// The half of the indentation that happens under the hand rather than on
    /// Return, and the half most likely to be a burden: it moves a line that is
    /// already being typed. Off leaves the line where it was put.
    pub auto_dedent: bool,
    /// Whether Return pressed between a pair gives the closing one a line of
    /// its own, the body opening between them.
    ///
    /// The other half of what `decreaseIndentPattern` is for, and separable
    /// from the dedent because they happen to different keys: this is Return
    /// between `{` and `}`, the dedent is a `}` typed at the front of a line.
    /// Off, Return there is an ordinary Return — indented, with the closing
    /// token still on the line below.
    pub auto_close_blocks: bool,
    /// Whether typing an opening bracket or quote writes its closer after the
    /// caret, typing the closer steps over one already there, Backspace between
    /// an empty pair takes both, and either typed over a selection wraps it.
    ///
    /// Textual, like `auto_close_tags`: a quote pairs only where it starts a
    /// string — not after a word or inside an open one on the line.
    pub auto_close_brackets: bool,
    /// Whether text is moved by dragging what is selected, and taken when it is
    /// let go of here out of another program.
    pub drag_text: bool,
    /// Whether an unclosed bracket at the end of a line indents the line after
    /// it — `indentParens` and `indentSquareBrackets`, the half of the
    /// indentation that is counted rather than matched.
    ///
    /// Its own switch because it is its own kind of answer: a pattern says a
    /// line that *looks* like this opens a block, and no pattern can count
    /// brackets. Which brackets count is the language's, and turning this off
    /// leaves the patterns doing what they always did.
    pub indent_brackets: bool,
    /// Whether text that arrives laid out for where it lands is laid out by
    /// the language's rules — Paste And Indent, and Ctrl+V when
    /// `paste_indents` says that is what it is.
    ///
    /// Off, such a paste puts back exactly what was copied, which is what a
    /// language with no rules gets anyway. `preserveIndent` and `indentOnPaste`
    /// are the language's own say in this and are read whatever the switch is:
    /// it decides whether they are asked at all.
    pub reindent_paste: bool,
    /// Whether Return continues a list: a `-`, `*` or `+` bullet, a numbered
    /// item, a `>` quote, a `- [ ]` task box.
    ///
    /// Read out of the line rather than out of the syntax, because nothing in a
    /// `.sublime-syntax` says what a list is — but **in prose only**: Markdown,
    /// plain text, a commit message, a file nobody has a definition for. A `-`
    /// at the front of a line is an item there and is a minus sign, a flag or a
    /// sequence entry in code, and YAML is the one that looks most like a list
    /// and is least like one — the line after `- name: foo` is `  image: bar`,
    /// never another `- `. Which of the two a file is is its syntax's scope,
    /// [`crate::syntax::SyntaxRules::text_scope`].
    ///
    /// In prose it also beats what the language would have said about the
    /// indent, which is what a `.md` file needs: Markdown answers through
    /// HTML's patterns, and `- foo {` is an item rather than a block opening.
    ///
    /// Return on an item with nothing in it ends the list rather than writing
    /// another empty one.
    pub continue_lists: bool,
    /// Return in a comment goes on with it.
    pub continue_comments: bool,
    /// The bracket that closes a block moves what is in it to where it belongs.
    pub indent_closed_block: bool,
    pub text_replacements: bool,
    /// Whether a value that says a colour is drawn with that colour under it —
    /// a bar the width of the text, at the bottom of the row.
    ///
    /// Under, not beside: every column in the editor is a character wide, so a
    /// box *next to* `#ff8800` would be a column that is not a character and
    /// every caret, click and selection past it would land one place off. A
    /// bar takes no space at all and is still the colour, at the value, where
    /// the eye already is.
    ///
    /// Which values those are is `color_scopes`, and the swatch is the whole of
    /// what this setting costs: the runs are found by the colourer, on its own
    /// thread, and only for the lines on screen.
    pub color_preview: bool,
    /// Which scopes hold a colour, as a scope selector — the same syntax
    /// `language-tool.json` writes its lists in, and what a colour scheme
    /// writes its rules in.
    ///
    /// The default is what CSS provides, in every grammar of that family: the
    /// hex and keyword constants, and the function calls, which is the only way
    /// to reach the arguments of `rgb(…)` — the grammar puts the colour scope
    /// on the function's *name*, not on the value. That selector also catches
    /// `url(…)` and `calc(…)`, and those are thrown out by the reader, which is
    /// the half that knows what a colour is. So a selector aimed too wide costs
    /// a failed parse of a short string and can never put a wrong swatch on
    /// screen — which is what makes this safe to point at a syntax of your own.
    ///
    /// Every notation CSS provides is read, `lab` and `oklch` included. Empty
    /// turns the whole thing off as surely as `color_preview` does.
    ///
    /// Not a window's answer, unlike the setting above it: this is about what a
    /// colour *is* in a language, and the file it describes may be open in
    /// another window. The editor reads it from the file, once, for every
    /// window.
    pub color_scopes: String,
    /// Characters that end a word. Everything that is not one of these and not
    /// whitespace is *in* a word, which is what a double click takes, what
    /// "select word" selects, and what the occurrence commands match whole
    /// words against. Written as a plain string so a language whose identifiers
    /// use `-` is one character away.
    pub word_separators: String,
    /// Whether touching a bracket marks it and its partner at all.
    ///
    /// The switch, where `bracket_pairs` is the vocabulary: emptying that list
    /// turns the marking off too, but it does it by forgetting what a bracket
    /// is, and somebody who wants the marking back then has to remember what
    /// was in it. One `false` here is the answer for "I know where my braces
    /// are", and the pairs are still there when it goes back to `true`.
    pub bracket_match: bool,
    /// Which characters are brackets, and which closes which: read two at a
    /// time, so `"()[]{}"` is three pairs. Touch one with a caret and both it
    /// and its partner are marked. Empty turns the whole thing off, and a
    /// language whose blocks are `<` and `>` is one character away.
    ///
    /// The match is found by counting depth outwards from the caret, bounded
    /// by `match_scan_limit`: a bracket whose partner is further away than that is
    /// left unmarked rather than paid for.
    pub bracket_pairs: String,
    /// How many characters either side of the caret the search for a partner
    /// is allowed to read. The cost of drawing a frame has to be the cost of
    /// what is on it, and an unclosed brace at the top of a large file would
    /// otherwise be a search of the whole rope, sixty times a second.
    ///
    /// One limit for every kind of pair — brackets, tags, and the tag an edit
    /// closes for itself — because they are one question asked of the same
    /// text: a file where a partner is far enough away to be given up on is
    /// far enough away for both of them, and two numbers here would only be
    /// two places to change it. It is a distance in the *document*, not in the
    /// viewport: the partner of the bracket under the caret is marked when it
    /// scrolls into view from this far off, which is exactly when seeing it
    /// marked is worth anything.
    pub match_scan_limit: usize,
    /// Whether a caret standing in a tag name underlines that name and the
    /// name of the tag that answers it — `bracket_match` for `<div>`…`</div>`.
    ///
    /// Textual, like `auto_close_tags`: it reads `<` and `>` rather than the
    /// syntax, so it works in JSX, in a template, in a docstring and in a file
    /// nobody has a grammar for — and in a string, where a pair of tags is
    /// still a pair of tags. The hunt is bounded by `match_scan_limit`, the same
    /// budget the bracket search spends.
    pub match_tags: bool,
    /// How big a *place* is, in lines: the size of the region that back and
    /// forward treat as one thing you were working on.
    ///
    /// The caret moving inside one of these is the same place moving, not a
    /// new one, so a morning spent in one function is one entry on the trail
    /// and back returns to where you left off in it. Larger makes the trail
    /// coarser — a file becomes a place — and smaller makes it finer, until
    /// every scroll of the window is somewhere else you were.
    ///
    /// Lines rather than screenfuls on purpose: how far back you can go must
    /// not change because a window was resized.
    pub place_lines: usize,
    /// How long the caret has to stay somewhere for it to have been a place
    /// you were, in milliseconds.
    ///
    /// It only decides the cases nothing else has: a place you edited in is
    /// kept because you worked there, and a place you left in one big move is
    /// kept because leaving it that way is what a goto or a search hit *is*.
    /// This catches the rest — creeping out of a region with the arrow keys —
    /// and stops a file you passed through on the way somewhere else from
    /// becoming a step on the way back. 0 keeps every region the caret lands
    /// in, however briefly.
    pub place_dwell_ms: u64,
    /// Whether saving first takes the spaces and tabs off the ends of lines.
    /// The line terminator is not whitespace for this purpose — trimming it
    /// would join two lines — and neither is a line that is nothing but
    /// indentation the caret is sitting in, which is a line being written, not
    /// a line with something wrong with it.
    ///
    /// It costs what has been typed rather than what the file holds: the buffer
    /// remembers which lines have been edited since it last matched the disk,
    /// so a keystroke at the bottom of a huge file does not turn a save into a
    /// walk of the whole rope. The first save after opening is the exception,
    /// and deliberately: the spaces already in the file are the ones this was
    /// turned on to remove.
    pub trim_trailing_whitespace_on_save: bool,
    /// Whether saving gives a file with no final line terminator one, in its own
    /// line ending. An automatic edit, which a syntax may have off.
    pub ensure_newline_at_eof_on_save: bool,
    /// How lines end in a file that has none yet.
    pub new_line_ending: crate::state::document::LineEnding,
    /// Whether a project's `.editorconfig` is followed.
    pub editorconfig: bool,
    /// What files of a syntax have instead of the settings above, by the
    /// syntax's name as the status bar spells it. Read with
    /// [`Preferences::of`], and changed with [`Settings::say_in`].
    pub by_syntax: BySyntax,
    /// Which syntax to colour a file extension with, whatever the definitions
    /// would otherwise have picked. `{"json": "JSON (with comments)"}` says
    /// every `.json` is JSONC; the key is a bare extension, or a whole file
    /// name for the files that have none worth the name (`Makefile`,
    /// `.bashrc`), and the value is a syntax's name exactly as the status bar
    /// spells it. A name nothing answers to is ignored rather than an error —
    /// a definition can be taken back out of the user folder, and the editor
    /// still has to colour the file.
    pub syntax_by_extension: std::collections::BTreeMap<String, String>,
    /// Whether the window wears the desktop's title bar. Off: the tab strip is
    /// the title bar — it already carries the window's close button, and
    /// dragging the blank part of it moves the window — so a second bar above
    /// it is a strip of height spent saying the name of the file the tab under
    /// it already says.
    pub window_decorations: bool,
    /// Which display server to talk to on Linux, when the session offers both.
    /// `null` takes whatever is running, which on a Wayland session is
    /// Wayland.
    ///
    /// The one reason to say `"x11"`: winit — the window layer under all of
    /// this — has no drag-and-drop implementation for Wayland at all, so a
    /// file dragged from a file manager is refused by the compositor before
    /// the editor ever hears about it. Under X11 (XWayland on a Wayland
    /// session) the drop arrives. The cost is XWayland's: fractional scaling
    /// is resampled rather than native, and a mixed-DPI desk is worse.
    pub display_server: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            font_size: 14.0,
            tab_width: 4,
            indent_with_tabs: false,
            zoom: 1.0,
            word_wrap: false,
            minimap: true,
            minimap_scrollbar: false,
            minimap_border: true,
            current_line: true,
            show_whitespace: false,
            indent_guides: true,
            show_changes: false,
            show_gutter: true,
            show_line_numbers: true,
            folding: true,
            sticky_headers: true,
            sticky_header_lines: 5,
            inlay_hints: true,
            semantic_colors: false,
            gutter_diagnostics: true,
            color_scheme: super::color_scheme::DEFAULT.to_string(),
            warm_syntaxes: ["JavaScript", "CSS"].map(String::from).to_vec(),
            doc_examples: true,
            jsdoc_types: true,
            language_comments: true,
            template_tags: [
                "gql=GraphQL",
                "graphql=GraphQL",
                "md=Markdown",
                "markdown=Markdown",
                "yaml=YAML",
                "xml=XML",
                "css=CSS",
                "html=HTML",
                "styled=CSS",
                "createGlobalStyle=CSS",
                "keyframes=CSS",
                "injectGlobal=CSS",
            ]
            .map(String::from)
            .to_vec(),
            embed_over_definition: false,
            font: String::new(),
            font_weight: 400,
            font_fallback: String::new(),
            appearance: Appearance::default(),
            color_scheme_light: super::color_scheme::DEFAULT_LIGHT.to_string(),
            rulers: Vec::new(),
            background_tasks: Background::Slow,
            close_to_last_used: false,
            window_title: crate::state::window::TITLES[0].1.to_string(),
            sidebar_side: Side::Right,
            sidebar_visible: true,
            tree_animation: false,
            tree_sticky_parents: true,
            tree_order: TreeOrder::Name,
            tree_folders_first: true,
            tree_natural_numbers: true,
            status_line_number: true,
            status_column_number: true,
            status_selection: true,
            status_carets: true,
            status_line_count: true,
            status_file_size: true,
            status_messages: true,
            status_progress: true,
            status_problems: true,
            status_language_server: true,
            status_branch: true,
            status_indentation: true,
            status_syntax: true,
            status_picture_dimensions: true,
            status_picture_zoom: true,
            status_picture_type: true,
            scroll_past_end: true,
            scroll_off: 0,
            smooth_scrolling: false,
            caret_blink_ms: 1600,
            caret_blink_smooth: true,
            caret_style: CaretStyle::Thin,
            pointer_hide_ms: 1500,
            web_search: "https://duckduckgo.com/?q={query}".into(),
            popup_current_line: false,
            completion_icons: true,
            binary_files: BinaryFiles::Desktop,
            browser: String::new(),
            tools: [Platform::Linux, Platform::MacOs, Platform::Windows].map(Tool::make_zip).into(),
            auto_close_tags: true,
            rename_tags: true,
            paste_indents: false,
            auto_indent: true,
            auto_dedent: true,
            auto_close_blocks: true,
            auto_close_brackets: true,
            drag_text: false,
            indent_brackets: true,
            reindent_paste: true,
            continue_lists: true,
            continue_comments: true,
            indent_closed_block: true,
            text_replacements: true,
            color_preview: true,
            color_scopes: DEFAULT_COLOR_SCOPES.to_string(),
            word_separators: DEFAULT_WORD_SEPARATORS.to_string(),
            bracket_match: true,
            bracket_pairs: "()[]{}".to_string(),
            match_scan_limit: 20_000,
            // Roughly a screenful and a half: enough that reading around what
            // you are working on is still that place, small enough that the
            // other end of a long file is somewhere else.
            place_lines: 40,
            // Long enough that passing through leaves nothing, short enough
            // that stopping to read is remembered.
            place_dwell_ms: 900,
            match_tags: true,
            trim_trailing_whitespace_on_save: true,
            ensure_newline_at_eof_on_save: true,
            new_line_ending: Default::default(),
            editorconfig: true,
            by_syntax: built_in_by_syntax(),
            syntax_by_extension: std::collections::BTreeMap::new(),
            window_decorations: false,
            display_server: None,
        }
    }
}

/// What the status line shows, each of which can be left out of it.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum StatusItem {
    LineNumber,
    ColumnNumber,
    Selection,
    Carets,
    LineCount,
    FileSize,
    Messages,
    Progress,
    Problems,
    LanguageServer,
    Branch,
    Indentation,
    Syntax,
    PictureDimensions,
    PictureZoom,
    PictureType,
}

impl StatusItem {
    pub const ALL: &'static [StatusItem] = &[
        StatusItem::LineNumber,
        StatusItem::ColumnNumber,
        StatusItem::Selection,
        StatusItem::Carets,
        StatusItem::LineCount,
        StatusItem::FileSize,
        StatusItem::Messages,
        StatusItem::Progress,
        StatusItem::Problems,
        StatusItem::LanguageServer,
        StatusItem::Branch,
        StatusItem::Indentation,
        StatusItem::Syntax,
        StatusItem::PictureDimensions,
        StatusItem::PictureZoom,
        StatusItem::PictureType,
    ];

    /// Its name in a keymap or a menu.
    pub fn name(self) -> &'static str {
        match self {
            StatusItem::LineNumber => "line_number",
            StatusItem::ColumnNumber => "column_number",
            StatusItem::Selection => "selection",
            StatusItem::Carets => "carets",
            StatusItem::LineCount => "line_count",
            StatusItem::FileSize => "file_size",
            StatusItem::Messages => "messages",
            StatusItem::Progress => "progress",
            StatusItem::Problems => "problems",
            StatusItem::LanguageServer => "language_server",
            StatusItem::Branch => "branch",
            StatusItem::Indentation => "indentation",
            StatusItem::Syntax => "syntax",
            StatusItem::PictureDimensions => "picture_dimensions",
            StatusItem::PictureZoom => "picture_zoom",
            StatusItem::PictureType => "picture_type",
        }
    }

    pub fn caption(self) -> &'static str {
        match self {
            StatusItem::LineNumber => "Line Number",
            StatusItem::ColumnNumber => "Column Number",
            StatusItem::Selection => "Selected Characters",
            StatusItem::Carets => "Number of Carets",
            StatusItem::LineCount => "Number of Lines",
            StatusItem::FileSize => "File Size",
            StatusItem::Messages => "Messages",
            StatusItem::Progress => "Progress",
            StatusItem::Problems => "Problems",
            StatusItem::LanguageServer => "Language Server",
            StatusItem::Branch => "Git Branch",
            StatusItem::Indentation => "Indentation and Line Endings",
            StatusItem::Syntax => "Syntax",
            StatusItem::PictureDimensions => "Picture Dimensions",
            StatusItem::PictureZoom => "Picture Zoom",
            StatusItem::PictureType => "Picture Type",
        }
    }

    /// Whether the line has it at all over a picture, or over text.
    pub fn is_about(self, a_picture: bool) -> bool {
        match self {
            StatusItem::FileSize | StatusItem::Messages | StatusItem::Progress => true,
            StatusItem::PictureDimensions | StatusItem::PictureZoom | StatusItem::PictureType => a_picture,
            _ => !a_picture,
        }
    }

    /// The setting that says whether it is shown.
    pub fn setting(self) -> String {
        format!("status_{}", self.name())
    }

    pub fn shown(self, settings: &Settings) -> bool {
        match self {
            StatusItem::LineNumber => settings.status_line_number,
            StatusItem::ColumnNumber => settings.status_column_number,
            StatusItem::Selection => settings.status_selection,
            StatusItem::Carets => settings.status_carets,
            StatusItem::LineCount => settings.status_line_count,
            StatusItem::FileSize => settings.status_file_size,
            StatusItem::Messages => settings.status_messages,
            StatusItem::Progress => settings.status_progress,
            StatusItem::Problems => settings.status_problems,
            StatusItem::LanguageServer => settings.status_language_server,
            StatusItem::Branch => settings.status_branch,
            StatusItem::Indentation => settings.status_indentation,
            StatusItem::Syntax => settings.status_syntax,
            StatusItem::PictureDimensions => settings.status_picture_dimensions,
            StatusItem::PictureZoom => settings.status_picture_zoom,
            StatusItem::PictureType => settings.status_picture_type,
        }
    }
}

pub const FONT_SIZE: std::ops::RangeInclusive<f32> = 6.0..=48.0;
pub const ZOOM: std::ops::RangeInclusive<f32> = 0.4..=4.0;
pub const TAB_WIDTHS: std::ops::RangeInclusive<usize> = 1..=16;

/// How light or heavy `font_weight` may be.
pub const FONT_WEIGHT: std::ops::RangeInclusive<u16> = 100..=900;

/// How many lines `sticky_header_lines` may be: none at all is
/// `sticky_headers` turned off.
pub const STICKY_HEADER_LINES: std::ops::RangeInclusive<usize> = 1..=50;

/// What shape the caret is drawn as.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CaretStyle {
    /// A hairline between two characters: the caret says where text goes, and
    /// one point of it says that as well as three do while covering less of the
    /// glyphs either side. The default, because a caret is a position, not a
    /// mark on the page.
    #[default]
    Thin,
    /// The same bar, at the width most editors draw it — easier to find on a
    /// large screen, and what someone who lost the caret once is looking for.
    Line,
    /// A block over the character the caret is on, with that character redrawn
    /// in the background colour so it stays readable. What a terminal and a
    /// modal editor mean by a cursor.
    Block,
    /// A bar under the character the caret is on: it says which character
    /// without covering the line above it.
    Underline,
}

/// What to do with a file that is not text.
///
/// There is no answer that is right for everyone. Handing it to the desktop is
/// right when you double-clicked a PNG in the sidebar by accident; opening it
/// anyway is right when you are looking at a firmware image and want to find a
/// string in it; refusing is right when neither of those should ever happen
/// without you asking.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BinaryFiles {
    /// Hand it to whatever the desktop opens it with. The default: a text
    /// editor showing a PNG as a screenful of replacement characters is
    /// answering a question nobody asked.
    #[default]
    Desktop,
    /// Show the bytes here anyway, decoded as lossily as it takes. What you
    /// want when the "binary" is a log with one stray NUL in it, or when you
    /// are hunting for a string inside a firmware image.
    Open,
    /// Say it is not text, and do nothing else.
    Refuse,
}

/// Which jobs nobody asked for are listed.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Background {
    Never,
    /// Those that take long enough to be seen running.
    #[default]
    Slow,
    Always,
}

/// What the files of a folder are sorted by.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TreeOrder {
    #[default]
    Name,
    Extension,
    /// The last written first.
    Modified,
}

#[derive(Copy, Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    Dark,
    Light,
    /// The desktop's own, as it changes.
    #[default]
    System,
}

/// Where a colour is written, unless `settings.json` says otherwise.
///
/// Every way the CSS family says a colour: `constant.other.color` is a hex
/// value, `#` and all; `support.constant.color` is a keyword like `red`; and
/// the `meta.function-call` clauses are the whole of `rgb(1, 2, 3)` — the only
/// way to reach the arguments, since the grammar puts `support.function.color`
/// on the name alone.
///
/// Three of those last clauses because the two generations of the CSS
/// definition disagree about where a call ends. Sublime's current one splits
/// it in two — `meta.function-call.identifier.css` is `rgb` and
/// `meta.function-call.arguments.css` is `(1, 2, 3)` — and the adjacent runs
/// are merged back into one value by the colourer. `meta.function-call.css` is
/// the older spelling, which SCSS, LESS and Sass still come to us in.
///
/// Every one of them is suffixed `.css` rather than left bare because that
/// suffix is what the whole family writes on its function calls, and a bare
/// `meta.function-call` would be every call in every language.
pub const DEFAULT_COLOR_SCOPES: &str = "constant.other.color, support.constant.color, \
                                       meta.function-call.identifier.css, \
                                       meta.function-call.arguments.css, \
                                       meta.function-call.css";

/// The punctuation a word stops at, unless `settings.json` says otherwise.
/// Whitespace is not listed: it always separates.
pub const DEFAULT_WORD_SEPARATORS: &str = "./\\()\"'-:,.;<>~!@#$%^&*|+=[]{}`~?";

/// What a read of the two files came back with.
///
/// The settings, and then the two things a caller has to know about *how* they
/// were arrived at. `errors` is said on the status line the way `theme.json`'s
/// are. `unreadable` is the load-bearing one: it names the files that would not
/// parse, and those must not be written back.
///
/// The reason is the sixth rule. A file that will not parse contributes
/// nothing, so the struct holding the defaults in its place is not what the
/// user asked for — and `sync_settings` writes both files whole from that
/// struct the moment any preference moves. A missing comma in a hand-edited
/// `settings.json` plus one Ctrl+= would rewrite the whole file in our own
/// format with every preference in it gone. So a file the editor could not
/// read is a file the editor does not touch, and it says why on the way past.
#[derive(Clone)]
pub struct Read {
    pub settings: Settings,
    pub errors: Vec<String>,
    pub unreadable: Vec<std::path::PathBuf>,
}

/// The answers of each syntax, by its name and then by the setting's own.
pub type BySyntax = std::collections::BTreeMap<String, serde_json::Map<String, Value>>;

/// The entry of `editor.json` they are in.
const BY_SYNTAX: &str = "by_syntax";

/// The settings a syntax may have an answer of its own to: those read with a
/// document in hand. The rest are asked where there is none, or once for all.
pub const SAID_BY_SYNTAX: &[&str] = &[
    "tab_width",
    "indent_with_tabs",
    "rulers",
    "word_wrap",
    "minimap",
    "minimap_scrollbar",
    "minimap_border",
    "current_line",
    "show_whitespace",
    "show_changes",
    "indent_guides",
    "show_gutter",
    "show_line_numbers",
    "sticky_headers",
    "sticky_header_lines",
    "inlay_hints",
    "semantic_colors",
    "folding",
    "gutter_diagnostics",
    "scroll_past_end",
    "scroll_off",
    "auto_close_tags",
    "rename_tags",
    "paste_indents",
    AutoEdits::INDENT,
    AutoEdits::DEDENT,
    AutoEdits::PAIRS,
    AutoEdits::CLOSE_BLOCKS,
    AutoEdits::BRACKETS,
    AutoEdits::REINDENT_PASTE,
    AutoEdits::LISTS,
    AutoEdits::COMMENTS,
    AutoEdits::CLOSED_BLOCK,
    "text_replacements",
    "word_separators",
    "bracket_match",
    "bracket_pairs",
    "match_scan_limit",
    "match_tags",
    AutoEdits::TRIM,
    AutoEdits::FINAL_NEWLINE,
];

/// What the editor ships with for a syntax.
fn built_in_by_syntax() -> BySyntax {
    let off = |names: &[&str]| names.iter().map(|name| (name.to_string(), Value::Bool(false))).collect();
    // Two spaces at the end of a line of Markdown are a line break, and its
    // nesting names no place. A blank is part of the line in a patch.
    let markdown = ["Markdown", "MultiMarkdown"].map(|syntax| (syntax.to_string(), off(&["sticky_headers", AutoEdits::TRIM])));
    let diff = ["Diff", "Diff (Basic)"].map(|syntax| (syntax.to_string(), off(&[AutoEdits::TRIM])));
    markdown.into_iter().chain(diff).collect()
}

fn built_in_in(syntax: &str, name: &str) -> Option<Value> {
    built_in_by_syntax().get(syntax)?.get(name).cloned()
}

/// What is said that is not built in.
fn beyond_built_in(said: &BySyntax) -> BySyntax {
    let mut own = said.clone();
    for (syntax, answers) in built_in_by_syntax() {
        for (name, value) in answers {
            if said.get(&syntax).and_then(|said| said.get(&name)) == Some(&value) {
                put_in(&mut own, &syntax, &name, None);
            }
        }
    }
    own
}

/// Put one answer in, or take it out, and with it a syntax left saying nothing.
fn put_in(by_syntax: &mut BySyntax, syntax: &str, name: &str, value: Option<Value>) {
    let said = by_syntax.entry(syntax.to_string()).or_default();
    match value {
        Some(value) => {
            said.insert(name.to_string(), value);
        }
        None => {
            said.remove(name);
        }
    }
    if said.is_empty() {
        by_syntax.remove(syntax);
    }
}

/// Whether a syntax may say this of this setting.
fn is_answer(name: &str, value: &Value) -> bool {
    SAID_BY_SYNTAX.contains(&name)
        && serde_json::from_value::<Settings>(Value::Object([(name.to_string(), value.clone())].into_iter().collect())).is_ok()
}

/// What a file says of each syntax over what is said already, and what is wrong
/// with it.
fn say_over(said: &mut serde_json::Map<String, Value>, more: serde_json::Map<String, Value>) -> Vec<String> {
    let mut errors = Vec::new();
    for (syntax, answers) in more {
        let Value::Object(answers) = answers else {
            errors.push(format!("{syntax} in {BY_SYNTAX} is not a set of settings"));
            continue;
        };
        for (name, value) in &answers {
            if !SAID_BY_SYNTAX.contains(&name.as_str()) {
                errors.push(format!("{name} cannot be set for {syntax} alone"));
            } else if !is_answer(name, value) {
                errors.push(format!("{name} of {syntax} cannot be {value}"));
            }
        }
        match said.get_mut(&syntax) {
            Some(Value::Object(held)) => held.extend(answers),
            _ => {
                said.insert(syntax, Value::Object(answers));
            }
        }
    }
    errors
}

/// The settings in force, and what they come to in each syntax that has answers
/// of its own: worked out when first asked, and again once anything is changed.
#[derive(Default)]
pub struct Preferences {
    settings: Settings,
    in_syntax: std::sync::OnceLock<std::collections::BTreeMap<String, Settings>>,
}

impl Preferences {
    /// What a file of this syntax goes by.
    pub fn of(&self, syntax: Option<&str>) -> &Settings {
        let resolved = || self.settings.by_syntax.keys().map(|syntax| (syntax.clone(), self.settings.in_syntax(syntax))).collect();
        syntax.and_then(|syntax| self.in_syntax.get_or_init(resolved).get(syntax)).unwrap_or(&self.settings)
    }
}

impl std::ops::Deref for Preferences {
    type Target = Settings;

    fn deref(&self) -> &Settings {
        &self.settings
    }
}

impl std::ops::DerefMut for Preferences {
    fn deref_mut(&mut self) -> &mut Settings {
        self.in_syntax.take();
        &mut self.settings
    }
}

/// What a file is indented with, as far as somebody has said: its own lines,
/// its project, or whoever chose by hand. `None` is nobody.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SyntaxIndent {
    /// Tabs, or spaces. See [`crate::state::document::detect_indent`].
    pub tabs: Option<bool>,
    /// How wide a tab is drawn, and how many spaces a step is.
    pub width: Option<usize>,
}

impl SyntaxIndent {
    /// This, and what `other` says where this says nothing.
    pub fn or(self, other: SyntaxIndent) -> SyntaxIndent {
        SyntaxIndent { tabs: self.tabs.or(other.tabs), width: self.width.or(other.width) }
    }

    /// Nothing said, which is an entry not worth keeping in the file.
    pub fn is_empty(&self) -> bool {
        self.tabs.is_none() && self.width.is_none()
    }
}

/// What a keystroke or a save in one document is allowed to do by itself:
/// follow the language's indentation rules on Return, move a line that closes
/// a block as it is typed, carry a list marker down, end the file on save.
///
/// Read by [`Settings::auto_edits`] from the settings of the file's syntax, and passed into the edit path the way the tab width and the
/// word separators are — so the question "is this on here" is asked once, at
/// the top, rather than by every place that acts on it.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct AutoEdits {
    /// Return follows the language's `.tmPreferences`.
    pub indent: bool,
    /// A closing token typed moves its line to the column it belongs in.
    pub dedent: bool,
    /// Return between a pair gives the closing one a line of its own.
    pub close_blocks: bool,
    /// Brackets and quotes typed in pairs, stepped over and wrapped round.
    pub pairs: bool,
    /// An unclosed bracket at the end of a line indents the line after it.
    pub brackets: bool,
    /// Text laid out for where it lands is laid out by the language's rules.
    pub reindent_paste: bool,
    /// Return carries a list marker down.
    pub lists: bool,
    /// Return carries the mark of a comment down.
    pub comments: bool,
    /// A bracket typed under the lines it closes puts them a step inside it.
    pub closed_block: bool,
    /// A save gives a file with no final terminator one.
    pub final_newline: bool,
    /// A save takes the blanks off the ends of lines.
    pub trim: bool,
}

impl AutoEdits {
    /// The names of the settings each of these is.
    pub const INDENT: &'static str = "auto_indent";
    pub const DEDENT: &'static str = "auto_dedent";
    pub const CLOSE_BLOCKS: &'static str = "auto_close_blocks";
    pub const PAIRS: &'static str = "auto_close_brackets";
    pub const BRACKETS: &'static str = "indent_brackets";
    pub const REINDENT_PASTE: &'static str = "reindent_paste";
    pub const LISTS: &'static str = "continue_lists";
    pub const COMMENTS: &'static str = "continue_comments";
    pub const CLOSED_BLOCK: &'static str = "indent_closed_block";
    pub const FINAL_NEWLINE: &'static str = "ensure_newline_at_eof_on_save";
    pub const TRIM: &'static str = "trim_trailing_whitespace_on_save";
    /// All of them, in the order they are offered, grouped by what sets them
    /// off: what Return does by itself, what typing a closing token does, what
    /// a paste does, what a save does. A menu draws a rule between the groups
    /// and a list ignores them, so the order and the grouping are said once
    /// here rather than once per place that offers them.
    pub const GROUPS: &'static [&'static [&'static str]] = &[
        &[Self::INDENT, Self::BRACKETS, Self::CLOSE_BLOCKS, Self::LISTS, Self::COMMENTS],
        &[Self::DEDENT, Self::CLOSED_BLOCK, Self::PAIRS],
        &[Self::REINDENT_PASTE],
        &[Self::TRIM, Self::FINAL_NEWLINE],
    ];

    /// A switch as a row says it: `auto_indent` is "Auto Indent".
    pub fn caption(name: &str) -> &str {
        match name {
            Self::INDENT => "Auto Indent",
            Self::DEDENT => "Auto Dedent",
            Self::CLOSE_BLOCKS => "Close Blocks on Return",
            Self::PAIRS => "Close Brackets and Quotes",
            Self::BRACKETS => "Indent After a Bracket",
            Self::REINDENT_PASTE => "Reindent Pasted Text",
            Self::LISTS => "Continue Lists",
            Self::COMMENTS => "Continue Comments",
            Self::CLOSED_BLOCK => "Indent a Block When It Is Closed",
            Self::TRIM => "Trim Trailing Whitespace on Save",
            Self::FINAL_NEWLINE => "Final Newline on Save",
            other => other,
        }
    }

    /// The answer for the switch of this name, `None` for a name that is none.
    pub fn get(&self, name: &str) -> Option<bool> {
        Some(match name {
            Self::INDENT => self.indent,
            Self::DEDENT => self.dedent,
            Self::CLOSE_BLOCKS => self.close_blocks,
            Self::PAIRS => self.pairs,
            Self::BRACKETS => self.brackets,
            Self::REINDENT_PASTE => self.reindent_paste,
            Self::LISTS => self.lists,
            Self::COMMENTS => self.comments,
            Self::CLOSED_BLOCK => self.closed_block,
            Self::FINAL_NEWLINE => self.final_newline,
            Self::TRIM => self.trim,
            _ => return None,
        })
    }

    /// Everything on: what the editor does until something says otherwise, and
    /// what every test that is not about this wants. Only the tests name it —
    /// the running editor resolves the answer out of the settings instead.
    #[cfg(test)]
    pub const ALL: AutoEdits = AutoEdits {
        indent: true,
        dedent: true,
        close_blocks: true,
        pairs: true,
        brackets: true,
        reindent_paste: true,
        lists: true,
        comments: true,
        closed_block: true,
        final_newline: true,
        trim: true,
    };
}

impl Settings {
    /// The tools there are on this system.
    pub fn tools_here(&self) -> impl Iterator<Item = &Tool> {
        self.tools.iter().filter(|tool| tool.platform.is_none_or(|platform| platform == Platform::HERE))
    }

    /// What the colourer reads as embedded code.
    pub fn embeds(&self) -> crate::syntax::embed::Embeds {
        crate::syntax::embed::Embeds {
            doc_examples: self.doc_examples,
            jsdoc_types: self.jsdoc_types,
            language_comments: self.language_comments,
            template_tags: self.template_tags.as_slice().into(),
            over_definition: self.embed_over_definition,
        }
    }

    /// What the file of settings and the built-in ones say of this in one syntax.
    pub fn said_in(&self, syntax: &str, name: &str) -> Option<&Value> {
        self.by_syntax.get(syntax)?.get(name)
    }

    /// Whether that is somebody's doing, and not what the editor ships with.
    pub fn is_moved_in(&self, syntax: &str, name: &str) -> bool {
        self.said_in(syntax, name) != built_in_in(syntax, name).as_ref()
    }

    /// Say it for one syntax. `None` leaves it to what is built in for that
    /// syntax, and else to the setting itself.
    pub fn say_in(&mut self, syntax: &str, name: &str, value: Option<Value>) {
        put_in(&mut self.by_syntax, syntax, name, value.or_else(|| built_in_in(syntax, name)));
    }

    /// Turn a switch the other way in one syntax, and hand back what it came
    /// to. Nothing is said where that is what the setting says anyway, so the
    /// syntax follows it from then on.
    pub fn flip_in(&mut self, syntax: &str, name: &str) -> Option<bool> {
        let switch = |settings: &Settings| serde_json::to_value(settings).ok()?.get(name)?.as_bool();
        let on = !switch(&self.in_syntax(syntax))?;
        let is_said = switch(self)? != on || built_in_in(syntax, name).is_some();
        self.say_in(syntax, name, is_said.then_some(Value::Bool(on)));
        Some(on)
    }

    /// The settings with what is said for one syntax over them, but for what is
    /// no answer to the setting it names.
    fn in_syntax(&self, syntax: &str) -> Settings {
        let (Some(said), Ok(Value::Object(mut answers))) = (self.by_syntax.get(syntax), serde_json::to_value(self)) else {
            return self.clone();
        };
        answers.extend(said.iter().filter(|(name, value)| is_answer(name, value)).map(|(name, value)| (name.clone(), value.clone())));
        serde_json::from_value::<Settings>(Value::Object(answers)).map_or_else(|_| self.clone(), Settings::clamped)
    }

    /// How the folders of the sidebar are listed.
    pub fn order(&self) -> crate::state::filetree::Order {
        crate::state::filetree::Order { by: self.tree_order, is_mixed: !self.tree_folders_first, is_by_digit: !self.tree_natural_numbers }
    }

    /// Which automatic edits a keystroke or a save may make, asked of the
    /// settings of the document's syntax.
    pub fn auto_edits(&self) -> AutoEdits {
        AutoEdits {
            indent: self.auto_indent,
            dedent: self.auto_dedent,
            close_blocks: self.auto_close_blocks,
            pairs: self.auto_close_brackets,
            brackets: self.indent_brackets,
            reindent_paste: self.reindent_paste,
            lists: self.continue_lists,
            comments: self.continue_comments,
            closed_block: self.indent_closed_block,
            final_newline: self.ensure_newline_at_eof_on_save,
            trim: self.trim_trailing_whitespace_on_save,
        }
    }

    /// The defaults, then the user's two files on top of them.
    ///
    /// Two files, one struct: `settings.json` is the application — the window,
    /// the sidebar, the pointer, the desktop — and `editor.json` is the code,
    /// which is the half a person tunes while they are working. Nothing in the
    /// program cares which file a preference came from, and neither does the
    /// struct; the only thing that knows is the pair of tables at the bottom
    /// of this file, which is also what writes them back.
    ///
    /// A file that will not parse says nothing new: its half of `last` stands,
    /// and so does the other file — and see [`Read::unreadable`] for the half
    /// of that sentence which is about not losing the file as well. A *value*
    /// that will not parse loses only itself — see `super::salvage`.
    pub fn load(last: &Settings) -> Read {
        // The IO, and nothing else: what each of the two files holds, or the
        // reason it could not be said. Everything that decides anything is in
        // `from_files`, which takes text and no paths — so what happens to a
        // file with a missing comma in it is a question a test can ask without
        // a user folder to put one in.
        let read = |path: Option<std::path::PathBuf>| {
            let path = path?;
            let text = match std::fs::read_to_string(&path) {
                Ok(text) => Ok(text),
                // No file is not a failure: it is a user who has changed
                // nothing, and the defaults stand. A file that is there and will not open is — a
                // permission the editor has not got is not a file it may
                // rewrite either.
                Err(_) if !path.exists() => return None,
                Err(err) => Err(err.to_string()),
            };
            Some((path, text))
        };
        Settings::from_files(
            [super::SETTINGS, super::SETTINGS_OS, super::EDITOR, super::EDITOR_OS]
                .map(|name| read(super::path_for(name)))
                .into_iter()
                .flatten(),
            last,
        )
    }

    /// The defaults, then each file's answers on top of them, in order.
    ///
    /// Takes what each file *said* — its text, or why it could not be read —
    /// so that the whole of the decision is here and none of it is in a
    /// filesystem. `load` is the only caller outside the tests, and it is the
    /// IO.
    pub fn from_files(
        files: impl IntoIterator<Item = (std::path::PathBuf, Result<String, String>)>,
        last: &Settings,
    ) -> Read {
        // The file's own name, which is what the user has open in front of
        // them — never the whole path, which says where the install is and
        // nothing about what is wrong.
        let name_of = |path: &std::path::Path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string())
        };
        let mut errors = Vec::new();
        let mut unreadable = Vec::new();
        let (Ok(serde_json::Value::Object(mut base)), Ok(last)) = (serde_json::to_value(Settings::default()), serde_json::to_value(last))
        else {
            return Read { settings: Settings::default(), errors, unreadable };
        };
        for (path, text) in files {
            let name = name_of(&path);
            let user = match text.and_then(|text| super::jsonc::from_str(&text).map_err(|err| err.to_string())) {
                Ok(serde_json::Value::Object(user)) => Ok(user),
                Ok(_) => Err("not a set of settings".to_string()),
                Err(err) => Err(err),
            };
            let user = match user {
                Ok(user) => user,
                Err(why) => {
                    errors.push(format!("{name}: {why}"));
                    unreadable.push(path);
                    let is_editor = [super::EDITOR, super::EDITOR_OS].into_iter().any(|of| super::file_name(of) == name);
                    let docs = if is_editor { EDITOR_DOCS } else { APP_DOCS };
                    let held = docs.iter().filter_map(|(field, _)| Some((field.to_string(), last.get(*field)?.clone())));
                    base.extend(held);
                    continue;
                }
            };
            for (key, value) in user {
                // A name this build does not know is dropped rather than kept:
                // it would only be handed to a deserialiser that refuses it,
                // taking the settings that *are* understood down with it.
                match (base.get_mut(&key), value) {
                    // One syntax and one answer at a time: saying something of
                    // one leaves what was said of the others.
                    (Some(Value::Object(said)), Value::Object(more)) if key == BY_SYNTAX => {
                        errors.extend(say_over(said, more).into_iter().map(|why| format!("{name}: {why}")));
                    }
                    (Some(held), value) => *held = value,
                    (None, _) => {}
                }
            }
        }
        let settings = match serde_json::from_value::<Settings>(serde_json::Value::Object(base.clone())) {
            Ok(settings) => settings.clamped(),
            // Something in there is not what it is supposed to be — a word
            // where a number goes, a number where a name goes. Rather than
            // hand back the defaults and quietly undo every preference the
            // user has, work out which entries are at fault and keep the rest.
            //
            // Not `unreadable`: the file parsed, so every entry in it is known
            // and the ones that survive are written back the way they came in.
            // Only the bad value is dropped, and saying so is what tells the
            // user which one it was.
            Err(err) => {
                errors.push(format!("settings: {err}"));
                super::salvage::<Settings>(base).clamped()
            }
        };
        Read { settings, errors, unreadable }
    }

    /// Write both files back, each holding only what differs from the
    /// defaults. Hands back what it wrote, path by path, so the
    /// caller can record what each file now holds: the watcher is about to
    /// report these writes, and recognising them by their contents is what
    /// keeps the editor from reading its own answer back.
    ///
    /// `keep` names files that must be left exactly as they are — the ones the
    /// last read could not parse ([`Read::unreadable`]). Nothing in this struct
    /// came from such a file, so writing it would be writing the defaults over
    /// whatever the user has in there, and the sixth rule says a read of one of
    /// our files may never undo something the user did. A file that is skipped
    /// is not an error and is not reported: the complaint about why it could
    /// not be read has already been said once, and repeating it every time a
    /// preference moves is the noise the status line is not for.
    pub fn save(&self, keep: &[std::path::PathBuf]) -> Result<Vec<(std::path::PathBuf, String)>, String> {
        let mut wrote = Vec::new();
        for (name, of_system, docs) in [(super::SETTINGS, super::SETTINGS_OS, APP_DOCS), (super::EDITOR, super::EDITOR_OS, EDITOR_DOCS)] {
            let path = super::path_for(name).ok_or("no config directory")?;
            let over = super::path_for(of_system).ok_or("no config directory")?;
            if !keep.contains(&path) && !keep.contains(&over) {
                wrote.extend(self.save_in((name, path), (of_system, over), docs)?);
            }
        }
        Ok(wrote)
    }

    /// The answers of one file and the one of this system read over it. What
    /// that one says is changed there, and stays said there whatever it becomes.
    fn save_in(
        &self,
        (name, path): (&str, std::path::PathBuf),
        (of_system, over): (&str, std::path::PathBuf),
        docs: &[(&str, &str)],
    ) -> Result<Vec<(std::path::PathBuf, String)>, String> {
        let mut wrote = Vec::new();
        let defaults = Settings { by_syntax: BySyntax::new(), ..Settings::default() };
        // What is built in for a syntax is left to the binary, like a default.
        let mut shared = Settings { by_syntax: beyond_built_in(&self.by_syntax), ..self.clone() };
        let said = std::fs::read_to_string(&over).ok().filter(|text| !super::jsonc::strip(text).trim().is_empty());
        let mut docs = docs.to_vec();
        if let Some(said) = said {
            let entries: serde_json::Map<String, serde_json::Value> = super::jsonc::from_str(&said).map_err(|err| format!("{of_system}: {err}"))?;
            let here: Vec<_> = docs.extract_if(.., |(field, _)| entries.contains_key(*field)).collect();
            let mut held = Settings::from_files([(over.clone(), Ok(said.clone()))], &defaults).settings;
            let mut own = self.clone();
            if let Some(answers) = entries.get(BY_SYNTAX).and_then(|said| serde_json::from_value::<BySyntax>(said.clone()).ok()) {
                // Each answer of a syntax is a line of its own to the two files.
                docs.extend(here.iter().filter(|(field, _)| *field == BY_SYNTAX));
                let below = std::fs::read_to_string(&path).unwrap_or_default();
                let below = beyond_built_in(&Settings::from_files([(path.clone(), Ok(below))], &defaults).settings.by_syntax);
                own.by_syntax = answers.iter().map(|(syntax, said)| (syntax.clone(), self.now_said(syntax, said))).collect();
                for (syntax, name) in answers.iter().flat_map(|(syntax, said)| said.keys().map(move |name| (syntax, name))) {
                    put_in(&mut shared.by_syntax, syntax, name, below.get(syntax).and_then(|said| said.get(name)).cloned());
                }
                held.by_syntax = answers;
            }
            let text = super::changed_answers(&said, &own, &held, None, &here).map_err(|err| format!("{of_system}: not written: {err}"))?;
            if text != said {
                wrote.push((over.clone(), super::write_user(Some(over), &text)?));
            }
        }
        // Nothing to say and no file to say it in: the exit path writes
        // whatever happened, and a file of nothing is not worth making.
        if path.exists() || super::overrides(name, &shared, &defaults, &docs)? != super::overrides(name, &defaults, &defaults, &docs)? {
            let text = super::save_answers(name, Some(path.clone()), &shared, &defaults, &docs, |text| {
                let held = Settings::from_files([(path.clone(), Ok(text.to_string()))], &defaults).settings;
                Settings { by_syntax: beyond_built_in(&held.by_syntax), ..held }
            })?;
            wrote.push((path, text));
        }
        Ok(wrote)
    }

    /// These answers of a syntax, as they are now. One nobody says any more is
    /// what the setting says.
    fn now_said(&self, syntax: &str, answers: &serde_json::Map<String, Value>) -> serde_json::Map<String, Value> {
        let everywhere = serde_json::to_value(self).unwrap_or_default();
        let now = |name: &String| self.said_in(syntax, name).or_else(|| everywhere.get(name)).cloned();
        answers.iter().map(|(name, was)| (name.clone(), now(name).unwrap_or_else(|| was.clone()))).collect()
    }

    /// The color scheme of a look.
    pub fn scheme(&self, shade: Shade) -> &str {
        match shade {
            Shade::Dark => &self.color_scheme,
            Shade::Light => &self.color_scheme_light,
        }
    }

    pub fn set_scheme(&mut self, shade: Shade, name: String) {
        *match shade {
            Shade::Dark => &mut self.color_scheme,
            Shade::Light => &mut self.color_scheme_light,
        } = name;
    }

    /// What that answer is called in the file.
    pub fn scheme_field(shade: Shade) -> &'static str {
        match shade {
            Shade::Dark => "color_scheme",
            Shade::Light => "color_scheme_light",
        }
    }

    /// Hand-edited numbers are not to be trusted with the layout.
    pub fn clamped(mut self) -> Settings {
        self.font_weight = self.font_weight.clamp(*FONT_WEIGHT.start(), *FONT_WEIGHT.end());
        self.font_size = self.font_size.clamp(*FONT_SIZE.start(), *FONT_SIZE.end());
        self.tab_width = self.tab_width.clamp(*TAB_WIDTHS.start(), *TAB_WIDTHS.end());
        self.zoom = self.zoom.clamp(*ZOOM.start(), *ZOOM.end());
        // Faster than this the caret strobes; slower and it reads as broken.
        if self.caret_blink_ms > 0 {
            self.caret_blink_ms = self.caret_blink_ms.clamp(200, 10_000);
        }
        // Below a fifth of a second the pointer flickers back between two
        // words; an hour of it hidden is the same as forever, and the pointer
        // comes back on the first movement either way.
        if self.pointer_hide_ms > 0 {
            self.pointer_hide_ms = self.pointer_hide_ms.clamp(200, 3_600_000);
        }
        // A pair is two characters, so an odd tail is half a pair and means
        // nothing; and a scan of nothing finds nothing, while one of the whole
        // rope is what this number exists to prevent.
        if !self.bracket_pairs.chars().count().is_multiple_of(2) {
            let keep: String = self.bracket_pairs.chars().collect();
            let n = keep.chars().count() - 1;
            self.bracket_pairs = keep.chars().take(n).collect();
        }
        self.match_scan_limit = self.match_scan_limit.clamp(64, 1_000_000);
        // A place no lines high is nowhere, and one taller than any file is
        // the whole file — past which the number stops meaning anything.
        self.place_lines = self.place_lines.clamp(1, 100_000);
        // Longer than this and nothing but an edit or a jump is ever kept,
        // which is what a very large number already says.
        self.place_dwell_ms = self.place_dwell_ms.min(3_600_000);
        // Past this it is no longer a margin, it is centring the caret — which
        // is what "centre" is for. The view bounds it again by half its own
        // height, since a margin taller than the window has no answer at all.
        self.scroll_off = self.scroll_off.min(100);
        self.sticky_header_lines = self.sticky_header_lines.clamp(*STICKY_HEADER_LINES.start(), *STICKY_HEADER_LINES.end());
        self
    }
}

#[derive(Copy, Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Linux,
    MacOs,
    Windows,
}

impl Platform {
    pub const HERE: Platform = if cfg!(windows) {
        Platform::Windows
    } else if cfg!(target_os = "macos") {
        Platform::MacOs
    } else {
        Platform::Linux
    };
}

/// A program run on a file: what to call it, and its command line.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tool {
    pub name: String,
    pub argv: Vec<String>,
    /// The system it is for, and the only one it is offered on. All, unsaid.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub platform: Option<Platform>,
}

/// What starts the placeholder of a file the tool makes, its extension after it.
const NEW: &str = "{new.";

impl Tool {
    /// Into a new file beside what is zipped, links kept as links.
    fn make_zip(platform: Platform) -> Tool {
        let argv: &[&str] = match platform {
            Platform::Linux | Platform::MacOs => &["zip", "-q", "-r", "-y", "{new.zip}", "--", "{name}"],
            // In full: another `tar` ahead of it on the `PATH` makes no zip.
            Platform::Windows => &["C:\\Windows\\System32\\tar.exe", "-a", "-c", "-f", "{new.zip}", "--", "{name}"],
        };
        Tool { name: "Make Zip".into(), argv: argv.iter().map(|word| word.to_string()).collect(), platform: Some(platform) }
    }

    /// The extension of the file it makes, where it asks for a name for one.
    pub fn makes(&self) -> Option<&str> {
        self.argv.iter().find_map(|arg| arg.split_once(NEW)?.1.split_once('}')).map(|(extension, _)| extension)
    }

    /// The command line for one file, each placeholder replaced as a whole
    /// argument's text; with none, the path goes last. `made` is the name found
    /// for the file it [`makes`](Self::makes).
    pub fn argv_for(&self, path: &std::path::Path, made: Option<&std::path::Path>) -> Vec<String> {
        let mut fill: Vec<(String, String)> = vec![
            ("{path}".into(), path.display().to_string()),
            ("{dir}".into(), path.parent().map(|d| d.display().to_string()).unwrap_or_default()),
            ("{name}".into(), path.file_name().unwrap_or_default().to_string_lossy().into_owned()),
            ("{url}".into(), crate::state::paths::file_url(path)),
        ];
        let mut placed = self.argv.iter().any(|arg| fill.iter().any(|(key, _)| arg.contains(key.as_str())));
        if let (Some(extension), Some(made)) = (self.makes(), made) {
            fill.push((format!("{NEW}{extension}}}"), made.display().to_string()));
        }
        let mut argv: Vec<String> = self.argv.iter().map(|arg| filled(arg, &fill)).collect();
        placed |= argv.is_empty();
        if !placed {
            argv.push(path.display().to_string());
        }
        argv
    }
}

/// `arg` with each placeholder replaced once: a file may be named like one.
fn filled(arg: &str, fill: &[(String, String)]) -> String {
    let mut out = String::new();
    let mut rest = arg;
    while let Some(at) = rest.find('{') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        match fill.iter().find(|(key, _)| rest.starts_with(key.as_str())) {
            Some((key, value)) => {
                out.push_str(value);
                rest = &rest[key.len()..];
            }
            None => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

/// Every setting that is about the **application**, in the order
/// `settings/settings.json` lists them, and the one line each gets above it.
///
/// The split from [`EDITOR_DOCS`] is what puts a preference in one file rather
/// than the other, and it is the only thing that does: the struct is one
/// struct, because a preference is a preference wherever it is written down.
/// What decides is who is being asked — this is the window, the sidebar, the
/// desktop, the pointer; the other is the text.
///
/// The list is checked against the struct by a test, so a new preference that
/// nobody described does not compile past `cargo test` — a setting the user
/// cannot find out the meaning of is a setting they will not touch.
pub const APP_DOCS: &[(&str, &str)] = &[
    ("zoom", "Scale of the whole interface, text and spacing together."),
    ("background_tasks", "Which of the editor's own jobs, such as a language server indexing, are in the progress list and the log: \"never\" for none, \"slow\" for those that take a moment, \"always\" for the quickest too."),
    ("appearance", "Look of the window and the code: \"dark\", \"light\", or \"system\" to follow the desktop. The dark one uses colors.json and color_scheme, the light one colors-light.json and color_scheme_light."),
    ("close_to_last_used", "After closing the tab in front, go to the last tab used before it. Off, go to the one beside it."),
    ("window_title", "What the title of a window says, which the task switcher shows: \"{file}\" is the name on the tab, \"{path}\" the whole path of the file and \"{folder}\" the first folder in the sidebar. One with nothing to say goes, with the signs next to it. Window Title in the palette offers a few."),
    ("sidebar_side", "Side of the window the sidebar is on: \"left\" or \"right\"."),
    ("sidebar_visible", "Show the sidebar. A window where it was shown or hidden by hand keeps its own answer."),
    ("tree_animation", "Slide the rows of the file tree into place when a folder is expanded or collapsed. Off, they move at once."),
    ("tree_sticky_parents", "Keep the parent folders of the rows on screen pinned to the top of the sidebar while it scrolls."),
    ("tree_order", "What the rows of a folder in the sidebar are in order of: \"name\", \"extension\", or \"modified\" for the last written first. The button over the file tree has these too."),
    ("tree_folders_first", "Show the folders in the sidebar before the files. Off, they are among them."),
    ("tree_natural_numbers", "Put the numbers in the names in the sidebar in their order, image2 before image10. Off, a digit at a time."),
    ("status_line_number", "Show the number of the line the caret is on, on the status line. Right-click the line to choose."),
    ("status_column_number", "Show the column the caret is in, on the status line."),
    ("status_selection", "Show how many characters are selected, while any are, on the status line."),
    ("status_carets", "Show how many carets there are, when there is more than one, on the status line."),
    ("status_line_count", "Show how many lines the file has, and how many of them are selected, on the status line."),
    ("status_file_size", "Show the size of the file, on the status line."),
    ("status_messages", "Show what the editor last said on the status line, errors included. The keys of an unfinished shortcut are always shown."),
    ("status_progress", "Show the circle that lights up while the editor is working on something, on the status line. Click it for what is running, with a way to stop it, and what last did."),
    ("status_problems", "Show the counts of errors, warnings and notices, and the button that checks the whole project, on the status line."),
    ("status_language_server", "Show when the file's language server is stopped, failed or not installed, on the status line."),
    ("status_branch", "Show the git branch the file is on, on the status line."),
    ("status_indentation", "Show what the file indents with, its line endings, and its encoding when that is not UTF-8, on the status line."),
    ("status_syntax", "Show the syntax the file is colored with, on the status line."),
    ("status_picture_dimensions", "Show how many pixels wide and high a picture is, on the status line."),
    ("status_picture_zoom", "Show how large a picture is drawn, 100% being a pixel of it to one of the screen, on the status line."),
    ("status_picture_type", "Show what kind of file a picture is, on the status line."),
    ("smooth_scrolling", "Animate wheel scrolling, in the editor and in every list, menu and panel. Off, each notch jumps."),
    ("pointer_hide_ms", "How long the mouse pointer stays hidden after a keystroke, in milliseconds. Moving it brings it back at once. 0 never hides it."),
    ("web_search", "Address used by Search the Web, opened in the browser. {query} is replaced with the selected words, escaped for a URL."),
    ("binary_files", "What happens when you open a file that is not text, nor a picture, which a tab shows: \"desktop\" opens it with the system's default application, \"open\" shows its bytes here, a picture's too, \"refuse\" only says so."),
    ("browser", "Program used by Open in Browser, such as \"firefox\" or \"chromium\". Empty uses the system's default."),
    ("tools", "Programs to run on a file or folder, offered by name under Run Tool…: [{\"name\": \"Lint\", \"argv\": [\"eslint\", \"{path}\"]}]. In each argument {path}, {dir}, {name} and {url} are the file's; with none of them the path goes last. {new.zip} is a name for a file to make: beside it, with that extension, and never one that is taken. It runs in the file's folder. A tool with a \"platform\", \"linux\", \"macos\" or \"windows\", is offered on that one only, so one name can be a tool of its own on each. Bound by name with run_tool and {\"name\": \"Lint\"}."),
    ("window_decorations", "Use the desktop's title bar. Off, the tab bar takes its place and carries the window buttons, which on a Mac are the system's own. Some desktops, such as GNOME on Wayland, draw no title bar either way. Changing it restarts the editor."),
    ("display_server", "Display server to use, on Linux only: \"wayland\", \"x11\", or null for the session's own. Only needed when a compositor misbehaves; \"x11\" on a Wayland session runs through XWayland, with its scaling. Changing it restarts the editor."),
];

/// And every setting that is about the **code**: what the editor draws, how it
/// draws it, and what typing in it does. `settings/editor.json`.
pub const EDITOR_DOCS: &[(&str, &str)] = &[
    ("font_size", "Size of the text in the editor, in points."),
    ("tab_width", "How many columns wide a tab character is drawn, and how many spaces Tab types. A file already indented with spaces says how many itself."),
    ("indent_with_tabs", "Type tabs rather than spaces in a file with nothing indented in it yet. One that has goes on as it is."),
    ("font", "Font used for text: the name of an installed font, a file in fonts/, or a path to one. A file that holds several takes a number after it: \"msyh.ttc#2\" is its second. Empty uses the built-in font. Characters it lacks are drawn with the built-in fonts."),
    ("font_weight", "Weight of that font: 400 is regular, 700 is bold. The nearest one the font has is used. The built-in font has only one."),
    ("font_fallback", "Font for characters neither that font nor the built-in ones have, such as Chinese, named the same way. Empty lets the system choose."),
    ("rulers", "Columns to draw a vertical line at, one number per line, for example [80, 100] in the file. The color is the color scheme's. Empty draws none."),

    ("word_wrap", "Wrap long lines to the width of the view instead of scrolling sideways. Can be changed per view."),
    ("minimap", "Show a miniature of the document at the edge of the view, in place of the scrollbar. Can be changed per view."),
    ("minimap_scrollbar", "Show the scrollbar beside the minimap too. A view without a minimap always has one."),
    ("minimap_border", "Draw a line above and below the visible part of the minimap, in the accent color."),
    ("current_line", "Highlight the lines that have a caret or part of a selection. Can be changed per view."),
    ("show_whitespace", "Show spaces as dots and tabs as arrows. Invisible characters such as a zero-width space are always marked. Can be changed per view."),
    ("show_changes", "Mark the lines that are not as git has them staged, in the gutter, on the minimap and on the scrollbar. Rest the pointer on a mark in the gutter to stage the change or put back what git has. Can be changed per view."),
    ("indent_guides", "Draw a thin line at each level of indentation. Can be changed per view."),
    ("show_gutter", "Show the gutter, the strip left of the text that holds the line numbers. Can be changed per view."),
    ("show_line_numbers", "Show line numbers in the gutter. Can be changed per view."),
    ("sticky_headers", "Keep the first line of each enclosing block, such as a function or class, pinned above the text while it scrolls. Click one to go there. Can be changed per view."),
    ("inlay_hints", "Show the types a language server infers, dimmed at the end of the line. Some servers must be told to send them, under \"settings\" in lsp.json. Can be changed per view."),
    ("semantic_colors", "Color names by what the language server says they are, such as a parameter, a constant or a type. Only kinds the color scheme has a color for change. Can be changed per view."),
    ("sticky_header_lines", "Most lines sticky_headers may pin. In deeper nesting the innermost are kept. Never more than half the view. Can be changed per view, by dragging the line under them."),
    ("folding", "Allow blocks to be folded, with arrows beside the line numbers. Turning it off unfolds everything. Can be changed per view."),
    ("gutter_diagnostics", "Show an error or warning icon in the gutter beside lines the language server reports. The underline in the text is always drawn."),
    ("color_scheme", "Colors of the code and the page behind it: a .tmTheme or .sublime-color-scheme from color-schemes/, or a built-in one. Add \" (original)\" to the name to ignore your customization of it. Colors of the rest of the window are in colors.json."),
    ("color_scheme_light", "The same, while the light look is in use."),
    ("warm_syntaxes", "Syntaxes to load at startup, by the name in the status bar, so the first file in one is colored at once. Each one uses a megabyte or two of memory."),
    ("doc_examples", "Color the code in fenced examples inside doc comments, such as JSDoc, rustdoc and docstrings. The language is the one the fence names, or the file's own."),
    ("jsdoc_types", "Color the types in JSDoc tags, such as `@param {string|Foo} name`, as TypeScript, in JavaScript and TypeScript files."),
    ("language_comments", "Color a string as the language named by a `language=sql` comment on the line above it, or before it on the same line. JetBrains editors read the same comments."),
    ("template_tags", "Tagged templates to color as another language, one `tag=Syntax` per line, with the syntax's name as in the status bar. The tag is the word before the backtick, the first word of a chain such as `styled.div`, or a `/* graphql */` comment. Tags the JavaScript syntax already colors (css, html, js, json, sql) are left to it unless embed_over_definition is on."),
    ("embed_over_definition", "Let the settings above for doc examples, JSDoc types, tagged templates and `language=` strings replace the coloring the syntax definition already gives them."),
    ("scroll_past_end", "Allow scrolling past the last line, until the end of the file is in the middle of the view. Popups never do."),
    ("scroll_off", "Lines to keep visible above and below the caret. 0 scrolls only when the caret would leave the view."),
    ("caret_blink_ms", "Length of one full blink of the caret, in milliseconds. 0 stops it blinking."),
    ("caret_blink_smooth", "Fade the caret in and out as it blinks. Off, it switches on and off."),
    ("caret_style", "Shape of the caret: \"thin\" is a hairline, \"line\" a wider bar, \"block\" covers the character, \"underline\" sits under it."),
    ("popup_current_line", "Highlight the caret's line in popups too."),
    ("completion_icons", "Show an icon for the kind of each completion, such as a function, field or module, in the color that kind has in the code."),
    ("auto_close_tags", "Write the closing tag when you type the > of an opening one. Works in every language by reading the text alone, so it can mistake a < b && c > for a tag."),
    ("rename_tags", "Rename the closing tag as you edit the name of an opening one, and the other way round."),
    ("paste_indents", "Make Ctrl+V adjust pasted text to the indentation of the line it lands on. Off, it pastes exactly what was copied. Paste And Indent and Paste Plain are always available as commands."),
    ("auto_indent", "Indent new lines by the language's rules when you press Return. Off, a new line starts where the one above does."),
    ("auto_dedent", "Move a line back to its block's column when you type what closes the block, such as }, case or else."),
    ("drag_text", "Move what is selected by dragging it, and take text dragged here from another program. Held as it is let go of, Ctrl (Option on a Mac) leaves a copy instead. Off, a press on a selection always starts a new one."),
    ("auto_close_brackets", "Type the closing bracket or quote along with the opening one. Typing the closer steps over it, Backspace in an empty pair removes both, and typing an opener over a selection wraps it. Quotes are paired only where they start a string."),
    ("auto_close_blocks", "Put the closing bracket on its own line when you press Return between a pair."),
    ("indent_brackets", "Indent the next line after one that ends with an unclosed bracket. The language decides which brackets count."),
    ("reindent_paste", "Lay out text pasted with indentation by the language's rules. Off, such a paste puts back exactly what was copied."),
    ("continue_lists", "Continue a list when you press Return: bullets, numbers, > quotes and [ ] tasks. Only in prose such as Markdown and plain text. Return on an empty item ends the list."),
    ("continue_comments", "Go on with a comment when you press Return in one: \"// \" and what the language has like it, and the \" * \" of a /** comment. Return on an empty one ends it."),
    ("text_replacements", "On a Mac, replace what the system's settings say, under Keyboard and Text Replacements, once the word has ended: in plain text, Markdown, comments and strings, and never in code. One undo gives the word back."),
    ("indent_closed_block", "When you type the bracket that closes a block under lines already there, indent them one step inside it. What each has beyond that stays, and one undo takes it back."),
    ("color_preview", "Underline color values in the text with the color they name."),
    ("color_scopes", "Where to look for color values, as a scope selector. The default covers CSS and its relatives. Empty turns the preview off."),
    ("word_separators", "Characters that end a word, besides whitespace."),
    ("bracket_match", "Mark the bracket at the caret and its partner."),
    ("bracket_pairs", "Characters treated as brackets, in pairs: \"()[]{}\" is three. Empty matches none."),
    ("match_scan_limit", "How many characters to search on each side of the caret for a matching bracket or tag. A partner further away is not marked."),
    ("match_tags", "Mark the tag name at the caret and the tag that matches it. Works in every language; match_scan_limit is how far it looks."),
    ("place_lines", "How many lines count as one place for Back and Forward. Moving within one adds no step. Larger values make fewer, coarser steps."),
    ("place_dwell_ms", "How long the caret must rest somewhere before Back can return there, in milliseconds. Places you edited, or left by a jump, are always kept. 0 keeps every one."),
    ("trim_trailing_whitespace_on_save","Remove spaces and tabs at the end of lines when saving, but for those in a string. Off for Markdown and patches, in by_syntax."),
    ("ensure_newline_at_eof_on_save", "End the file with a newline when saving, in the file's own line ending. Empty files stay empty. Off, formatting adds none either."),
    ("new_line_ending", "How lines end in a new file, and in one with a single line: \"lf\" as on Linux and macOS, \"crlf\" as on Windows. A file with more lines keeps the ending it has."),
    ("editorconfig", "Follow a project's .editorconfig: what its files indent with, how their lines end, what they are written in, and what saving tidies. What you choose for a file by hand comes first."),
    ("by_syntax", "Settings for the files of one syntax only: {\"Markdown\": {\"word_wrap\": true}, \"Go\": {\"indent_with_tabs\": true, \"tab_width\": 8}}. The key is a syntax's name as the status bar spells it, Plain Text included, and inside are settings of this file by the same names. What you leave out is as in every file. Those about fonts, colors, the caret and popups, and those asked before a file has a syntax, cannot be set here. What a project's .editorconfig says, and what you choose in one view, come first. The settings window has them too, under the syntax picked above its list."),
    ("syntax_by_extension", "Which syntax to colour an extension with, whatever the definitions would pick: {\"json\": \"JSON (with comments)\"}. The key is a bare extension, or a whole file name for files without one; the value is a syntax's name as the status bar spells it. Set from the status bar's syntax menu."),
];


/// The preferences that are answered before there is a window to ask them
/// about, so changing one is not something the running process can do.
///
/// Both are arguments to the thing being *made*: the decorations are a property
/// of the window at creation, and the display server is chosen before the event
/// loop exists. There is nowhere to apply either one afterwards, which is why
/// the editor restarts itself instead of leaving the file saying one thing and
/// the window doing another until somebody notices.
pub fn needs_restart(was: &Settings, now: &Settings) -> bool {
    was.window_decorations != now.window_decorations || was.display_server != now.display_server
}

/// Whether this setting is one of the two that cannot be changed in a running
/// editor, by the name it goes by in the file.
///
/// The same two `needs_restart` compares, said the other way round: it asks
/// "did anything that matters move", and the settings window has to know
/// *before* it moves anything, because previewing one of these would restart
/// the editor out from under the window doing the previewing.
pub fn restart_field(name: &str) -> bool {
    matches!(name, "window_decorations" | "display_server")
}


#[cfg(test)]
mod doc_tests {
    use super::*;

    /// And every heading in the settings window starts at a setting that is
    /// still there, in the order the file lists them.
    #[test]
    fn every_section_starts_at_a_setting() {
        super::super::assert_sections(APP_DOCS, APP_SECTIONS);
        super::super::assert_sections(EDITOR_DOCS, EDITOR_SECTIONS);
    }

    /// Every setting is described exactly once, in exactly one of the two
    /// files, and nothing is described that no longer exists. A preference
    /// nobody filed lands in neither file and would be lost on the way out.
    #[test]
    fn every_setting_is_documented_in_one_file_or_the_other() {
        let both: Vec<(&str, &str)> =
            APP_DOCS.iter().chain(EDITOR_DOCS).copied().collect();
        super::super::assert_documented(&Settings::default(), &both);
    }

    /// The templates *are* the defaults, written by the same function that
    /// writes the user's files — so a shipped file can never drift from what
    /// the editor would save.
    #[test]
    fn the_templates_are_what_we_would_write() {
        for (asset, shipped, docs) in [
            ("assets/settings/settings.json", DEFAULT_SETTINGS, APP_DOCS),
            ("assets/settings/editor.json", DEFAULT_EDITOR, EDITOR_DOCS),
        ] {
            super::super::expect_asset(
                asset,
                shipped,
                &super::super::documented(&Settings::default(), docs).unwrap(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tool's placeholders are the file's; a tool with none gets the path last.
    #[test]
    fn a_tool_is_given_the_file_it_runs_on() {
        let path = std::path::Path::new("/p/a b.html");
        let tool = |argv: &[&str]| Tool { name: "t".into(), argv: argv.iter().map(|a| a.to_string()).collect(), ..Tool::default() };
        let argv = |words: &[&str]| tool(words).argv_for(path, None);
        assert_eq!(argv(&["lint", "--in={dir}", "{name}"]), ["lint", "--in=/p", "a b.html"]);
        assert_eq!(argv(&["browse", "{url}"]), ["browse", "file:///p/a%20b.html"]);
        assert_eq!(argv(&["wc", "-l"]), ["wc", "-l", "/p/a b.html"]);
        assert!(argv(&[]).is_empty());

        let packs = tool(&["pack", "{new.tar.gz}", "{name}"]);
        assert_eq!((packs.makes(), tool(&["pack", "{name}"]).makes()), (Some("tar.gz"), None));
        assert_eq!(packs.argv_for(path, Some(std::path::Path::new("/p/x.tar.gz"))), ["pack", "/p/x.tar.gz", "a b.html"]);
        assert_eq!(tool(&["cat", "{name}"]).argv_for(std::path::Path::new("/p/{dir}"), None), ["cat", "{dir}"]);
    }

    /// A tool for another system is not there, and one name can be a tool on each.
    #[test]
    fn a_tool_is_offered_on_its_own_system() {
        let named = |platform: &str| format!(r#"{{ "name": "t", "argv": ["{platform}"], "platform": "{platform}" }}"#);
        let text = format!(r#"{{ "tools": [{}, {}, {}, {{ "name": "all" }}] }}"#, named("linux"), named("macos"), named("windows"));
        let settings: Settings = serde_json::from_str(&text).unwrap();
        let here: Vec<_> = settings.tools_here().map(|tool| (tool.name.as_str(), tool.argv.first().map(String::as_str))).collect();
        assert_eq!(here, [("t", Some(std::env::consts::OS)), ("all", None)]);
        assert_eq!(Settings::default().tools_here().count(), 1);
    }

    /// A syntax says it either way, whatever the setting says for the rest.
    #[test]
    fn an_automatic_edit_is_on_or_off_in_one_syntax() {
        let mut settings = Preferences::default();
        assert_eq!(settings.of(Some("Markdown")).auto_edits(), AutoEdits { trim: false, ..AutoEdits::ALL });
        assert_eq!(settings.of(None).auto_edits(), AutoEdits::ALL, "and with no syntax");

        assert_eq!(settings.flip_in("Markdown", AutoEdits::INDENT), Some(false));
        assert_eq!(settings.of(Some("Markdown")).auto_edits(), AutoEdits { trim: false, indent: false, ..AutoEdits::ALL });
        assert_eq!(settings.of(Some("Rust")).auto_edits(), AutoEdits::ALL, "another syntax");

        settings.continue_lists = false;
        assert!(!settings.of(Some("Rust")).continue_lists && !settings.of(Some("Markdown")).continue_lists);
        assert_eq!(settings.flip_in("Markdown", AutoEdits::LISTS), Some(true));
        assert!(settings.of(Some("Markdown")).continue_lists && !settings.continue_lists, "on in the one");

        // What agrees with the setting is not said, but over what is built in.
        assert_eq!(settings.flip_in("Markdown", AutoEdits::LISTS), Some(false));
        assert_eq!(settings.said_in("Markdown", AutoEdits::LISTS), None);
        assert_eq!(settings.flip_in("Markdown", AutoEdits::TRIM), Some(true));
        assert!(settings.of(Some("Markdown")).trim_trailing_whitespace_on_save);
        settings.say_in("Markdown", AutoEdits::TRIM, None);
        assert!(!settings.of(Some("Markdown")).trim_trailing_whitespace_on_save, "as it ships");
    }

    /// Every setting a syntax may answer is one of `editor.json`, and no other
    /// is taken; an answer out of its limits is brought within them.
    #[test]
    fn a_syntax_answers_only_what_it_may() {
        for name in SAID_BY_SYNTAX {
            assert!(EDITOR_DOCS.iter().any(|(entry, _)| entry == name), "`{name}` is not a setting in editor.json");
        }
        let text = r#"{ "by_syntax": { "Go": { "tab_width": 0, "zoom": 3, "word_wrap": "yes", "minimap": false }, "Rust": 3 } }"#;
        let read = Settings::from_files([(std::path::PathBuf::from("editor.json"), Ok(text.to_string()))], &Settings::default());
        assert_eq!(read.errors.len(), 3, "{:?}", read.errors);
        let mut settings = Preferences::default();
        *settings = read.settings;
        let go = settings.of(Some("Go"));
        assert_eq!((go.tab_width, go.zoom, go.word_wrap, go.minimap), (1, 1.0, false, false));
    }

    /// Saying something of one syntax leaves what is built in for it and for
    /// the others, and only what was said is written.
    #[test]
    fn what_is_said_of_a_syntax_is_put_over_what_is_built_in() {
        let dir = crate::testing::temp_path("by-syntax");
        std::fs::create_dir_all(&dir).unwrap();
        let (shared, own) = (dir.join("editor.json"), dir.join("editor-here.json"));
        let read = || {
            let text = |path: &std::path::PathBuf| Some((path.clone(), Ok(std::fs::read_to_string(path).ok()?)));
            let read = Settings::from_files([&shared, &own].into_iter().filter_map(text), &Settings::default());
            assert!(read.errors.is_empty(), "{:?}", read.errors);
            read.settings
        };
        let save = |settings: &Settings| {
            settings.save_in((super::super::EDITOR, shared.clone()), (super::super::EDITOR_OS, own.clone()), EDITOR_DOCS).unwrap();
            assert_eq!(read(), *settings);
        };
        let written = |path: &std::path::Path| -> Value {
            let held: Value = crate::user::jsonc::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
            held.get(BY_SYNTAX).cloned().unwrap_or_default()
        };
        std::fs::write(&shared, r#"{ "by_syntax": { "Markdown": { "word_wrap": true } } }"#).unwrap();
        let mut settings = read();
        let markdown = settings.in_syntax("Markdown");
        assert!(markdown.word_wrap && !markdown.sticky_headers && !markdown.trim_trailing_whitespace_on_save);
        assert!(!settings.in_syntax("Diff").trim_trailing_whitespace_on_save);

        settings.say_in("Go", "tab_width", Some(8.into()));
        save(&settings);
        assert_eq!(written(&shared), serde_json::json!({ "Go": { "tab_width": 8 }, "Markdown": { "word_wrap": true } }));

        // What the file of this system says is changed there, and the rest where it was.
        std::fs::write(&own, r#"{ "by_syntax": { "Go": { "tab_width": 2 } } }"#).unwrap();
        let mut settings = read();
        settings.say_in("Go", "tab_width", Some(3.into()));
        settings.say_in("Go", "word_wrap", Some(true.into()));
        settings.say_in("Markdown", "word_wrap", None);
        save(&settings);
        assert_eq!(written(&own), serde_json::json!({ "Go": { "tab_width": 3 } }));
        assert_eq!(written(&shared), serde_json::json!({ "Go": { "tab_width": 8, "word_wrap": true } }));

        // Said no more, it is what the setting says, over what the shared one has.
        settings.say_in("Go", "tab_width", None);
        settings.save_in((super::super::EDITOR, shared.clone()), (super::super::EDITOR_OS, own.clone()), EDITOR_DOCS).unwrap();
        assert_eq!(read().in_syntax("Go").tab_width, settings.tab_width);
        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// The template is the documentation, so it has to parse into exactly the
    /// defaults the code would use anyway.
    #[test]
    fn the_template_matches_the_defaults() {
        let from_template: Settings = crate::user::jsonc::from_str(DEFAULT_EDITOR).unwrap();
        let defaults = Settings::default();
        assert_eq!(from_template.font_size, defaults.font_size);
        assert_eq!(from_template.tab_width, defaults.tab_width);
        assert_eq!(from_template.zoom, defaults.zoom);
        assert_eq!(from_template.word_wrap, defaults.word_wrap);
        assert_eq!(from_template.minimap, defaults.minimap);
        assert_eq!(from_template.current_line, defaults.current_line);
        assert_eq!(from_template.sidebar_side, defaults.sidebar_side);
        assert_eq!(from_template.scroll_past_end, defaults.scroll_past_end);
        assert_eq!(
            from_template.popup_current_line,
            defaults.popup_current_line
        );
    }

    /// Each file holds its own half and nothing of the other's, and the two
    /// of them read back together are the settings they were written from.
    /// A preference that landed in neither, or in both, is a preference that
    /// would be lost or fought over on the way back in.
    #[test]
    fn the_two_files_hold_one_settings_between_them() {
        let mine = Settings {
            zoom: 1.25,
            font_size: 17.0,
            color_scheme: "Nord".to_string(),
            sidebar_side: Side::Left,
            ..Default::default()
        };
        let app = super::super::documented(&mine, APP_DOCS).unwrap();
        let editor = super::super::documented(&mine, EDITOR_DOCS).unwrap();

        // Written where it belongs and nowhere else.
        assert!(app.contains("\"zoom\"") && !app.contains("\"font_size\""));
        assert!(editor.contains("\"font_size\"") && !editor.contains("\"zoom\""));

        // And the pair of them is the whole of it.
        let mut merged = serde_json::Map::new();
        for text in [&app, &editor] {
            let serde_json::Value::Object(map) = crate::user::jsonc::from_str(text).unwrap()
            else {
                panic!("not an object");
            };
            for (key, value) in map {
                assert!(merged.insert(key.clone(), value).is_none(), "{key} twice");
            }
        }
        let read: Settings = serde_json::from_value(serde_json::Value::Object(merged)).unwrap();
        assert_eq!(read, mine);
    }

    /// What the editor writes holds only what differs from the defaults, and
    /// read back over them it is the same settings: so a default a later build
    /// changes reaches a user who never touched it.
    #[test]
    fn a_saved_file_holds_only_what_differs() {
        let defaults = Settings::default();
        let mine = Settings { zoom: 1.25, font_size: 17.0, ..Default::default() };
        let app = super::super::overrides(super::super::SETTINGS, &mine, &defaults, APP_DOCS).unwrap();
        let editor = super::super::overrides(super::super::EDITOR, &mine, &defaults, EDITOR_DOCS).unwrap();
        for (text, only) in [(&app, "zoom"), (&editor, "font_size")] {
            let serde_json::Value::Object(map) = crate::user::jsonc::from_str(text).unwrap() else {
                panic!("not an object");
            };
            assert_eq!(map.keys().collect::<Vec<_>>(), [only], "{text}");
        }
        let read = Settings::from_files([
            (std::path::PathBuf::from("settings.json"), Ok(app)),
            (std::path::PathBuf::from("editor.json"), Ok(editor)),
        ], &Settings::default());
        assert!(read.errors.is_empty(), "{:?}", read.errors);
        assert_eq!(read.settings, mine);
    }

    /// A hand-edited file is the one file with a right to be out of step, so
    /// a value of the wrong type costs that setting and nothing else. It used
    /// to cost all of them: serde answers about the whole object, and the
    /// answer was the defaults.
    #[test]
    fn one_bad_value_does_not_undo_every_other_setting() {
        let mut base = match serde_json::to_value(Settings::default()) {
            Ok(serde_json::Value::Object(map)) => map,
            _ => panic!("not an object"),
        };
        base.insert("zoom".into(), serde_json::json!("big"));
        base.insert("font_size".into(), serde_json::json!(20.0));
        base.insert("sidebar_side".into(), serde_json::json!("left"));
        base.insert("caret_style".into(), serde_json::json!("sideways"));

        let settings = super::super::salvage::<Settings>(base).clamped();
        assert_eq!(settings.font_size, 20.0, "a good value beside a bad one");
        assert_eq!(settings.sidebar_side, Side::Left);
        assert_eq!(settings.zoom, Settings::default().zoom, "the bad one");
        assert_eq!(settings.caret_style, Settings::default().caret_style);
    }

    /// A file that will not parse is left alone, not written over.
    ///
    /// This is the sixth rule at its sharpest. The file contributed nothing,
    /// so what is in memory is the *defaults* where its answers should be —
    /// and `sync_settings` writes both files whole from memory the moment any
    /// preference moves. A missing comma plus one Ctrl+= used to be enough to
    /// rewrite a hand-edited `settings.json` in our own format with every
    /// preference in it gone, silently, because nothing was ever said about
    /// the file not having parsed.
    #[test]
    fn a_file_that_will_not_parse_is_not_written_over() {
        let bad = std::path::PathBuf::from("/u/settings.json");
        let good = std::path::PathBuf::from("/u/editor.json");
        let read = Settings::from_files([
            (bad.clone(), Ok("{ \"zoom\": 1.5   \"font_size\": 20 }".to_string())),
            (good.clone(), Ok("{ \"font_size\": 20 }".to_string())),
        ], &Settings::default());

        assert_eq!(read.unreadable, std::slice::from_ref(&bad), "and only that one");
        assert!(
            read.errors.iter().any(|e| e.starts_with("settings.json:")),
            "said by name, not by path: {:?}",
            read.errors
        );
        // The other file still lands. A file that will not parse loses only
        // itself, which was always the promise — it is the *file* that was
        // also being lost.
        assert_eq!(read.settings.font_size, 20.0);

        // Its own answers are what they were, not the defaults.
        let was = Settings { zoom: 1.75, font_size: 30.0, ..Settings::default() };
        let read = Settings::from_files([(bad.clone(), Ok("{ \"zoom\": 1.5 ".to_string())), (good.clone(), Ok("{ }".to_string()))], &was);
        assert_eq!((read.settings.zoom, read.settings.font_size), (1.75, Settings::default().font_size));

        // A file that could not be opened at all is the same answer: not ours
        // to rewrite either.
        let read = Settings::from_files([(bad.clone(), Err("permission denied".into()))], &Settings::default());
        assert_eq!(read.unreadable, std::slice::from_ref(&bad));

        // And nothing wrong is nothing to keep back: both files are written
        // as usual, which is the ordinary case and must stay free.
        let read = Settings::from_files([
            (std::path::PathBuf::from("/u/settings.json"), Ok("{ \"zoom\": 1.5 }".to_string())),
            (std::path::PathBuf::from("/u/editor.json"), Ok("// a comment\n{ }".to_string())),
        ], &Settings::default());
        assert!(read.unreadable.is_empty());
        assert!(read.errors.is_empty(), "{:?}", read.errors);
        assert_eq!(read.settings.zoom, 1.5);
    }

    /// A value of the wrong type is not a file to keep back.
    ///
    /// The file parsed, so every entry in it is known and the good ones are
    /// written back the way they came in — only the bad value is dropped.
    /// Holding the whole file back for one typo'd value would freeze a file
    /// the user can still change from the settings page.
    #[test]
    fn a_bad_value_is_said_but_does_not_hold_the_file_back() {
        let read = Settings::from_files([(
            std::path::PathBuf::from("/u/settings.json"),
            Ok("{ \"zoom\": \"big\", \"font_size\": 20 }".to_string()),
        )], &Settings::default());
        assert!(read.unreadable.is_empty(), "the file is ours to write again");
        assert!(!read.errors.is_empty(), "but the user is told which value");
        assert_eq!(read.settings.font_size, 20.0);
        assert_eq!(read.settings.zoom, Settings::default().zoom);
    }

    #[test]
    fn missing_fields_fall_back_to_defaults() {
        let settings: Settings = serde_json::from_str(r#"{ "zoom": 1.5 }"#).unwrap();
        assert_eq!(settings.zoom, 1.5);
        assert_eq!(settings.font_size, 14.0);
        assert!(!settings.word_wrap);
        // Which is also what keeps a file written before a preference existed
        // from resetting every preference it does name.
        assert_eq!(settings.web_search, Settings::default().web_search);
    }

    #[test]
    fn nonsense_values_are_clamped_not_obeyed() {
        let settings: Settings = serde_json::from_str(r#"{ "zoom": 900, "font_size": 0 }"#)
            .unwrap();
        let settings = settings.clamped();
        assert_eq!(settings.zoom, 4.0);
        assert_eq!(settings.font_size, 6.0);
    }

    /// What the file of one system says counts over the shared one, is changed
    /// where it is said, and the rest stays in the shared one.
    #[test]
    fn a_system_has_answers_of_its_own() {
        let dir = crate::testing::temp_path("of-one-system");
        std::fs::create_dir_all(&dir).unwrap();
        let (shared, own) = (dir.join("settings.json"), dir.join("settings-here.json"));
        std::fs::write(&shared, "{ \"zoom\": 1.5, \"tree_animation\": true }").unwrap();
        std::fs::write(&own, "{ // on this one\n  \"zoom\": 2 }").unwrap();
        let read = || {
            let text = |path: &std::path::Path| (path.to_path_buf(), Ok(std::fs::read_to_string(path).unwrap()));
            Settings::from_files([text(&shared), text(&own)], &Settings::default())
        };
        let mut settings = read().settings;
        assert_eq!((settings.zoom, settings.tree_animation), (2.0, true));
        let save = |settings: &Settings| settings.save_in(("settings.json", shared.clone()), ("settings-here.json", own.clone()), APP_DOCS).unwrap();

        // Back at the default, which the shared one would answer over.
        settings.zoom = Settings::default().zoom;
        settings.sidebar_visible = !settings.sidebar_visible;
        save(&settings);
        assert_eq!(read().settings, settings);
        let text = std::fs::read_to_string(&own).unwrap();
        assert!(text.contains("on this one") && text.contains("zoom") && !text.contains("sidebar_visible"), "{text}");
        assert!(std::fs::read_to_string(&shared).unwrap().contains("1.5"), "what the others have stays");
        // Saved again with nothing changed, the one of this system is not written.
        assert_eq!(save(&settings).iter().map(|(path, _)| path).collect::<Vec<_>>(), [&shared]);
        let _ = crate::workers::delete::dir_all(&dir);
    }
}

/// Where a heading starts, for the one place that shows these files as a page
/// rather than as text: the settings window's list down the left.
///
/// A field name and the heading that begins *at* it — never a second list of
/// what is in each section, which would be every field written down twice and
/// two lists that disagree the first time one is edited. The order of the page
/// is the order of the table above it, which is the order of the file, so
/// there is one answer to "what comes after what" and moving an entry moves it
/// everywhere.
///
/// A test checks each marker names a field that exists and that the first
/// field of the file starts a section, so nothing can end up above the first
/// heading with nowhere to be listed.
pub const APP_SECTIONS: &[(&str, &str)] = &[
    ("zoom", "Interface"),
    ("sidebar_side", "Sidebar"),
    ("smooth_scrolling", "Scrolling and Pointer"),
    ("web_search", "External Programs"),
    ("window_decorations", "Window"),
];

/// The same for the file about the code. More sections, because it is the
/// longer file and the questions in it are further apart: what the text is
/// drawn with is not what a bracket does.
pub const EDITOR_SECTIONS: &[(&str, &str)] = &[
    ("font_size", "Text"),
    ("word_wrap", "View"),
    ("color_scheme", "Syntax Highlighting"),
    ("scroll_past_end", "Scrolling"),
    ("caret_blink_ms", "Caret"),
    ("popup_current_line", "Popups"),
    ("auto_close_tags", "Typing"),
    ("color_preview", "Color Preview"),
    ("word_separators", "Words"),
    ("bracket_match", "Brackets and Tags"),
    ("place_lines", "Back and Forward"),
    ("trim_trailing_whitespace_on_save", "Saving"),
    ("syntax_by_extension", "Syntax Definitions"),
];
