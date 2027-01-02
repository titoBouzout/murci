//! Which server answers for a language, and how it is started.

use super::*;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use super::known::{platform, release_bin_dirs, BESIDE, ON_REQUEST};
use crate::syntax::Language;
use crate::user::external::External;
use crate::user::lsp::Lsp;
use crate::workers::program::{executable_in, on_path, whole, ENDINGS};


/// The plugin registry: one row per language server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerSpec {
    /// What it is called wherever it is spoken of, `lsp.json` included.
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    /// Environment the server needs to find what was installed with it — a
    /// gem's `GEM_HOME`, and nothing else so far.
    pub env: Vec<(String, String)>,
    pub found: Found,
    /// It is started in the environment of its project.
    pub python: bool,
    /// The program its install runs first; `None` where we cannot install it.
    pub installer: Option<&'static str>,
    pub first_with: &'static [&'static str],
}

/// `{root}` -> the editor's own server directory.
pub(super) fn expand(text: &str) -> String {
    match crate::user::servers_dir() {
        Some(root) => text.replace("{root}", &root.to_string_lossy()),
        None => text.to_string(),
    }
}

/// A word of an install: one that is a name of `external.json` in braces is
/// what that says, for this machine.
pub(super) fn expand_word(word: &str, external: &External) -> String {
    let name = word.strip_prefix('{').and_then(|word| word.strip_suffix('}'));
    let Some((name, said)) = name.and_then(|name| Some((name, external.said(name)?))) else {
        return expand(word);
    };
    match said.contains("{platform}") {
        true => said.replace("{platform}", platform(name)).replace("{exe}", std::env::consts::EXE_SUFFIX),
        false => said,
    }
}

pub(super) fn expand_env(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(key, value)| (key.to_string(), expand(value)))
        .collect()
}

/// What a file is opened *as*, which is not always what it is.
///
/// Every JSON file this editor is likely to be pointed at has comments in it —
/// its own `settings.json`, `theme.json`, every `keymap.json`, and most of what
/// a project ships as configuration. `vscode-json-language-server` decides
/// whether `//` is an error or a comment purely from the `languageId` it was
/// handed: `"json"` means comments and trailing commas are errors, `"jsonc"`
/// means they are not. Nothing else about the two differs — JSONC is a superset
/// — so the strict reading buys nothing but a wall of squiggles on files that
/// are perfectly well formed, and every JSON file goes in as `"jsonc"`.
///
/// `lsp_id` itself stays what it is: it is also the name a markdown fence and
/// `use` in `lsp.json` go by, and neither of those is about comments.
pub(super) fn open_id(language: Language) -> &'static str {
    match language {
        Language::Json => "jsonc",
        other => other.lsp_id(),
    }
}

/// Where a server's executable actually is: what we installed for ourselves
/// first, then whatever `PATH` finds. Ours wins so that installing one from
/// the editor makes the editor use *that* one, and a project or a
/// distribution's copy is never shadowed by accident — it is simply second.
pub(super) fn resolve(command: &str) -> String {
    if let Some(path) = crate::state::paths::typed(command) {
        // One that is not there keeps its name, to be missed by.
        return whole(&path).unwrap_or(path).to_string_lossy().into_owned();
    }
    if let Some(path) = installed(command) {
        return path.to_string_lossy().into_owned();
    }
    // The system finds a bare name on `PATH`, except on Windows, where it
    // tries `.exe` alone: npm and the like install a `.cmd`.
    if cfg!(windows)
        && let Some(path) = on_path(command)
    {
        return path.to_string_lossy().into_owned();
    }
    command.to_string()
}

/// Where we put a server's executable, if we did.
fn installed(command: &str) -> Option<PathBuf> {
    let release = || crate::user::servers_dir().into_iter().flat_map(|root| release_bin_dirs(&root, command));
    let within = |dir: PathBuf| executable_in(&dir, command, ENDINGS);
    crate::user::server_bin_dirs().into_iter().find_map(within).or_else(|| release().find_map(within))
}

