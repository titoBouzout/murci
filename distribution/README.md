# Distribution

How Murci is published, for whoever publishes it. What a user does is in the main
`README.md`, and nothing a user reads links here. `package-managers.md` says which
package managers there are, and which are to come.

## Releasing a version

```sh
make release
```

It releases what master has on GitHub, and there is no taking it back. A push by
itself releases nothing: `check.yml` only tests it.

`release.yml` counts one more than the last tag (`AGENTS.md`, the version rule),
builds and tries every package, and has `check.yml` test the commit unless it had
passed. Only when all of it went well does its job `tag` write the number in a commit
that only the new tag has. The tag starts `publish.yml`, which gives out those same
files: the release with its downloads, and every package below but `npm/` and
`store/`. A job that failed for a reason of its own is run again with
`gh run rerun ID --failed`, within the days the files are kept (`retention-days`).

To rehearse it on another branch, everything but the tag:

```sh
gh workflow run release.yml --ref BRANCH
```

## Secrets

All but the last are in the environment `packages` of the repository on GitHub,
which only `v…` tags can read. Without Homebrew's, winget's or Chocolatey's, a release leaves that package
manager out, with a warning.

| Secret | For | From |
|---|---|---|
| `PACKAGES_KEY` | Signing for `pacman`, `dnf` and `apt` | The key below |
| `HOMEBREW_TAP_KEY` | Writing in `titoBouzout/homebrew-murci`, and only there | A deploy key of that repository |
| `WINGET_TOKEN` | Pull requests to `microsoft/winget-pkgs` | GitHub's settings: a classic token with the scope `public_repo` |
| `CHOCOLATEY_KEY` | Sending the package | The account's page on community.chocolatey.org |
| `TAG_KEY` | Putting the tag of a version | A deploy key of this repository that can write, in the environment `tag`, which only master can read |

```sh
gh secret set NAME --repo titoBouzout/murci --env packages < FILE
```

**The signing key** never expires. `murci.asc` is its public half, which users are
given. Losing the secret half means that every user trusts another one by hand, so
keep a copy. `sign.sh` signs with it.

## What each folder does

`fill.sh` puts a version and its sums in the recipes, and `set-version.sh` the
version in Cargo's files.

### `pacman/`: Arch Linux

A repository of our own, in the files of the release named `pacman`. `build.sh`
makes the package and the index, and each version replaces the one before. That
release was made by hand: a workflow may not tag a commit whose workflows differ
from those of master.

To try it, where there is podman or docker:

```sh
podman run --rm -v "$PWD:/murci:z" -w /murci archlinux:base-devel \
  distribution/pacman/build.sh VERSION murci-linux-x86_64.tar.gz OUT
```

The `PKGBUILD` of each version is a file of its release too: `makepkg -si` beside
it installs that version without the repository.

### `rpm/`: Fedora, Red Hat, openSUSE

A repository of our own. `build.sh` makes the package, which is a file of its
version's release. `index.sh` makes the index, which is on GitHub Pages, since it
wants folders and a release has none.

Red Hat has to be 10 or later, for the C library `release.yml` builds with. On
openSUSE nobody has tried it: it would be `zypper addrepo` with the address of
`murci.repo`, and `zypper install murci`.

### `apt/`: Ubuntu and Debian

A repository of our own, on GitHub Pages, package included. `build.sh` makes the
package and `index.sh` the repository. It needs Ubuntu 22.04, Debian 12 or later.

**Pages holds `rpm/` and `apt/`.** A site made there one day has to keep both.

### `homebrew/`: macOS and Linux

`murci.rb` is the recipe, and a tag writes it in `titoBouzout/homebrew-murci`,
where Homebrew looks for it. A Mac builds Murci from source, which needs no
signature of Apple's; Linux takes our build. That repository installs each new
recipe on both, and has a Mac build any commit when asked:

```sh
gh workflow run check.yml --repo titoBouzout/homebrew-murci -f commit=SHA
```

### `winget/`: Windows

`submit.sh` asks for each version with a pull request to `microsoft/winget-pkgs`,
from a fork it makes, and people there let it in. One still waiting is brought up to
the new version. Then it is
`winget install TitoBouzout.Murci`.

### `chocolatey/`: Windows

A tag sends the package, and people there review it. Then it is
`choco install murci`.

### `npm/`

Only holds a name, `murci-editor`: npm refuses `murci` as too similar to another
package. `npm publish` in the folder publishes it.

### `store/`: Microsoft Store

`msix.ps1` makes the package on Windows, out of a built `murci.exe`. The Store
signs it. Submitting it is by hand.
