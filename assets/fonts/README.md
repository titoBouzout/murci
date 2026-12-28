# Fonts

A font installed on this machine is chosen by its name: **Select Font…** in the
palette lists them, the files in this folder first, and `font` in `settings/editor.json` holds the answer.

To use one that is not installed, drop its file in this folder — `.ttf`, `.otf`
or `.ttc` — or in any folder inside it, and name the file instead:

```jsonc
{
  // The file name, exactly as it is spelled here.
  "font": "JetBrainsMono-Regular.ttf",
}
```

A path works too, from this folder (`"mono/Mine.ttf"`) or a whole one. A file that holds several fonts takes a number after it, so
`"msyh.ttc#2"` is its second.

`font_weight` is how heavy it is drawn, from 100 to 900: the nearest the font
has, or exactly that where the font is variable.

`font_fallback` is a font for the characters neither that one nor the built-in
ones have, such as Chinese, named the same way.

Empty — the default — is the font that ships with the editor, which is the
answer that needs nothing installed.

## What naming one actually does

It goes **ahead of** the built-in fonts rather than replacing them. So a font
that has no Cyrillic, or no box-drawing characters, or no arrows, still falls
through to one that does, and the icons in the sidebar and the tab bar keep
working whatever you choose. You are adding a first preference, not throwing
the rest away.

A name that nothing answers to leaves the built-in font in force. That is
deliberate: a typo here must not leave you with a window too broken to read
the typo in.

The font is read when the editor starts, and again whenever the setting or
something in this folder changes. It rebuilds the glyph atlas, which is the most expensive thing the text
layer does, so it happens on that one frame and not on any of the frames after
it.

## Emoji, and characters your font does not have

A character none of the fonts above can draw is looked up among the fonts
installed on this machine, off to one side so typing never waits for it, and
the first one that has it is used from then on. An emoji the machine has no
font for comes from the Noto Emoji that ships with the editor, in one colour.

So emoji are **in colour when the system has a colour emoji font** — Noto
Color Emoji, Twemoji, Apple Color Emoji, Segoe UI Emoji — and in the colour of
the text around them otherwise. On Fedora that font is
`google-noto-color-emoji-fonts`.
