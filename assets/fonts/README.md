# Fonts

Drop a font file in this folder — `.ttf` or `.otf` — and name it in
`settings.json`:

```jsonc
{
  // The file name, exactly as it is spelled here.
  "font": "JetBrainsMono-Regular.ttf",
}
```

A path works too, if the font you want is already installed somewhere on this
machine:

```jsonc
{
  "font": "/usr/share/fonts/TTF/FiraCode-Regular.ttf",
}
```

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

The font is read when the editor starts and again when `settings.json` is
saved. It rebuilds the glyph atlas, which is the most expensive thing the text
layer does, so it happens on that one frame and not on any of the frames after
it.

## Colour emoji

They will not be in colour. The editor draws text by rasterising each glyph to
a coverage mask and tinting it, which is what makes a colour scheme able to
recolour anything on screen — and a colour emoji font (`COLR`, `CBDT`, `sbix`)
carries its own colours in layers or in bitmaps that such a mask has nowhere to
put. A monochrome emoji font works and is what ships; a colour one will render
as its outlines, or not at all.
