# Distribution

How Murci gets to people by other ways than a download, a folder for each.

## A version

The last number of `version` in `Cargo.toml` goes up by one, and only ever that
one (`AGENTS.md`, the version rule). `cargo check` writes it in `Cargo.lock` too.
Once that commit is pushed and has passed, its tag is:

```sh
git tag v1.0.1 && git push origin v1.0.1
```

A push without a tag is tested, and every package is built and tried, but nobody
is given anything. With the tag, `check.yml` does the rest: the release with its downloads, and the packages below
that are not made by hand.

## The key

Packages are signed with one key, which never expires. `murci.asc` is its public
half, and users are given that. The secret half is in the environment `packages`
of the repository on GitHub, as `PACKAGES_KEY`, which only `v…` tags can read:

```sh
gh secret set PACKAGES_KEY --env packages < murci-packages.secret.asc
```

Losing it means every user trusts another one by hand, so keep a copy.

## `pacman/`: Arch Linux

A repository of our own, in the files of the release named `pacman`. Pushing a
`v…` tag does everything: `check.yml` builds, `build.sh` makes the package and
the index, `../sign.sh` signs them, and they replace what the release holds.

What a user does, once:

```sh
curl -O https://raw.githubusercontent.com/titoBouzout/murci/master/distribution/murci.asc
sudo pacman-key --add murci.asc
sudo pacman-key --lsign-key 8ECA009674B652C4B70A63BA529C7373D3D805B2
```

and at the end of `/etc/pacman.conf`:

```ini
[murci]
SigLevel = Required
Server = https://github.com/titoBouzout/murci/releases/download/pacman
```

Then `sudo pacman -Syu murci`, and every `pacman -Syu` updates it.

**To try it** without a release, where there is podman or docker, with the
Linux build as `murci-linux-x86_64.tar.gz`:

```sh
podman run --rm -v "$PWD:/murci:z" -w /murci archlinux:base-devel \
  distribution/pacman/build.sh VERSION murci-linux-x86_64.tar.gz OUT
```

The `PKGBUILD` of each version is a file of its release too: `makepkg -si`
beside it installs that version without the repository.

## `rpm/`: Fedora, Red Hat, openSUSE

`dnf`, `yum` and `zypper` read the same repository. Its index is on GitHub Pages,
since it wants folders and a release has none, and the package it names is a file
of its version's release. A tag does all of it: `build.sh` makes the package,
`../sign.sh` signs it, `index.sh` makes the index, which is signed too.

Pages holds this and `apt/`. A site made there one day has to keep both.

What a user does:

```sh
sudo curl -o /etc/yum.repos.d/murci.repo https://raw.githubusercontent.com/titoBouzout/murci/master/distribution/rpm/murci.repo
sudo dnf install murci
```

or on openSUSE:

```sh
sudo zypper addrepo https://raw.githubusercontent.com/titoBouzout/murci/master/distribution/rpm/murci.repo
sudo zypper install murci
```

It needs a system as new as the one `check.yml` builds on: Red Hat's has to be 10
or later.

## `apt/`: Debian and Ubuntu

A repository of our own, on GitHub Pages, package included. `build.sh` makes the
package, `index.sh` the repository, and `../sign.sh` signs its `Release`.

What a user does:

```sh
sudo curl --create-dirs -o /etc/apt/keyrings/murci.asc https://raw.githubusercontent.com/titoBouzout/murci/master/distribution/murci.asc
sudo curl -o /etc/apt/sources.list.d/murci.sources https://raw.githubusercontent.com/titoBouzout/murci/master/distribution/apt/murci.sources
sudo apt update && sudo apt install murci
```

It needs Ubuntu 22.04, Debian 12 or later.

## `homebrew/`: macOS and Linux

`murci.rb` is the recipe, and a tag puts it in a repository of its own, as
Homebrew wants: `titoBouzout/homebrew-murci`. A Mac builds Murci from source,
which needs no signature of Apple's; Linux takes our build. Once, by hand:

```sh
gh repo create homebrew-murci --public --add-readme
ssh-keygen -t ed25519 -N '' -C murci-releases -f tap-key
gh repo deploy-key add tap-key.pub --repo titoBouzout/homebrew-murci --allow-write
gh secret set HOMEBREW_TAP_KEY --repo titoBouzout/murci --env packages < tap-key
```

What a user does: `brew install titobouzout/murci/murci`.

## `winget/`: Windows

`submit.sh` asks for each version with a pull request to `microsoft/winget-pkgs`,
from a fork it makes, and people there let it in. It needs a classic token with
the scope `public_repo`, made by hand in GitHub's settings:

```sh
gh secret set WINGET_TOKEN --repo titoBouzout/murci --env packages
```

What a user does, once it is let in: `winget install TitoBouzout.Murci`.

## `chocolatey/`: Windows

A tag sends the package, and people there review it. It needs an account on
community.chocolatey.org, and the key its page shows:

```sh
gh secret set CHOCOLATEY_KEY --repo titoBouzout/murci --env packages
```

What a user does, once it is let in: `choco install murci`.

Without its secret, each of these three is left out of a release with a warning.

## `npm/`

Only to hold a name, `murci-editor`, with nothing in it: npm refuses `murci` as
too similar to another package. `npm publish` in the folder publishes it.

## `store/`: Microsoft Store

`msix.ps1` makes the package on Windows, out of a built `murci.exe`. The Store
signs it. Submitting it is by hand.
