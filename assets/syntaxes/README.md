# Your own syntaxes

Drop `.sublime-syntax` files in this folder and the editor colours that
language. Nothing to rebuild, nothing to register — the folder is read when the
editor starts, so restart it and the language is there.

These are Sublime Text syntax definitions: a YAML file describing a line-by-line
state machine. Sublime's own documentation is the reference:

  https://www.sublimetext.com/docs/syntax.html

Most languages already have one. The editor ships the set curated by the `bat`
project — around 200 of them, including the ones Sublime itself installs — so
check the language indicator in the status bar before writing anything: an
unrecognised file may already be coloured. A definition you put here wins over a
built-in one of the same name, which is how you replace a syntax you dislike
rather than only adding ones that are missing.

A file that fails to parse is reported on stderr and the whole folder is
skipped, so the built-in set is never lost to a typo in one of these.

`.tmLanguage` files are not read. Convert one to `.sublime-syntax` first —
Sublime does it from *Tools → Developer → New Syntax from …*.
