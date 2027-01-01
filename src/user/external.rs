//! `settings/external.json`: where everything that is not ours to ship is
//! downloaded from.
//!
//! An address moves, a release is withdrawn, a package changes hands, and the
//! build that knew the old one is still installed: each is an answer here, so
//! that a person can put it right without waiting for another build. Read when
//! an install starts, and by nothing else. An empty one is the built-in one.

use serde::{Deserialize, Serialize};

pub const EXTERNAL: &str = "settings/external.json";
pub const DEFAULT_EXTERNAL: &str = include_str!("../../assets/settings/external.json");

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct External {
    pub language_tool: String,
    pub java: String,
    pub syntaxes: String,
    pub clangd: String,
    pub lua_language_server: String,
    pub marksman: String,
    pub jdtls: String,
    pub pyright: String,
    pub basedpyright: String,
    pub ty: String,
    pub pyrefly: String,
    pub pylsp: String,
    pub ruff: String,
    pub biome: String,
    pub oxlint: String,
    pub jedi_language_server: String,
    pub typescript_language_server: String,
    pub typescript: String,
    pub native_typescript_server: String,
    pub vtsls: String,
    pub vscode_servers: String,
    pub tombi: String,
    pub taplo: String,
    pub gopls: String,
    pub csharp_ls: String,
    pub ruby_lsp: String,
    pub solargraph: String,
    pub intelephense: String,
    pub bash_language_server: String,
    pub yaml_language_server: String,
}

impl Default for External {
    fn default() -> External {
        External {
            language_tool: "https://languagetool.org/download/LanguageTool-stable.zip".into(),
            java: "https://api.adoptium.net/v3/binary/latest/21/ga/{system}/{processor}/jre/hotspot/normal/eclipse".into(),
            // The archive `build.rs` compiles the built-in set from.
            syntaxes: "https://codeload.github.com/sublimehq/Packages/tar.gz/refs/heads/master".into(),
            clangd: "https://github.com/clangd/clangd/releases/download/23.1.0/clangd-{platform}-23.1.0.zip".into(),
            lua_language_server: "https://github.com/LuaLS/lua-language-server/releases/download/3.19.4/lua-language-server-3.19.4-{platform}".into(),
            marksman: "https://github.com/artempyanykh/marksman/releases/latest/download/{platform}".into(),
            // The last that runs on Java 21; those after it want 25.
            jdtls: "https://download.eclipse.org/jdtls/milestones/1.61.0/jdt-language-server-1.61.0-202609031315.tar.gz".into(),
            pyright: "pyright".into(),
            basedpyright: "basedpyright".into(),
            ty: "ty".into(),
            pyrefly: "pyrefly".into(),
            pylsp: "python-lsp-server".into(),
            ruff: "ruff".into(),
            biome: "@biomejs/biome".into(),
            oxlint: "oxlint".into(),
            jedi_language_server: "jedi-language-server".into(),
            typescript_language_server: "typescript-language-server".into(),
            // From 7 on it has no `lib/tsserver.js`, and without one every
            // hover comes back `null`.
            typescript: "typescript@6".into(),
            native_typescript_server: "typescript@^7.1".into(),
            vtsls: "@vtsls/language-server".into(),
            // The servers of VS Code, which Microsoft does not publish apart from
            // it. One person's package, so exactly the release that was read.
            vscode_servers: "@t1ckbase/vscode-langservers-extracted@2.0.6".into(),
            tombi: "tombi".into(),
            taplo: "taplo-cli".into(),
            gopls: "golang.org/x/tools/gopls@latest".into(),
            csharp_ls: "csharp-ls".into(),
            ruby_lsp: "ruby-lsp".into(),
            solargraph: "solargraph".into(),
            intelephense: "intelephense".into(),
            bash_language_server: "bash-language-server".into(),
            yaml_language_server: "yaml-language-server".into(),
        }
    }
}

impl External {
    pub fn load(last: &External) -> (External, Vec<String>) {
        super::read_answers::<External>(EXTERNAL, super::external_path(), last)
    }

    /// Write it back, from a worker. See `lsp::Lsp::save`.
    pub fn save(&self) -> Result<String, String> {
        super::save_answers(EXTERNAL, super::external_path(), self, &External::default(), DOCS, |text| {
            super::answers_in::<External>(EXTERNAL, text, &External::default()).0
        })
    }

