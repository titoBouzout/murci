# Syntax colours

The colours of the **code**: what a keyword, a string, a comment and a deleted
line are drawn in. Not the colours of the editor — those are `theme/colors.json`
next door, and the two are deliberately different questions.

A scheme is a `.tmTheme` file, which is the format Sublime Text and TextMate
have always used and the format nearly every colour scheme on the internet is
published in. Drop one in here and the file name is the name: `solarized.tmTheme`
is offered in the palette as **user: solarized** and stored in
`settings/editor.json` as `"syntax_colors": "solarized"`.

A scheme is a list of **scope selectors** with a colour each — `keyword.control`
is purple, `string` is green, `markup.inserted` is the green a patch's added
lines are drawn in. Nothing in the editor decides which scopes matter: the
scheme does, and a scheme with a rule for something the editor has never heard
of colours it anyway. The status bar's **Show Scope** says what the text under
the caret is, which is the name to write a rule about.

Around thirty schemes are built in — Dracula, Nord, gruvbox, Solarized,
Catppuccin, Monokai, OneHalf, GitHub and the rest, curated by the `bat`
project. The palette's **Syntax Colours…** entry lists those and yours
together.

A file here called `Dracula.tmTheme` *replaces* the built-in `Dracula` rather
than sitting beside it — which is how you change the scheme you already use
without having to invent a name for your version of it.

To change a few colours of a scheme without copying it, do what Sublime Text
does: `Dracula.sublime-color-scheme` here holds rules laid over `Dracula`,
built-in or not, and wins wherever it says the same thing.

```jsonc
{
  "variables": { "green": "#a6e22e" },
  "rules": [
    { "scope": "string", "foreground": "var(green)" },
    { "scope": "keyword.other.fn.rust", "foreground": "#ff79c6" }
  ]
}
```

**Customize Colour Scheme** opens that file for the scheme in force, and
**Pick Scope Colour…** (Ctrl+Alt+Shift+C) puts a colour wheel on the scope
under the caret and writes the rule for you. Only `foreground` colours here: a
scheme never colours backgrounds or the editor's chrome.

The window's own colours follow whichever scheme is in force, unless
`theme/colors.json` says otherwise: picking a light scheme gives a light
window, and picking a dark one gives a dark window, with nothing to keep in
step by hand.