#[cfg(test)]
impl Known {
    /// What runs it, where that is another program.
    pub fn runs_by(&self) -> Option<&'static str> {
        match self.found {
            Found::Run { by, .. } => Some(by),
            _ => None,
        }
    }

    /// What it is told as it starts for a project, when `lsp.json` says nothing.
    pub fn options(&self, root: &Path) -> serde_json::Value {
        let said = Lsp::default().servers.get(self.command).map(|said| said.initialization_options.clone()).unwrap_or_default();
        typescript::placed(said, self.command, Some(root), crate::user::servers_dir().as_deref(), None)
    }

    /// The command line it is started with from our own folder of servers.
    pub fn as_started(&self, workspace: &Path) -> Option<(PathBuf, Vec<String>)> {
        let servers = crate::user::servers_dir()?;
        let program = match self.found {
            Found::Run { by, file } => servers.join(file).is_file().then(|| resolve(by).into())?,
            Found::Typescript => typescript::installed_in(&servers)?,
            // That of the toolchain, where a toolchain brings it.
            _ if self.install.first().is_some_and(|step| step.argv[0] == "rustup") => crate::workers::program::on_path(self.command)?,
            _ => installed(self.command)?,
        };
        let args = self.args.iter().map(|arg| expand(arg).replace("{workspace}", &workspace.to_string_lossy()));
        Some((program, args.collect()))
    }
}

/// What a server of ours needs around it.
#[cfg(test)]
pub fn environment_of(known: &Known) -> Vec<(String, std::ffi::OsString)> {
    let home = home_of(known.install.first().map(|step| step.argv[0])).map(|(name, at)| (name.to_string(), at.into()));
    expand_env(known.env).into_iter().map(|(name, value)| (name, value.into())).chain(home).collect()
}

/// Where the .NET on `PATH` is, for a server that came by it: one of those looks
/// for it only where Microsoft's installer puts it. Unless somebody says already.
pub(super) fn home_of(installer: Option<&str>) -> Option<(&'static str, PathBuf)> {
    const HOME: &str = "DOTNET_ROOT";
    if installer != Some("dotnet") || std::env::var_os(HOME).is_some() {
        return None;
    }
    let dotnet = crate::workers::program::on_path("dotnet")?;
    Some((HOME, home_around(&crate::disk::real(&dotnet).unwrap_or(dotnet))?))
}

/// The folder with what runs programs in it: that of `dotnet`, or beside it where
/// Homebrew has a script by that name.
fn home_around(dotnet: &Path) -> Option<PathBuf> {
    let folder = dotnet.parent()?;
    let beside = folder.parent().map(|above| above.join("libexec"));
    std::iter::once(folder.to_path_buf()).chain(beside).find(|home| home.join("host").join("fxr").is_dir())
}

/// A server Murci knows, as something to start.
fn known(server: &Known, config: &Lsp) -> ServerSpec {
    let told = told(server.command, config);
    ServerSpec {
        name: server.command.to_string(),
        command: told.clone().unwrap_or_else(|| server.command.to_string()),
        args: server.args.iter().map(|arg| expand(arg)).collect(),
        env: expand_env(server.env),
        found: if told.is_some() { Found::Told } else { server.found },
        python: false,
        installer: server.install.first().map(|step| step.argv[0]),
        first_with: server.first_with,
    }
}

/// Where `lsp.json` says a server is, if it does.
fn told(name: &str, config: &Lsp) -> Option<String> {
    config.servers.get(name).map(|said| said.command.trim()).filter(|command| !command.is_empty()).map(str::to_string)
}

/// A server by its name in `lsp.json`: one Murci knows, this language's first,
/// or one that only the user does.
fn named(name: &str, language: Language, config: &Lsp) -> ServerSpec {
    let mut all = known_for(language).chain(every());
    if let Some(server) = all.find(|server| server.command == name) {
        return known(server, config);
    }
    ServerSpec {
        name: name.to_string(),
        command: told(name, config).unwrap_or_else(|| name.to_string()),
        args: Vec::new(),
        env: Vec::new(),
        found: Found::Told,
        python: false,
        installer: None,
        first_with: &[],
    }
}

/// One thing to try starting.
pub(super) struct Launch<'a> {
    pub(super) spec: &'a ServerSpec,
    /// Where it is, when it is not found by its name ([`resolve`]).
    pub(super) program: Option<PathBuf>,
}

/// What would be started for a project now, and the TypeScript or the Python
/// there where that is what its server is about. Another than a server was
/// started on makes it the wrong one.
#[derive(Clone, Debug, PartialEq)]
pub struct Basis {
    command: Option<String>,
    pub(super) program: Option<PathBuf>,
    typescript: Option<(PathBuf, String)>,
    pub(super) python: Option<PathBuf>,
    /// Where Vue's server is, which TypeScript's has a part of in itself.
    pub(super) vue: Option<PathBuf>,
}

