# Package managers

Where Murci is published, where it is going to be, and where not. How each one
that is done works is in `README.md`.

| Package manager | For | State | Notes |
|---|---|---|---|
| **pacman** | Arch Linux, Manjaro | Done | A repository of our own, `pacman/` |
| **dnf**, **yum** | Fedora, Red Hat 10 and later | Done | A repository of our own, `rpm/`. On these systems yum is another name for dnf |
| **zypper** | openSUSE | Not tried | Reads the same repository as dnf |
| **npm** | — | Name held | `murci-editor`, with nothing in it. npm refuses `murci` as too similar to another package |
| **apt** | Ubuntu, Debian, Mint | Next | The most Linux users by far. A repository of our own, with the same key |
| **winget** | Windows, built in | After apt | A manifest sent to Microsoft's repository for each version. An unsigned program may raise warnings |
| **Scoop** | Windows, developers | To do | Easy, and suits a program that is one folder |
| **Chocolatey** | Windows | To consider | People review each version |
| **Microsoft Store** | Windows | Prepared | `store/` makes the package. Submitting it needs an account, and is by hand |
| **Homebrew** | macOS | Waiting | For Mac builds to be published again |
| **AUR** | Arch Linux | Waiting | Closed to new accounts when last looked at, at the end of 2026. The `PKGBUILD` we have would do, as `murci-bin` |
| **Nix** | NixOS, any Linux, macOS | To consider | A recipe sent to nixpkgs, which builds it from source |
| **AppImage** | Any Linux | To consider | One file that runs anywhere, but nothing updates it |
| **Flatpak**, **Snap** | Any Linux | Poor fit | They keep a program apart from the system, and Murci runs the user's git, tools and language servers |
| **crates.io** | Rust developers | Not possible | Murci is built with patched dependencies from `vendor/`, which a crate cannot bring |

## To decide

- **Signing on Windows and macOS.** The key we have is only for Linux package
  managers. Without a paid certificate both systems warn about a program they
  do not know.
