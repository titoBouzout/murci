# Color schemes

What the **code** and the page it is on are drawn in, as Sublime Text means a
color scheme: a keyword, a string, a deleted line — and the page, the caret,
the selection, the gutter, the indent guides. The window around the page (the
sidebar, the tab strip, menus, the status line) is `theme/colors.json` next
door, and no scheme reaches it.

A scheme is a `.tmTheme` or a `.sublime-color-scheme`, the two formats Sublime
Text reads. Drop one in here, or in any folder inside, and the file name is the
name: `solarized.tmTheme`
is offered in the palette as **user: solarized** and stored in
`settings/editor.json` as `"color_scheme": "solarized"`.

Two of one name in two folders are told apart by the folder: one is
`solarized`, the other `"light/solarized"`. That always works, whether or not
there are two.

A scheme's `rules` are **scope selectors** with a style each — `foreground`,
`background`, `font_style` (`bold`, `italic`, `underline`,
`stippled_underline`, `squiggly_underline`, `glow`), `selection_foreground`,
`foreground_adjust`, or a list of colours for a hashed foreground. Its
`globals` are the page: `background`, `foreground`, `caret`, `line_highlight`,
`selection`, `gutter`, `gutter_foreground`, `guide`, `brackets_options`, and
the rest Sublime documents; one a scheme leaves out gets the answer Sublime
gives. Colours are CSS, `var(name)` out of `variables`, or minihtml's
`color(var(blue) blend(#fff 50%) alpha(0.8))`. **Show Scope Name**
(Ctrl+Alt+Shift+P) says what the text under the caret is, which is the name to write a rule about.

Around thirty schemes are built in — Dracula, Nord, gruvbox, Solarized,
Catppuccin, Monokai, OneHalf, GitHub and the rest, curated by the `bat`
project. **Select Color Scheme…** lists those and yours together. The default,
Murci, is Monokai Extended wearing the editor's own page and gutter.

A file here called `Dracula.tmTheme` *replaces* the built-in `Dracula` rather
than sitting beside it.

To change a scheme without copying it, do what Sublime Text does:
`Dracula.sublime-color-scheme` here is laid over `Dracula`, built-in or not —
its `variables` and `globals` win, its `rules` come after the scheme's.

```jsonc
{
  "variables": { "green": "#a6e22e" },
  "globals": { "caret": "var(green)" },
  "rules": [
    { "scope": "string", "foreground": "var(green)" },
    { "scope": "comment", "font_style": "italic" }
  ]
}
```

A `.sublime-color-scheme` with no scheme of its name is a scheme of its own.

The original is never lost: once `Dracula` is replaced or customized,
**Select Color Scheme…** offers **Dracula** — the scheme as shipped, stored as
`"color_scheme": "Dracula (original)"` — beside **Dracula (User)**, stored as
`"Dracula"`. Customizing the original switches to **Dracula (User)**.

**Customize Color Scheme** opens that file for the scheme in force, **Pick
Scope Color…** (Ctrl+Alt+Shift+C) puts a color wheel on the scope under the
caret and writes the rule for you, and the settings window's **Color Scheme**
section writes its `globals`.