/// Asks the disk, for a language whose server depends on it.
pub(super) fn basis(specs: &[ServerSpec], root: Option<&Path>, servers: Option<&Path>) -> Basis {
    let first = launches(specs, root, servers).into_iter().next();
    Basis {
        command: first.as_ref().map(|launch| launch.spec.command.clone()),
        program: first.and_then(|launch| launch.program),
        typescript: root.filter(|_| is_typescript(specs)).and_then(typescript::installed_for),
        python: root.filter(|_| specs.iter().any(|spec| spec.python)).and_then(python::environment_in),
        // Whoever installed it has such files somewhere, and where nobody can
        // say without walking the project.
        vue: is_typescript(specs).then(typescript::vue_server).flatten(),
    }
}

/// Whether what serves a language depends on the TypeScript of its project.
pub(super) fn is_typescript(specs: &[ServerSpec]) -> bool {
    specs.iter().any(|spec| candidates(Language::TypeScript).iter().any(|known| known.command == spec.name))
}

/// Whether what serves a language depends on what is installed in its project.
pub(super) fn is_of_its_project(specs: &[ServerSpec]) -> bool {
    is_typescript(specs) || specs.iter().any(|spec| spec.python)
}

/// What to try for a project, best first: TypeScript's own server where the
/// project has one, and one that says it goes first there. TypeScript's under
/// `servers` is there for want of the others.
pub(super) fn launches<'a>(specs: &'a [ServerSpec], root: Option<&Path>, servers: Option<&Path>) -> Vec<Launch<'a>> {
    let mut found: Vec<Launch> = Vec::with_capacity(specs.len());
    for spec in specs {
        match spec.found {
            Found::Named | Found::Told => {
                let first = root.is_some_and(|root| spec.first_with.iter().any(|name| root.join(name).is_file()));
                found.insert(if first { 0 } else { found.len() }, Launch { spec, program: None });
            }
            Found::Run { by, file } => {
                if servers.is_some_and(|servers| servers.join(file).is_file()) {
                    found.push(Launch { spec, program: Some(resolve(by).into()) });
                }
            }
            // We are what speaks to it: see `relay`.
            Found::Listening => found.push(Launch { spec, program: crate::launch::program().ok() }),
            Found::Typescript => {
                let theirs = root.and_then(typescript::of_project);
                let at = if theirs.is_some() { 0 } else { found.len() };
                if let Some(program) = theirs.or_else(|| typescript::installed_in(servers?)) {
                    found.insert(at, Launch { spec, program: Some(program) });
                }
            }
        }
    }
    // The one of Vue asks TypeScript's, and TypeScript's own does not answer it.
    if is_typescript(specs) && root.is_some_and(typescript::uses_vue) && typescript::vue_server().is_some() {
        ask_vue_first(&mut found);
    }
    found
}

fn ask_vue_first(found: &mut [Launch]) {
    found.sort_by_key(|launch| !typescript::takes_vue(&launch.spec.name));
}

/// One server of a language, whichever of these it turns out to be.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Place {
    id: ServerId,
    /// Best first.
    specs: Vec<ServerSpec>,
    /// Only in the projects set up for it.
    beside: bool,
}

impl Place {
    /// Known by everything that may be tried for it, so that one chosen by name
    /// is not taken for the best of several that starts with it.
    fn of(specs: Vec<ServerSpec>, beside: bool) -> Place {
        let id = specs.iter().map(|spec| spec.name.as_str()).collect::<Vec<_>>().join(", ").into();
        Place { id, specs, beside }
    }
}

/// In a list of `use`: whatever Murci chooses by itself that the list does not.
pub const REST: &str = "...";

/// Whether a server is one that has the files of its language to itself: any
/// that is not known to stand beside one.
fn is_main(name: &str) -> bool {
    !BESIDE.iter().map(|beside| &beside.known).chain(ON_REQUEST).any(|known| known.command == name)
}

/// The best main server of a language, of those known.
fn automatic(language: Language, config: &Lsp) -> Option<Place> {
    let specs: Vec<ServerSpec> = candidates(language).iter().map(|server| known(server, config)).collect();
    (!specs.is_empty()).then(|| Place::of(specs, false))
}

/// The main servers of a language: those named for it, or the best.
fn mains(language: Language, config: &Lsp) -> Vec<Place> {
    let Some(names) = config.chosen_for(language) else { return automatic(language, config).into_iter().collect() };
    let named: Vec<Place> = names.iter().filter(|name| *name != REST && is_main(name)).map(|name| Place::of(vec![self::named(name, language, config)], false)).collect();
    match named.is_empty() && names.iter().any(|name| name == REST) {
        true => automatic(language, config).into_iter().collect(),
        false => named,
    }
}

