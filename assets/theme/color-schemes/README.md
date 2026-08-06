# Colour schemes

One `.json` file per scheme, and the file name is the name: `solarized.json`
is picked from the palette as **user: solarized**, and stored in
`settings.json` as `"color_scheme": "solarized"`.

A scheme is a flat object of colour names to `#rrggbb` (`#rgb` and `#rrggbbaa`
work too, and the `#` is optional). Anything it does not mention keeps the
built-in value, so a scheme that only re-colours comments is two lines long:

```json
{
  // dim them right down
  "syntax.comment": "#454b55"
}
```

Comments are allowed — every file the editor reads from this folder is JSON
with `//` and `/* … */` in it, and a trailing comma is forgiven.

To start from something complete rather than from nothing, copy a built-in:
the palette's **Color Scheme…** entry lists `dark` and `light`, and both are
written out in full, one colour under the line that says what it paints.
Saving a scheme in this folder re-reads it, so the window changes as you type.

A file here called `dark.json` *replaces* the built-in `dark` rather than
sitting beside it — which is how you change the scheme you already use without
having to invent a name for your version of it.
