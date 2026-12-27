# Murci as Fedora and its relatives install it: the build every release has, put
# where the system keeps programs. `build.sh` says the version.
%global debug_package %{nil}
%global __os_install_post %{nil}
%global _build_id_links none
%global _binary_payload w19.zstdio

Name: murci
Version: %{version}
Release: 1
Summary: Native code editor with Sublime syntax highlighting and language servers
License: GPL-3.0-or-later
URL: https://murci.quack.uy
Packager: Tito Bouzout <tito.bouzout@gmail.com>
Source0: murci-linux-x86_64.tar.gz
ExclusiveArch: x86_64

# Loaded while it runs, so nothing in the binary names them. By library, which
# is the same on every system, and not by package.
Requires: libEGL.so.1()(64bit)
Requires: libGL.so.1()(64bit)
Requires: libX11.so.6()(64bit)
Requires: libX11-xcb.so.1()(64bit)
Requires: libXcursor.so.1()(64bit)
Requires: libXi.so.6()(64bit)
Requires: libfontconfig.so.1()(64bit)
Requires: libwayland-client.so.0()(64bit)
Requires: libwayland-egl.so.1()(64bit)
Requires: libxkbcommon.so.0()(64bit)
Requires: libxkbcommon-x11.so.0()(64bit)
Requires: hicolor-icon-theme
Recommends: git
Recommends: polkit
Recommends: xdg-desktop-portal

%description
Murci is a native code editor: Sublime syntax highlighting, language servers,
several carets, git and find in files.

%prep
%setup -q -n murci

%install
install -Dm755 murci %{buildroot}/usr/bin/murci
install -Dm644 murci.desktop %{buildroot}/usr/share/applications/murci.desktop
install -Dm644 murci.svg %{buildroot}/usr/share/icons/hicolor/scalable/apps/murci.svg
install -Dm644 -t %{buildroot}/usr/share/doc/murci README.md
install -Dm644 -t %{buildroot}/usr/share/licenses/murci COPYING LICENSE.md THIRD-PARTY.md

%files
/usr/bin/murci
/usr/share/applications/murci.desktop
/usr/share/icons/hicolor/scalable/apps/murci.svg
%dir /usr/share/doc/murci
%doc /usr/share/doc/murci/README.md
%dir /usr/share/licenses/murci
%license /usr/share/licenses/murci/*