/// What [`REST`] is in a list: the best main server, where the list names none,
/// and those beside it that it does not name.
fn rest(names: &[String], language: Language, config: &Lsp) -> Vec<Place> {
    let is_named = |name: &str| names.iter().any(|other| other == name);
    let has_main = names.iter().any(|name| name != REST && is_main(name));
    let main = (!has_main).then(|| automatic(language, config)).flatten();
    let others = also_of(language).into_iter().flat_map(|other| mains(other, config));
    let others = others.filter(|place| !place.specs.iter().any(|spec| is_named(&spec.name)));
    let beside = BESIDE.iter().filter(|beside| beside.languages.contains(&language) && !is_named(beside.known.command));
    main.into_iter()
        .chain(others)
        .chain(beside.map(|beside| Place::of(vec![known(&beside.known, config)], true)))
        .collect()
}

/// What somebody picks of the servers of a language.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pick {
    /// What Murci chooses by itself.
    Automatic,
    Nothing,
    /// This one too, or not any more. A main one takes the place of the one
    /// there was.
    Server(String),
}

/// `use` once that is picked. The languages that have the same servers, and the
/// same one picked, follow: two of them for one project would each have half of
/// it. One that was given another keeps it.
pub fn picked(config: &Lsp, language: Language, pick: &Pick) -> BTreeMap<String, Vec<String>> {
    let automatic = || vec![REST.to_string()];
    let names_of = |language: Language| config.chosen_for(language).cloned().unwrap_or_else(automatic);
    fn main_of(names: &[String]) -> Option<&String> {
        names.iter().find(|name| *name != REST && is_main(name)).or_else(|| names.iter().find(|name| *name == REST))
    }
    let names = names_of(language);
    let servers = |language: Language| candidates(language).iter().map(|known| known.command);
    let is_alike = |other: Language| servers(other).next().is_some() && servers(other).eq(servers(language)) && main_of(&names).is_some() && main_of(&names_of(other)) == main_of(&names);
    let has = |other: Language, name: &str| match BESIDE.iter().find(|beside| beside.known.command == name) {
        Some(beside) => beside.languages.contains(&other),
        None => true,
    };
    let follows = |other: Language| match pick {
        Pick::Automatic => is_alike(other),
        Pick::Nothing => false,
        Pick::Server(name) => is_alike(other) && has(other, name),
    };
    let is_removed = matches!(pick, Pick::Server(name) if names.contains(name));
    let after = |of: Language, mut names: Vec<String>| {
        match pick {
            Pick::Automatic if of == language || names == names_of(language) => return automatic(),
            // The linters chosen for another alone are its own.
            Pick::Automatic => {
                names.retain(|other| other != REST && !is_main(other));
                names.insert(0, REST.to_string());
            }
            Pick::Nothing => return Vec::new(),
            Pick::Server(name) if is_removed => {
                names.retain(|other| other != name);
                // With the last of them gone it is as if none had been picked.
                if names.is_empty() {
                    return automatic();
                }
            }
            Pick::Server(name) if names.contains(name) => {}
            Pick::Server(name) if is_main(name) => {
                let was_none = names.is_empty();
                names.retain(|other| other == REST || !is_main(other));
                names.insert(0, name.clone());
                if was_none {
                    names.push(REST.to_string());
                }
            }
            Pick::Server(name) => names.push(name.clone()),
        }
        names
    };
    let mut chosen = config.chosen.clone();
    for language in Language::ALL.iter().copied().filter(|other| *other != language && follows(*other)).chain([language]) {
        let names = after(language, names_of(language));
        chosen.retain(|name, _| Language::called(name) != language);
        if names != automatic() {
            // A syntax without a row is best known by its name.
            let called = if matches!(language, Language::Other(_)) { language.name() } else { language.lsp_id() };
            chosen.insert(called.to_string(), names);
        }
    }
    chosen
}

/// One that may be picked for a language, and whether it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub name: String,
    /// What it needs, or how it is got.
    pub about: &'static str,
    pub picked: bool,
    pub can_install: bool,
}

/// Every server to pick from: the language's own, those beside it, those of no
/// language, and what the user names.
pub fn choices(config: &Lsp, language: Language) -> Vec<Choice> {
    let names = config.chosen_for(language).map_or(&[][..], Vec::as_slice);
    let is_picked = |name: &str| names.iter().any(|other| other == name);
    let of = |known: &'static Known| Choice {
        name: known.command.to_string(),
        about: known.hint,
        picked: is_picked(known.command),
        can_install: !known.install.is_empty(),
    };
    let mut choices: Vec<Choice> = known_for(language).chain(ON_REQUEST).map(of).collect();
    for name in names.iter().filter(|name| *name != REST) {
        if !choices.iter().any(|choice| choice.name == *name) {
            choices.push(Choice { name: name.clone(), about: "", picked: true, can_install: false });
        }
    }
    choices
}

