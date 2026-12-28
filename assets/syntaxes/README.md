# Your own syntaxes

Drop `.sublime-syntax` files in this folder and the editor colours that
language. Nothing to rebuild, nothing to register, nothing to restart: a file
added, saved or deleted in this folder colours every open file again. In a
folder inside this one only what is saved in the editor, or open in it, is
noticed; Reload Settings reads the rest. A definition here wins over a built-in one of the same name, which is how you replace a syntax you
dislike rather than only adding ones that are missing.

These are Sublime Text syntax definitions: a YAML file describing a line-by-line
state machine. Sublime's own documentation is the reference:

  https://www.sublimetext.com/docs/syntax.html

Most languages already have one. The editor ships two sets, and looks in this
folder before either of them:

  * Sublime Text's own definitions, from https://github.com/sublimehq/Packages,
    fetched and compiled in when the editor was built. Around 200, and current
    as of that build.
  * the set curated by the `bat` project, underneath, for the hundred-odd
    languages Sublime ships nothing for — Zig, Nix, Kotlin, Swift, Terraform,
    Svelte, SCSS and so on.

So check the language shown in the status bar before writing anything: a file
you thought was unrecognised may already be coloured.

`.tmLanguage` files are not read. Convert one to `.sublime-syntax` first —
Sublime does it from *Tools → Developer → New Syntax from …*.


## Update Sublime Syntaxes…

A command in the palette (Ctrl+Shift+P by default). It fetches definitions from
Sublime's own package repository into `Packages/` in
this folder, replacing whatever a previous run put there. It needs `curl` and
`tar`, reports what it did in a popup, and re-colours every open file when it
finishes — no restart.

This is the same archive the build already fetches, so it is worth running only
between builds — when upstream has moved and you would rather not rebuild. What
it writes wins over what was compiled in, because this folder always does.

Definitions are rewritten on the way in, exactly as the build rewrites them:
the few upstream patterns a backtracking regex engine cannot answer in time are
replaced by ones that match the same text, so a fetched copy never shadows a
compiled-in one that was fixed. Packages are taken **whole or not at all**: a package where even one file fails to
parse is left alone, because the alternative is a main definition overriding a
working one while the embedded definitions it delegates to are missing. The
popup names every package it took and every one it skipped.

Point it elsewhere with

    "syntaxes": "https://…/something.tar.gz"

in `settings/external.json`. Any `.tar.gz` with one top-level directory of
`<Package>/<Name>.sublime-syntax` works — a fork, a tagged release, your own
collection. The nesting matters: definitions reference each other as
`Packages/<Package>/<Name>.sublime-syntax`, and folders like `PHP/Embeddings/`
are what make embedded languages work, so the tree is copied as it stands
rather than flattened.

A file here that will not load costs that file and nothing else: it is
skipped with a line in the log naming it, and the rest of the folder loads. Only
a folder that cannot be read at all falls back to the compiled-in set — the
editor never comes up without colours.
