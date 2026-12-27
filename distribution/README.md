# Distribution

How Murci gets to people by other ways than a download, a folder for each.

## `pacman/`: Arch Linux

A repository of our own, in the files of the release named `pacman`. Pushing a
`v…` tag does everything: `check.yml` builds, `build.sh` makes the package and
the index, `sign.sh` signs them, and they replace what the release holds. The
nightly is not in it.

What a user does, once:

```sh
curl -O https://raw.githubusercontent.com/titoBouzout/murci/master/distribution/pacman/murci.asc
sudo pacman-key --add murci.asc
sudo pacman-key --lsign-key 52DA29D4D598C174F76D8DA8FA3E12F9C6988E31
```

and at the end of `/etc/pacman.conf`:

```ini
[murci]
SigLevel = Required
Server = https://github.com/titoBouzout/murci/releases/download/pacman
```

Then `sudo pacman -Syu murci`, and every `pacman -Syu` updates it.

**The key** never expires. `murci.asc` is its public half. The secret half is in
the environment `pacman` of the repository on GitHub, as `PACMAN_KEY`, which
only `v…` tags can read:

```sh
gh secret set PACMAN_KEY --env pacman < murci-packages.secret.asc
```

Losing it means every user trusts another one by hand, so keep a copy.

**To try it** without a release, where there is podman or docker, with the
Linux build as `murci-linux-x86_64.tar.gz`:

```sh
podman run --rm -v "$PWD:/murci:z" -w /murci archlinux:base-devel \
  distribution/pacman/build.sh VERSION murci-linux-x86_64.tar.gz OUT
```

The `PKGBUILD` of each version is a file of its release too: `makepkg -si`
beside it installs that version without the repository.

## `store/`: Microsoft Store

`msix.ps1` makes the package on Windows, out of a built `murci.exe`. The Store
signs it. Submitting it is by hand.