/// Which servers of a language are on this machine, ours or not. Asks the disk.
pub fn here(config: &Lsp, language: Language, root: Option<&Path>) -> HashSet<String> {
    let servers = crate::user::servers_dir();
    let is_here = |spec: &ServerSpec| {
        let launches = launches(std::slice::from_ref(spec), root, servers.as_deref());
        let program = launches.first().map(|launch| launch.program.clone().unwrap_or_else(|| resolve(&spec.command).into()));
        program.is_some_and(|program| match program.is_absolute() {
            true => program.is_file(),
            false => on_path(&program.to_string_lossy()).is_some(),
        })
    };
    choices(config, language).into_iter().filter(|choice| is_here(&named(&choice.name, language, config))).map(|choice| choice.name).collect()
}

/// Which servers each language has, by what `lsp.json` says. Worked out when
/// that is read, and the same on both sides: the state asks it whose a file is,
/// the worker what to start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Registry {
    /// In the order they are asked.
    served: HashMap<Language, Vec<Place>>,
}

impl Default for Registry {
    fn default() -> Registry {
        Registry::of(&Lsp::default())
    }
}

impl Registry {
    /// A language `use` says nothing of has the best server installed of those
    /// known for it, and the ones its project is set up for. One it does has
    /// those it names, all of them, and no other in their place; [`REST`] among
    /// them is what Murci would choose beside those.
    pub fn of(config: &Lsp) -> Registry {
        let places = |language: Language| {
            let automatic = [REST.to_string()];
            let names = config.chosen_for(language).map_or(&automatic[..], Vec::as_slice);
            let mut seen = HashSet::new();
            let mut places = Vec::new();
            for name in names.iter().filter(|name| seen.insert(*name)) {
                match name == REST {
                    true => places.extend(rest(names, language, config)),
                    false => places.push(Place::of(vec![named(name, language, config)], false)),
                }
            }
            places
        };
        // And a syntax we have no row for, where somebody named it.
        let others = config.chosen.keys().map(|name| Language::called(name)).filter(|language| matches!(language, Language::Other(_)));
        let mut served: HashMap<Language, Vec<Place>> =
            Language::ALL.iter().copied().chain(others).map(|language| (language, places(language))).filter(|(_, places)| !places.is_empty()).collect();
        // One that reads other languages too has nothing of a Python to know.
        let elsewhere: HashSet<ServerId> = served.iter().filter(|(language, _)| **language != Language::Python).flat_map(|(_, places)| places).map(|place| place.id.clone()).collect();
        let of_python: HashSet<ServerId> = served.get(&Language::Python).into_iter().flatten().map(|place| place.id.clone()).filter(|id| !elsewhere.contains(id)).collect();
        for place in served.values_mut().flatten().filter(|place| of_python.contains(&place.id)) {
            place.specs.iter_mut().for_each(|spec| spec.python = true);
        }
        Registry { served }
    }

    /// Whether any server is meant for a language: what decides whether a
    /// question is worth asking at all.
    pub fn serves(&self, language: Language) -> bool {
        self.served.contains_key(&language)
    }

    /// The servers that have the files of a language in a project, in the order
    /// they are asked. `set_up` are those the project has the files of
    /// ([`set_up_for`](crate::workers::project::set_up_for)).
    ///
    /// Each is the thing there is one of per project, and it is not the language.
    /// `typescript-language-server` answers for JavaScript, TypeScript and TSX
    /// alike; keying a server by the language instead started three of them for
    /// one project — three node processes, three copies of the same index, and
    /// three disagreeing ideas of which files are open. A `.d.ts` named by the
    /// JavaScript one's answer went to the TypeScript one, which had never been
    /// told the file exists and said nothing at all.
    ///
    /// What may be tried rather than the one that turns out to be installed,
    /// so the answer is the same for two languages however the machine is set up:
    /// falling through to a second candidate is a property of this machine, and
    /// the languages that share a server share it there too.
    pub fn keys(&self, language: Language, root: &Root, set_up: &[&str]) -> Vec<Key> {
        let here = |place: &&Place| !place.beside || place.specs.iter().any(|spec| set_up.contains(&spec.name.as_str()));
        self.served.get(&language).into_iter().flatten().filter(here).map(|place| (place.id.clone(), root.clone())).collect()
    }