    /// What it says under a name, if it is one of the names here.
    pub fn said(&self, name: &str) -> Option<String> {
        let of = |external: &External| {
            let all = serde_json::to_value(external).ok()?;
            Some(all.get(name)?.as_str()?.trim().to_string())
        };
        of(self).filter(|said| !said.is_empty()).or_else(|| of(&External::default()))
    }
}

/// Every entry, and the line above it. Read by the settings window as well as
/// by the test below.
pub const DOCS: &[(&str, &str)] = &[
    ("language_tool", "Address of LanguageTool, which checks spelling and grammar: a .zip with everything in one folder."),
    ("java", "Address of the Java that LanguageTool runs on: a .zip on Windows, a .tar.gz elsewhere, with everything in one folder. {system} is linux, alpine-linux, mac or windows, and {processor} is x64 or aarch64."),
    ("syntaxes", "Address Update Sublime Syntaxes downloads from: a .tar.gz with one folder of <Package>/<Name>.sublime-syntax files."),
    ("clangd", "Address of the C and C++ server: a .zip. {platform} is linux, mac or windows. The version is in it twice."),
    ("lua_language_server", "Address of the Lua server. {platform} is the end of the name for this computer, like linux-x64.tar.gz or win32-x64.zip. The version is in it twice."),
    ("marksman", "Address of the Markdown server, a program and not an archive. {platform} is its name for this computer, like marksman-linux-x64 or marksman.exe."),
    ("jdtls", "Address of the Java server: a .tar.gz. One that needs a newer Java than yours does not start."),
    ("pyright", "npm package of the Python server pyright. A version goes after an @: pyright@1.1.400."),
    ("basedpyright", "pip package of the Python server basedpyright. A version goes after ==: basedpyright==1.31.0."),
    ("ty", "pip package of the Python server ty."),
    ("pyrefly", "pip package of the Python server pyrefly."),
    ("pylsp", "pip package of the Python server pylsp."),
    ("ruff", "pip package of the Python linter ruff."),
    ("biome", "npm package of the linter biome."),
    ("oxlint", "npm package of the linter oxlint."),
    ("jedi_language_server", "pip package of the Python server jedi-language-server."),
    ("typescript_language_server", "npm package of the JavaScript and TypeScript server."),
    ("typescript", "npm package of the TypeScript that server uses. It does not work with 7 or later."),
    ("native_typescript_server", "npm package of TypeScript's own server, which is in it from 7.1 on."),
    ("vtsls", "npm package of the JavaScript and TypeScript server vtsls."),
    ("vscode_servers", "npm package with the HTML, CSS and JSON servers of VS Code."),
    ("tombi", "npm package of the TOML server tombi."),
    ("taplo", "cargo package of the TOML server taplo."),
    ("gopls", "Go module of the Go server, with its version after an @."),
    ("csharp_ls", "dotnet tool of the C# server."),
    ("ruby_lsp", "gem of the Ruby server ruby-lsp."),
    ("solargraph", "gem of the Ruby server solargraph."),
    ("intelephense", "npm package of the PHP server."),
    ("bash_language_server", "npm package of the shell script server."),
    ("yaml_language_server", "npm package of the YAML server."),
];

/// Where the settings window puts a heading in this file.
pub const SECTIONS: &[(&str, &str)] = &[
    ("language_tool", "Tools and Definitions"),
    ("clangd", "Language Servers by Address"),
    ("pyright", "Language Servers by Package"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_heading_names_an_entry() {
        super::super::assert_sections(DOCS, SECTIONS);
    }

    #[test]
    fn every_entry_is_documented() {
        super::super::assert_documented(&External::default(), DOCS);
    }

    #[test]
    fn the_template_is_what_we_would_write() {
        super::super::expect_asset(
            "assets/settings/external.json",
            DEFAULT_EXTERNAL,
            &crate::user::documented(&External::default(), DOCS).unwrap(),
        );
    }

    #[test]
    fn an_empty_answer_is_the_built_in_one() {
        let external = External { clangd: " ".into(), pyright: "pyright@1".into(), ..External::default() };
        assert_eq!(external.said("clangd"), Some(External::default().clangd));
        assert_eq!(external.said("pyright").as_deref(), Some("pyright@1"));
        assert_eq!(external.said("root"), None);
    }
}
