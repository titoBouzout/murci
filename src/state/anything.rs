//! What is typed into Go To Anything: a file name, then where in it —
//! `:line:col`, `@symbol` or `#text`. No name is the file in front of you.

/// Where in the file to go, once it is open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rest {
    None,
    /// 1-based, as typed; a column of `None` is the line's start.
    Line(usize, Option<usize>),
    Symbol(String),
    Text(String),
}

/// The name part and what follows it. A `:` that is not followed by a number
/// is part of the name, so a half-typed suffix is not lost, and so is a drive's.
/// `./` is where every name starts, so it says nothing.
pub fn split(query: &str) -> (&str, Rest) {
    let mut query = query.trim_start();
    while let Some(rest) = query.strip_prefix("./").or(query.strip_prefix(".\\")) {
        query = rest;
    }
    let is_on_a_drive = matches!(query.as_bytes(), [letter, b':', b'/' | b'\\', ..] if letter.is_ascii_alphabetic());
    let drive = if is_on_a_drive { 2 } else { 0 };
    // What follows a folder is a name still: `node_modules/@types`.
    let starts = |at: usize| !query[..at].ends_with(['/', '\\']);
    let Some(at) = query[drive..].match_indices([':', '@', '#']).map(|(at, _)| at + drive).find(|&at| starts(at)) else {
        return (query.trim(), Rest::None);
    };
    let (name, rest) = (query[..at].trim(), &query[at + 1..]);
    let rest = match query[at..].chars().next() {
        Some('@') => Rest::Symbol(rest.trim().to_string()),
        Some('#') => Rest::Text(rest.to_string()),
        _ => {
            let mut numbers = rest.split(':').map(|n| n.trim().parse::<usize>().ok());
            match numbers.next().flatten() {
                Some(line) => Rest::Line(line, numbers.next().flatten()),
                None => Rest::None,
            }
        }
    };
    (name, rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_is_a_name_and_where_in_it() {
        assert_eq!(split("main.rs"), ("main.rs", Rest::None));
        assert_eq!(split("main.rs:12"), ("main.rs", Rest::Line(12, None)));
        assert_eq!(split("main.rs:12:5"), ("main.rs", Rest::Line(12, Some(5))));
        assert_eq!(split(":40"), ("", Rest::Line(40, None)));
        assert_eq!(split("st@apply"), ("st", Rest::Symbol("apply".into())));
        assert_eq!(split("@"), ("", Rest::Symbol(String::new())));
        assert_eq!(split("#a b"), ("", Rest::Text("a b".into())));
        assert_eq!(split("main.rs:"), ("main.rs", Rest::None));
        assert_eq!(split("lib/@fruit/plum.ts@peel"), ("lib/@fruit/plum.ts", Rest::Symbol("peel".into())));
        assert_eq!(split("./src/plum.rs:7"), ("src/plum.rs", Rest::Line(7, None)));
        assert_eq!(split(r"C:\fruit\plum.rs:7"), (r"C:\fruit\plum.rs", Rest::Line(7, None)));
    }
}
