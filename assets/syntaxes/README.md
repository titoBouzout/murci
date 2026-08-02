# Your own syntaxes

Drop `.sublime-syntax` files in this folder and the editor colours that
language. Nothing to rebuild, nothing to register — the folder is read when the
editor starts, so restart it and the language is there. A definition here wins
over a built-in one of the same name, which is how you replace a syntax you
dislike rather than only adding ones that are missing.

These are Sublime Text syntax definitions: a YAML file describing a line-by-line
state machine. Sublime's own documentation is the reference:

  https://www.sublimetext.com/docs/syntax.html

Most languages already have one. The editor ships the set curated by the `bat`
project — around 200, including everything the Language menu names — so check
the language shown in the status bar before writing anything: a file you thought
was unrecognised may already be coloured.

`.tmLanguage` files are not read. Convert one to `.sublime-syntax` first —
Sublime does it from *Tools → Developer → New Syntax from …*.


## Code → Update Sublime Syntaxes…

Fetches definitions from Sublime's own package repository into `Packages/` in
this folder, replacing whatever a previous run put there. It needs `curl` and
`tar`, reports what it did in a popup, and re-colours every open file when it
finishes — no restart.

**Read this before expecting much from it.** Sublime's syntax format has a
version 2 that this editor's parser (`syntect`) does not implement, and most of
the current upstream definitions use it. At the time of writing that is roughly
half the packages, and they are the ones you would care about most: JavaScript
and TypeScript, HTML, PHP, Markdown, Python, Ruby, Go, Java, C#, shell.

So the update takes packages **whole or not at all**. A package where even one
file fails to parse is left alone entirely, because the alternative is worse
than doing nothing: the package's main definition would override a built-in one
that works while the embedded definitions it delegates to are missing, and a
language coloured half-right by a definition we chose over a working one is a
regression. The popup names every package it took and every one it skipped.

The practical shape of this: the bundled set is *newer and more complete* than
what this command can extract from upstream today. Run it if a language you use
lives in one of the packages that does load, or point it somewhere better:

    "syntax_source": "https://…/something.tar.gz"

in `settings.json`. Any `.tar.gz` with one top-level directory of
`<Package>/<Name>.sublime-syntax` works — a fork, a tagged release, your own
collection. The nesting matters: definitions reference each other as
`Packages/<Package>/<Name>.sublime-syntax`, and folders like
`PHP/Embeddings/` are what make embedded languages work, so the tree is copied
as it stands rather than flattened.

A file this parser cannot read is reported and left behind. A file that is
broken outright makes the loader skip this whole folder and fall back to the
built-in set, with a line on stderr saying so — the editor never comes up
without colours.