    /// The first of them, for what one server is enough for.
    pub fn key(&self, language: Language, root: Root) -> Option<Key> {
        let main = self.served.get(&language)?.iter().find(|place| !place.beside)?;
        Some((main.id.clone(), root))
    }

    /// Whether a server is used for a language whatever else is installed: the
    /// best of those to be tried, or one beside them.
    pub fn runs_first(&self, language: Language, name: &str) -> bool {
        self.served.get(&language).is_some_and(|places| places.iter().any(|place| place.specs.first().is_some_and(|spec| spec.name == name)))
    }

    /// Whether a server is in another program, which may be opened at any time.
    pub fn is_elsewhere(&self, id: &ServerId) -> bool {
        self.specs(id).iter().any(|spec| spec.found == Found::Listening)
    }

    /// What to try for a server, best first. Nothing for one that is not meant
    /// for any language any more.
    pub fn specs(&self, id: &ServerId) -> &[ServerSpec] {
        self.served.values().flatten().find(|place| place.id == *id).map_or(&[], |place| &place.specs)
    }

    /// The name of the first to be tried for a server, until one is running.
    pub fn best<'a>(&'a self, key: &'a Key) -> &'a str {
        self.specs(&key.0).first().map_or(&key.0, |spec| &spec.name)
    }

    /// Every language this server answers for.
    pub fn languages<'a>(&'a self, id: &'a ServerId) -> impl Iterator<Item = Language> + 'a {
        self.served.iter().filter(move |(_, places)| places.iter().any(|place| place.id == *id)).map(|(language, _)| *language)
    }

