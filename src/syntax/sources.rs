//! Where the definitions come from that neither Sublime nor `bat` has. Shared
//! with `build.rs`, which fetches and stages them.
//!
//! `sources.json` is the one list: a row for each repository, and adding a
//! language is adding a row. Where two have a language the first of them is
//! the one kept.

use std::collections::BTreeMap;

use serde_json::Value;

/// What may be compiled in, by what the licences are called at SPDX.
const PERMISSIVE: &[&str] = &["MIT", "Apache-2.0", "BSD-2-Clause", "BSD-3-Clause", "ISC", "Zlib", "Unicode-3.0", "CC0-1.0", "0BSD", "Unlicense", "BSL-1.0"];

pub fn is_permissive(licence: &str) -> bool {
    PERMISSIVE.iter().any(|one| one.eq_ignore_ascii_case(licence))
}

#[derive(Debug, PartialEq)]
pub struct Source {
    /// On GitHub: `owner/name`.
    pub repository: String,
    /// The package it is, by which its definitions name each other.
    pub package: String,
    pub licence: String,
    /// The file that says so, where it is not the repository's own.
    pub licence_in: Option<String>,
    /// What else says whose they are, kept with the licence.
    pub notices: Vec<String>,
    /// Where in the repository they are.
    pub folder: String,
    /// Which of them. None is every one there is.
    pub files: Vec<String>,
    /// What is written another way here, in all of them: a scope that goes by
    /// another name, a character spelled as no engine reads it.
    pub written: BTreeMap<String, String>,
    /// The repository with the licence of each file, where each has its own.
    pub licences_from: Option<String>,
}

/// The rows of `sources.json`.
pub fn read(text: &str) -> Result<Vec<Source>, String> {
    let rows: Vec<Value> = serde_json::from_str(text).map_err(|why| why.to_string())?;
    rows.iter().map(row).collect()
}

fn row(row: &Value) -> Result<Source, String> {
    let said = |name: &str| row.get(name).and_then(Value::as_str).map(str::to_string);
    let need = |name: &str| said(name).ok_or_else(|| format!("no `{name}` in {row}"));
    let repository = need("repository")?;
    let name = repository.rsplit('/').next().unwrap_or_default().to_string();
    let words = |value: &Value| value.as_str().map(str::to_string);
    Ok(Source {
        package: said("package").unwrap_or(name),
        licence: need("licence")?,
        licence_in: said("licence_in"),
        notices: row.get("notices").and_then(Value::as_array).into_iter().flatten().filter_map(words).collect(),
        folder: said("folder").unwrap_or_default(),
        files: row.get("files").and_then(Value::as_array).into_iter().flatten().filter_map(words).collect(),
        written: row.get("written").and_then(Value::as_object).into_iter().flatten().filter_map(|(from, to)| Some((from.clone(), words(to)?))).collect(),
        licences_from: said("licences_from"),
        repository,
    })
}

/// Which licence a text is, of those a source may be under.
pub fn licence_of(text: &str) -> Option<&'static str> {
    // However it was wrapped, or put in a comment.
    let words: String = text.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ").to_lowercase();
    let says = |start: &str| words.contains(start);
    if says("general public license") || says("mozilla public license") {
        return None;
    }
    [
        ("permission is hereby granted free of charge to any person obtaining a copy", "MIT"),
        ("apache license version 2 0", "Apache-2.0"),
    ]
    .into_iter()
    .find_map(|(start, name)| says(start).then_some(name))
}

/// The scopes each grammar of Linguist has, by its `grammars.yml`: a line for
/// the folder it is in, and one for each scope under it.
pub fn grammars(text: &str) -> BTreeMap<&str, &str> {
    let mut folder = "";
    let mut scopes = BTreeMap::new();
    for line in text.lines() {
        match line.strip_prefix("- ") {
            Some(scope) => drop(scopes.insert(scope.trim(), folder)),
            None => folder = line.trim_end_matches(':').rsplit('/').next().unwrap_or_default(),
        }
    }
    scopes
}

/// The licence one of Linguist's notices says it is about.
pub fn noticed(text: &str) -> &str {
    text.lines().find_map(|line| line.strip_prefix("license:")).unwrap_or_default().trim()
}

/// A definition with what its source has for it written another way. A name is
/// taken whole: not the start of a longer one.
pub fn rewritten(text: &str, written: &BTreeMap<String, String>) -> String {
    let goes_on = |c: char| c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | '+');
    written.iter().fold(text.to_string(), |text, (from, to)| {
        let mut parts = text.split(from.as_str());
        let mut out = parts.next().unwrap_or_default().to_string();
        for part in parts {
            let is_longer = from.ends_with(goes_on) && part.starts_with(goes_on);
            out.extend([if is_longer { from } else { to }, part]);
        }
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every row can be read, is under a licence that can come in, and is there
    /// once. What each file of a collection is under is asked as it is fetched.
    #[test]
    fn every_source_says_what_it_is_under() {
        let sources = read(include_str!("sources.json")).expect("the list reads");
        let mut seen = std::collections::HashSet::new();
        for source in &sources {
            assert!(is_permissive(&source.licence), "{source:?}");
            assert!(seen.insert(&source.package), "{} is there twice", source.package);
            let here = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(".syntaxes/sources").join(&source.package);
            assert!(here.is_dir(), "{} was never fetched: make syntaxes", source.repository);
        }
    }

    #[test]
    fn a_licence_is_known_by_its_words() {
        let mit = "# Permission is hereby granted, free of charge, to any person obtaining a copy\n# of this";
        assert_eq!(licence_of(mit), Some("MIT"));
        assert_eq!(licence_of("# Licensed under the Apache License,\n# Version 2.0"), Some("Apache-2.0"));
        assert_eq!(licence_of("GNU GENERAL PUBLIC LICENSE"), None);
        assert_eq!(licence_of("All rights reserved"), None);
        assert!(!is_permissive("MPL-2.0"));
    }

    #[test]
    fn a_name_is_rewritten_whole() {
        let written = BTreeMap::from([("scope:source.css.scss", "scope:source.scss"), (r"\u{", r"\x{")].map(|(from, to)| (from.to_string(), to.to_string())));
        let text = "embed: scope:source.css.scss#a\n- include: scope:source.css.scss.more\n- match: '\\u{2019}'\n";
        assert_eq!(rewritten(text, &written), "embed: scope:source.scss#a\n- include: scope:source.css.scss.more\n- match: '\\x{2019}'\n");
    }

    #[test]
    fn a_grammar_is_found_by_its_scope() {
        let all = grammars("vendor/grammars/AL:\n- source.al\nvendor/grammars/two.tmbundle:\n- source.one\n- source.two\n");
        assert_eq!((all["source.al"], all["source.two"]), ("AL", "two.tmbundle"));
        assert_eq!(noticed("---\nname: x\nlicense: mit\n"), "mit");
    }
}
