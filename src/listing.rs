//! What is said of the languages in the README and on the website: written from
//! the tables and the syntax set that answer for them, and asserted to be that.

use crate::syntax::Language;
use crate::workers::lsp::known::{BESIDE, Known, ON_REQUEST, candidates};

/// Where the lists are, each between a mark that opens it and one that closes it.
const README: &str = "README.md";
const PAGE: &str = "website/public/languages.html";

/// What a list is of, and what it holds: of the same, one row.
struct Row {
    of: Vec<String>,
    has: Vec<String>,
}

fn commands(known: &[Known]) -> Vec<String> {
    known.iter().map(|known| known.command.to_string()).collect()
}

/// The languages with a server of their own, those with the same ones together.
fn servers() -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    for language in Language::ALL {
        let (name, has) = (language.name().to_string(), commands(candidates(*language)));
        if has.is_empty() {
            continue;
        }
        match rows.iter_mut().find(|row| row.has == has) {
            Some(row) => row.of.push(name),
            None => rows.push(Row { of: vec![name], has }),
        }
    }
    rows.sort_by_key(|row| row.of[0].to_lowercase());
    rows
}

/// The servers beside those, with the languages each is for.
fn beside() -> Vec<Row> {
    let languages = |of: &[Language]| of.iter().map(|language| language.name().to_string()).collect();
    BESIDE.iter().map(|beside| Row { of: languages(beside.languages), has: vec![beside.known.command.to_string()] }).collect()
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// A table of two columns, as Markdown has it and as a page does.
fn tables(heads: [&str; 2], rows: &[[Vec<String>; 2]], is_code: [bool; 2]) -> (String, String) {
    let cell = |of: &[String], is_code: bool, code: [&str; 2], text: fn(&str) -> String| {
        let one = |name: &String| if is_code { format!("{}{}{}", code[0], text(name), code[1]) } else { text(name) };
        of.iter().map(one).collect::<Vec<_>>().join(", ")
    };
    let mut markdown = format!("| {} | {} |\n| --- | --- |\n", heads[0], heads[1]);
    let mut page = format!("<div class=\"table\"><table>\n<thead><tr><th>{}</th><th>{}</th></tr></thead>\n<tbody>\n", heads[0], heads[1]);
    for [first, second] in rows {
        let plain = |of, is_code| cell(of, is_code, ["`", "`"], str::to_string);
        let marked = |of, is_code| cell(of, is_code, ["<code>", "</code>"], escaped);
        markdown += &format!("| {} | {} |\n", plain(first, is_code[0]), plain(second, is_code[1]));
        page += &format!("<tr><td>{}</td><td>{}</td></tr>\n", marked(first, is_code[0]), marked(second, is_code[1]));
    }
    (markdown, page + "</tbody>\n</table></div>\n")
}

/// That `file` has `text` between the marks of `name`, or put it there.
fn expect_between(file: &str, name: &str, text: &str) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(file);
    // A checkout on Windows may end its lines its own way.
    let whole = std::fs::read_to_string(&path).unwrap().replace("\r\n", "\n");
    let (open, close) = (format!("<!-- {name} -->\n"), format!("<!-- /{name} -->"));
    let start = whole.find(&open).unwrap_or_else(|| panic!("{file} has no {open}")) + open.len();
    let end = start + whole[start..].find(&close).unwrap_or_else(|| panic!("{file} has no {close}"));
    crate::user::expect_asset(file, &whole, &format!("{}\n{text}\n{}", &whole[..start], &whole[end..]));
}

#[test]
fn the_servers_listed_are_those_there_are() {
    let rows: Vec<_> = servers().into_iter().map(|row| [row.of, row.has]).collect();
    let (readme, page) = tables(["Language", "Servers, the first one preferred"], &rows, [false, true]);
    let others: Vec<_> = beside().into_iter().map(|row| [row.has, row.of]).collect();
    let (readme_beside, page_beside) = tables(["Server", "Beside that of"], &others, [true, false]);
    let asked: Vec<_> = ON_REQUEST.iter().map(|known| [vec![known.command.to_string()], vec![known.hint.to_string()]]).collect();
    let (readme_asked, page_asked) = tables(["Server", "What for"], &asked, [true, false]);
    for (file, lists) in [(README, [readme, readme_beside, readme_asked]), (PAGE, [page, page_beside, page_asked])] {
        for (name, text) in ["servers", "linters", "on request"].into_iter().zip(lists) {
            expect_between(file, name, &text);
        }
    }
}

#[test]
#[ignore = "loads the compiled syntax set"]
fn the_syntaxes_listed_are_those_there_are() {
    let names: Vec<String> = crate::syntax::sublime::Syntaxes::load().names().iter().map(|syntax| syntax.name.to_string()).collect();
    expect_between(README, "syntaxes", &format!("{}.\n", names.join(", ")));
    let items: String = names.iter().map(|name| format!("<li>{}</li>\n", escaped(name))).collect();
    expect_between(PAGE, "syntaxes", &format!("<ul class=\"names\">\n{items}</ul>\n"));
}
