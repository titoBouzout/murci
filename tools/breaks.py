"""Break the code for the new checks to notice. Temporary: `breaks.py SET` leaves it broken."""
import sys
BREAKS = {
    "tests": [
        ("src/git/mod.rs", "let rel = composed(rel);", "let rel = std::borrow::Cow::Borrowed(rel);"),
        ("src/workers/fs.rs", "        let _ = self.tree.send(FsRequest::Quiet(None));", ""),
    ],
    "one": [
        ("src/user/mod.rs", '"Caskroom", "WinGet"', '"Caskroon", "WinGet"'),
        ("src/state/repositories.rs", "if let Some(second) = second {", "if let Some(second) = second.filter(|_| false) {"),
        ("src/workers/program.rs", "        true => on_path(\"git\").map(quiet)", "        true => Some(std::path::PathBuf::from(\"/usr/bin/git\")).map(quiet)"),
    ],
    "two": [("src/workers/fs.rs", "        let _ = self.tree.send(FsRequest::Quiet(None));", "")],
}
for path, there, put in BREAKS[sys.argv[1]]:
    text = open(path, encoding="utf8").read()
    assert text.count(there) == 1, (path, there, text.count(there))
    open(path, "w", encoding="utf8").write(text.replace(there, put))