    /// The languages whose servers are not what they are in `other`.
    pub fn changed<'a>(&'a self, other: &'a Registry) -> impl Iterator<Item = Language> + 'a {
        let all: HashSet<Language> = self.served.keys().chain(other.served.keys()).copied().collect();
        all.into_iter().filter(|language| self.served.get(language) != other.served.get(language))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As Microsoft's installer and the distributions have it, and as Homebrew does.
    #[test]
    fn the_home_of_dotnet_is_found_from_the_program() {
        let root = crate::testing::temp_path("dotnet");
        for home in ["plain", "brew/libexec"] {
            std::fs::create_dir_all(root.join(home).join("host/fxr")).unwrap();
        }
        assert_eq!(home_around(&root.join("plain/dotnet")), Some(root.join("plain")));
        assert_eq!(home_around(&root.join("brew/bin/dotnet")), Some(root.join("brew/libexec")));
        assert_eq!(home_around(&root.join("none/bin/dotnet")), None);
    }

    fn order(config: &Lsp, language: Language, project: &Path, servers: &Path) -> Vec<(String, Option<PathBuf>)> {
        let registry = Registry::of(config);
        launches(registry.specs(&registry.key(language, None).expect("a server").0), Some(project), Some(servers)).into_iter().map(|launch| (launch.spec.name.clone(), launch.program)).collect()
    }

    /// Which TypeScript answers is the project's to say, or the user's: never
    /// the file's that happened to need it first.
    #[test]
    fn a_projects_own_server_goes_first_and_a_chosen_one_is_the_only_one() {
        let root = crate::testing::temp_root().join("murci-native-typescript");
        let program = typescript::pretend(&root.join("new"), "7.1.2").expect("write");
        typescript::pretend(&root.join("old"), "5.9.3").expect("write");
        std::fs::create_dir_all(root.join("deno")).expect("a folder");
        std::fs::write(root.join("deno/deno.json"), "{}").expect("write");
        let servers = root.join("servers");
        let ours = typescript::pretend(&servers.join(typescript::OURS), "7.1.2").expect("write");
        let tsc = |program: &PathBuf| ("tsc".to_string(), Some(program.clone()));
        let other = |name: &str| (name.to_string(), None);
        for language in [Language::JavaScript, Language::TypeScript, Language::Tsx] {
            let first = |project: &str| order(&Lsp::default(), language, &root.join(project), &servers)[0].clone();
            assert_eq!(first("new"), tsc(&program));
            assert_eq!(first("old"), other("typescript-language-server"));
            assert_eq!(first("deno"), other("deno"));
            let only = |name: &str, project: &str| {
                let config = Lsp { chosen: [(language.lsp_id().to_string(), vec![name.to_string()])].into(), ..Lsp::default() };
                order(&config, language, &root.join(project), &servers)
            };
            assert_eq!(only("typescript-language-server", "new"), [other("typescript-language-server")]);
            assert_eq!(only("tsc", "new"), [tsc(&program)]);
            assert_eq!(only("tsc", "old"), [tsc(&ours)]);
        }
    }

    /// A main server is picked instead of another, and a linter beside it; what
    /// shares its servers with the language is told the same.
    #[test]
    fn picking_a_server_writes_what_is_used() {
        let use_ = |text: &str| crate::user::jsonc::from_str::<Lsp>(&format!(r#"{{ "use": {text} }}"#)).expect("reads");
        let after = |config: &str, language, pick: Pick| serde_json::to_string(&picked(&use_(config), language, &pick)).unwrap();
        let server = |name: &str| Pick::Server(name.to_string());
        let (python, css) = (Language::Python, Language::Scss);
        assert_eq!(after("{}", python, server("basedpyright-langserver")), r#"{"python":["basedpyright-langserver","..."]}"#);
        assert_eq!(after(r#"{"python": ["ty", "ruff"]}"#, python, server("pylsp")), r#"{"python":["pylsp","ruff"]}"#);
        assert_eq!(after("{}", python, server("harper-ls")), r#"{"python":["...","harper-ls"]}"#);
        assert_eq!(after(r#"{"python": ["ty", "..."]}"#, python, server("ty")), "{}");
        assert_eq!(after(r#"{"python": ["ty"]}"#, python, Pick::Automatic), "{}");
        assert_eq!(after("{}", python, Pick::Nothing), r#"{"python":[]}"#);
        assert_eq!(after("{}", css, server("some-sass-language-server")).matches("some-sass").count(), 3, "CSS and Less have the same");
        // What was chosen apart stays, and a linter goes where it reads.
        let apart = r#"{"javascript": ["flow"], "typescript": ["vtsls"]}"#;
        assert_eq!(after(apart, Language::TypeScript, server("vscode-eslint-language-server")), r#"{"javascript":["flow"],"typescript":["vtsls","vscode-eslint-language-server"]}"#);
        assert_eq!(after("{}", Language::Css, server("biome")), r#"{"css":["...","biome"]}"#);
        assert_eq!(after(r#"{"typescript": ["vtsls"]}"#, Language::TypeScript, Pick::Nothing), r#"{"typescript":[]}"#);
        // None is an answer too, and the linters of another are its own.
        let none = r#"{"javascript": [], "typescript": ["vscode-eslint-language-server"]}"#;
        assert_eq!(after(none, Language::TypeScript, server("vscode-eslint-language-server")), r#"{"javascript":[]}"#);
        assert_eq!(after(none, Language::TypeScript, server("vtsls")), r#"{"javascript":[],"typescript":["vtsls","vscode-eslint-language-server"]}"#);
        let linted = r#"{"javascript": ["vtsls", "oxlint"], "typescript": ["vtsls"]}"#;
        assert_eq!(after(linted, Language::TypeScript, Pick::Automatic), r#"{"javascript":["...","oxlint"]}"#);
        // A syntax without a row, and plain text, are found again.
        let commit = Language::of_syntax("A Commit Of Some Kind");
        for (language, called) in [(commit, "A Commit Of Some Kind"), (Language::PlainText, "plaintext"), (Language::FortranFixed, "FortranFixedForm")] {
            let chosen = picked(&Lsp::default(), language, &server("harper-ls"));
            assert!(chosen.contains_key(called), "{chosen:?}");
            let config = Lsp { chosen, ..Lsp::default() };
            assert!(Registry::of(&config).serves(language), "{called}");
            assert!(picked(&config, language, &Pick::Automatic).is_empty(), "{called}");
        }
        // Spelled another way, it is that language still.
        assert_eq!(after(r#"{"Python": ["ty"]}"#, python, Pick::Automatic), "{}");

        let named = |config: &str, language, set_up: &[&str]| Registry::of(&use_(config)).keys(language, &None, set_up).into_iter().map(|(id, _)| id.to_string()).collect::<Vec<_>>();
        assert_eq!(named(r#"{"python": ["ty", "..."]}"#, python, &["ruff"]), ["ty", "ruff"]);
        assert_eq!(named(r#"{"python": ["ty", "..."]}"#, python, &[]), ["ty"]);
        assert_eq!(named(r#"{"python": ["...", "harper-ls"]}"#, python, &[]).len(), 2);
        // Vue's has TypeScript's with it, unless it is said without.
        assert_eq!(named("{}", Language::Vue, &[]).len(), 2);
        assert_eq!(named("{}", Language::Vue, &[])[1], named("{}", Language::TypeScript, &[])[0]);
        assert_eq!(named(r#"{"vue": ["vue-language-server"]}"#, Language::Vue, &[]).len(), 1);
        // And what was chosen for TypeScript is what it has.
        assert_eq!(named(r#"{"typescript": ["vtsls", "..."]}"#, Language::Vue, &[]), ["vue-language-server", "vtsls"]);
        assert_eq!(named(r#"{"typescript": []}"#, Language::Vue, &[]), ["vue-language-server"]);
        let choices = choices(&use_(r#"{"python": ["mine", "ruff"]}"#), python);
        assert_eq!(choices.iter().filter(|choice| choice.picked).map(|choice| choice.name.as_str()).collect::<Vec<_>>(), ["ruff", "mine"]);
    }

    /// With Vue's server there, those it can ask go first in a project of its,
    /// whatever TypeScript the project has.
    #[test]
    fn what_vue_can_ask_goes_first_where_there_is_vue() {
        let root = crate::testing::temp_root().join("murci-lsp-vue-first");
        std::fs::create_dir_all(&root).expect("made");
        std::fs::write(root.join("deno.json"), "{}").expect("written");
        let specs: Vec<ServerSpec> = candidates(Language::TypeScript).iter().map(|server| super::known(server, &Lsp::default())).collect();
        let mut found = launches(&specs, Some(&root), None);
        assert_eq!(found[0].spec.name, "deno");
        ask_vue_first(&mut found);
        assert!(typescript::takes_vue(&found[0].spec.name));
    }

    /// One that another program runs is there once its file is.
    #[test]
    fn a_server_that_another_program_runs_waits_for_its_file() {
        let servers = crate::testing::temp_root().join("murci-lsp-run-by");
        let config = Lsp::default();
        let (known, file) = every().find_map(|known| match known.found { Found::Run { file, .. } => Some((known, file)), _ => None }).expect("one");
        let specs = [super::known(known, &config)];
        assert!(launches(&specs, None, Some(&servers)).is_empty());
        let file = servers.join(file);
        std::fs::create_dir_all(file.parent().expect("a folder")).expect("made");
        std::fs::write(&file, "").expect("written");
        assert_eq!(launches(&specs, None, Some(&servers)).len(), 1);
    }

    #[test]
    fn what_lsp_json_says_of_a_language_is_what_serves_it() {
        let config: Lsp = crate::user::jsonc::from_str(
            r#"{ "use": { "python": ["ty"], "php": ["mine"], "lua": [], "go": ["rust-analyzer"] },
                 "servers": { "mine": { "command": "/opt/php-ls" }, "clangd": { "command": "/opt/clangd" } } }"#,
        )
        .expect("reads");
        let registry = Registry::of(&config);
        let named = |language| registry.keys(language, &None, &[]).into_iter().map(|(id, _)| id.to_string()).collect::<Vec<_>>();
        assert_eq!(named(Language::Python), ["ty"]);
        assert_eq!(named(Language::Php), ["mine"]);
        assert_eq!(registry.specs(&"mine".into())[0].command, "/opt/php-ls");
        assert!(!registry.serves(Language::Lua) && registry.key(Language::Lua, None).is_none());
        // One known for another language is that one, and one process with it.
        assert_eq!(registry.key(Language::Go, None), registry.key(Language::Rust, None));
        // Said where it is, it is still in its place among the others.
        let c = registry.specs(&registry.key(Language::C, None).expect("a server").0);
        assert_eq!((c[0].name.as_str(), c[0].command.as_str(), c[0].found), ("clangd", "/opt/clangd", Found::Told));
        assert!(c.len() > 1);
        // Each named is a server of its own, and one that stands beside is only
        // where the project is set up for it, unless it is named.
        let several = Registry::of(&crate::user::jsonc::from_str(r#"{ "use": { "python": ["ty", "ruff", "ty"] } }"#).expect("reads"));
        let of = |registry: &Registry, set_up: &[&str]| registry.keys(Language::Python, &None, set_up).into_iter().map(|(id, _)| id.to_string()).collect::<Vec<_>>();
        assert_eq!(of(&several, &[]), ["ty", "ruff"]);
        assert_eq!(of(&Registry::default(), &[]).len(), 1);
        assert_eq!(of(&Registry::default(), &["ruff"])[1..], ["ruff"]);
        assert!(several.specs(&"ruff".into())[0].python);

        let mut changed: Vec<&str> = registry.changed(&Registry::default()).map(Language::lsp_id).collect();
        changed.sort_unstable();
        assert_eq!(changed, ["c", "cpp", "go", "lua", "objective-c", "objective-cpp", "php", "python"]);
    }
}
