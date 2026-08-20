# Third-party licences

This program depends on, and redistributes, code and data belonging to other
people: the crates it links, three dependencies vendored in `vendor/`, the
syntax definitions and colour schemes `build.rs` compiles into the binary, and
an icon font.

Each is listed below with the licence its own authors declared, as an SPDX
identifier linked to that licence's text. **The linked text is the licence.**
Nothing here restates, summarises or qualifies any of it, and where a licence
requires its text to travel with the work, that copy is in this repository at
the path given.

Our own code is covered by [`LICENSE.md`](LICENSE.md).

## Vendored in `vendor/`

Upstream's code with our changes on top; `vendor/PATCH.md` and
`vendor/syntect/FORK.md` say what changed. Each keeps its upstream licence and
copyright.

| crate | declared licence | text in this repository |
| --- | --- | --- |
| `syntect` (fork of upstream master) | [MIT](https://spdx.org/licenses/MIT.html) | [`vendor/syntect/LICENSE.txt`](vendor/syntect/LICENSE.txt) |
| `winit` (patched) | [Apache-2.0](https://spdx.org/licenses/Apache-2.0.html) | [`vendor/winit/LICENSE`](vendor/winit/LICENSE) |
| `egui-winit` (patched) | [MIT](https://spdx.org/licenses/MIT.html) OR [Apache-2.0](https://spdx.org/licenses/Apache-2.0.html) | upstream [`egui`](https://github.com/emilk/egui) |

## Compiled into the binary by `build.rs`

| what | source | declared licence |
| --- | --- | --- |
| syntax definitions and `.tmPreferences` | [sublimehq/Packages](https://github.com/sublimehq/Packages) at `4a63bfb8` | its own terms, verbatim at [`.syntaxes/Packages/LICENSE`](.syntaxes/Packages/LICENSE) |
| third-party syntax definitions | curated by [sharkdp/bat](https://github.com/sharkdp/bat) at `b671e53c` | per definition — 84 licence files, verbatim, under [`.syntaxes/extra-licences/syntaxes/`](.syntaxes/extra-licences/syntaxes) |
| `.tmTheme` colour schemes | same | per scheme — verbatim under [`.syntaxes/extra-licences/themes/`](.syntaxes/extra-licences/themes) |

## Bundled assets

| file | source | declared licence |
| --- | --- | --- |
| `assets/fonts/MaterialSymbolsOutlined-Filled.ttf` | [Google, Material Symbols](https://github.com/google/material-design-icons) | [Apache-2.0](https://spdx.org/licenses/Apache-2.0.html) |

The faces `epaint` ships with, through
[`epaint_default_fonts`](https://crates.io/crates/epaint_default_fonts) —
Ubuntu Light, Hack, Noto Emoji and emoji-icon-font — are declared
`(MIT OR Apache-2.0) AND OFL-1.1 AND Ubuntu-font-1.0`:
[MIT](https://spdx.org/licenses/MIT.html),
[Apache-2.0](https://spdx.org/licenses/Apache-2.0.html),
[OFL-1.1](https://spdx.org/licenses/OFL-1.1.html),
[Ubuntu-font-1.0](https://spdx.org/licenses/Ubuntu-font-1.0.html).

## Crates

472 crates, grouped by the SPDX expression each declares in its own manifest.

### `MIT OR Apache-2.0` — 227

Licence text: [Apache-2.0](https://spdx.org/licenses/Apache-2.0.html) [MIT](https://spdx.org/licenses/MIT.html)

`accesskit 0.24.1`, `accesskit_atspi_common 0.18.1`, `accesskit_consumer 0.35.0`, `accesskit_consumer 0.36.0`, `accesskit_consumer 0.38.0`, `accesskit_macos 0.26.3`, `accesskit_unix 0.21.1`, `accesskit_windows 0.32.1`, `ahash 0.8.12`, `android-activity 0.6.1`, `arboard 3.6.1`, `arraydeque 0.5.1`, `arrayvec 0.7.8`, `as-raw-xcb-connection 1.0.1`, `async-broadcast 0.7.2`, `async-recursion 1.1.1`, `async-trait 0.1.91`, `base64 0.22.1`, `bitflags 1.3.2`, `bitflags 2.13.1`, `bstr 1.13.0`, `bumpalo 3.20.3`, `cc 1.4.0`, `cfg-if 1.0.4`, `cookie 0.18.1`, `cookie_store 0.22.1`, `core-foundation 0.9.4`, `core-foundation-sys 0.8.7`, `core-graphics 0.23.2`, `core-graphics-types 0.1.3`, `crc32fast 1.5.0`, `crossbeam-channel 0.5.16`, `crossbeam-deque 0.8.7`, `crossbeam-epoch 0.9.20`, `crossbeam-utils 0.8.22`, `csscolorparser 0.8.3`, `deranged 0.5.8`, `displaydoc 0.2.7`, `document-features 0.2.12`, `downcast-rs 1.2.1`, `ecolor 0.35.0`, `eframe 0.35.0`, `egui 0.35.0`, `egui-wgpu 0.35.0`, `egui-winit 0.35.0`, `egui_glow 0.35.0`, `either 1.17.0`, `emath 0.35.0`, `enumflags2 0.7.12`, `enumflags2_derive 0.7.12`, `epaint 0.35.0`, `errno 0.3.14`, `euclid 0.22.14`, `fdeflate 0.3.7`, `file-id 0.2.3`, `find-msvc-tools 0.1.9`, `fixedbitset 0.5.7`, `flate2 1.1.9`, `font-types 0.11.3`, `foreign-types 0.5.0`, `foreign-types-macros 0.2.4`, `foreign-types-shared 0.3.1`, `form_urlencoded 1.2.2`, `futures-core 0.3.33`, `futures-io 0.3.33`, `futures-macro 0.3.33`, `futures-task 0.3.33`, `futures-util 0.3.33`, `getrandom 0.2.17`, `getrandom 0.3.4`, `getrandom 0.4.3`, `guillotiere 0.7.0`, `half 2.7.1`, `hashbrown 0.15.5`, `hashbrown 0.16.1`, `hashbrown 0.17.1`, `hashlink 0.10.0`, `hermit-abi 0.5.2`, `hex 0.4.3`, `http 1.5.0`, `httparse 1.10.1`, `idna 1.1.0`, `image 0.25.10`, `itertools 0.14.0`, `itoa 1.0.18`, `jni 0.22.4`, `jni-macros 0.22.4`, `jni-sys 0.3.1`, `jni-sys 0.4.1`, `jni-sys-macros 0.4.1`, `jobserver 0.1.35`, `js-sys 0.3.103`, `libc 0.2.189`, `litrs 1.0.0`, `lock_api 0.4.14`, `log 0.4.33`, `memmap2 0.9.11`, `naga 29.0.4`, `ndk 0.9.0`, `ndk-context 0.1.1`, `ndk-sys 0.6.0+11769913`, `notify-debouncer-full 0.7.0`, `notify-types 2.1.0`, `num-conv 0.2.2`, `num-traits 0.2.19`, `once_cell 1.21.4`, `ordered-stream 0.2.0`, `parking_lot 0.12.5`, `parking_lot_core 0.9.12`, `percent-encoding 2.3.2`, `petgraph 0.8.3`, `piper 0.2.5`, `pkg-config 0.3.33`, `plain 0.2.3`, `png 0.18.1`, `polycool 0.4.0`, `powerfmt 0.2.0`, `proc-macro-crate 3.5.0`, `proc-macro2 1.0.107`, `profiling 1.0.18`, `quick-error 2.0.1`, `quote 1.0.47`, `read-fonts 0.39.2`, `regex-automata 0.4.16`, `regex-syntax 0.8.11`, `renderdoc-sys 1.1.0`, `rustc_version 0.4.1`, `rustls-pki-types 1.15.1`, `rustversion 1.0.23`, `scoped-tls 1.0.1`, `scopeguard 1.2.0`, `semver 1.0.28`, `serde 1.0.229`, `serde_core 1.0.229`, `serde_derive 1.0.229`, `serde_json 1.0.151`, `serde_repr 0.1.21`, `shlex 2.0.1`, `signal-hook-registry 1.4.8`, `simdutf8 0.1.5`, `siphasher 1.0.3`, `skrifa 0.42.1`, `smallvec 1.15.2`, `smol_str 0.2.2`, `stable_deref_trait 1.2.1`, `static_assertions 1.1.0`, `str_indices 0.4.4`, `syn 2.0.119`, `syn 3.0.3`, `tempfile 3.27.0`, `thiserror 1.0.69`, `thiserror 2.0.19`, `thiserror-impl 1.0.69`, `thiserror-impl 2.0.19`, `time 0.3.55`, `time-core 0.1.9`, `time-macros 0.2.32`, `toml_datetime 1.1.1+spec-1.1.0`, `toml_edit 0.25.13+spec-1.1.0`, `toml_parser 1.1.3+spec-1.1.0`, `ttf-parser 0.25.1`, `type-map 0.5.1`, `uncased 0.9.10`, `unicode-segmentation 1.13.3`, `unicode-width 0.2.2`, `ureq 3.3.0`, `ureq-proto 0.6.0`, `url 2.5.8`, `utf8-zero 0.8.1`, `version_check 0.9.5`, `wasm-bindgen 0.2.126`, `wasm-bindgen-futures 0.4.76`, `wasm-bindgen-macro 0.2.126`, `wasm-bindgen-macro-support 0.2.126`, `wasm-bindgen-shared 0.2.126`, `web-sys 0.3.103`, `web-time 1.1.0`, `webbrowser 1.2.2`, `weezl 0.1.12`, `wgpu 29.0.4`, `wgpu-core 29.0.4`, `wgpu-core-deps-windows-linux-android 29.0.4`, `wgpu-hal 29.0.4`, `wgpu-naga-bridge 29.0.4`, `wgpu-types 29.0.4`, `windows 0.56.0`, `windows 0.62.2`, `windows-collections 0.3.2`, `windows-core 0.56.0`, `windows-core 0.62.2`, `windows-future 0.3.2`, `windows-implement 0.56.0`, `windows-implement 0.60.2`, `windows-interface 0.56.0`, `windows-interface 0.59.3`, `windows-link 0.2.1`, `windows-numerics 0.3.1`, `windows-result 0.1.2`, `windows-result 0.4.1`, `windows-strings 0.5.1`, `windows-sys 0.52.0`, `windows-sys 0.59.0`, `windows-sys 0.60.2`, `windows-sys 0.61.2`, `windows-targets 0.52.6`, `windows-targets 0.53.5`, `windows-threading 0.2.1`, `windows_aarch64_gnullvm 0.52.6`, `windows_aarch64_gnullvm 0.53.1`, `windows_aarch64_msvc 0.52.6`, `windows_aarch64_msvc 0.53.1`, `windows_i686_gnu 0.52.6`, `windows_i686_gnu 0.53.1`, `windows_i686_gnullvm 0.52.6`, `windows_i686_gnullvm 0.53.1`, `windows_i686_msvc 0.52.6`, `windows_i686_msvc 0.53.1`, `windows_x86_64_gnu 0.52.6`, `windows_x86_64_gnu 0.53.1`, `windows_x86_64_gnullvm 0.52.6`, `windows_x86_64_gnullvm 0.53.1`, `windows_x86_64_msvc 0.52.6`, `windows_x86_64_msvc 0.53.1`, `wl-clipboard-rs 0.9.3`, `x11rb 0.13.2`, `x11rb-protocol 0.13.2`, `yaml-rust2 0.10.4`

### `MIT` — 103

Licence text: [MIT](https://spdx.org/licenses/MIT.html)

`android-properties 0.2.2`, `bincode 1.3.3`, `block2 0.5.1`, `block2 0.6.2`, `bytes 1.12.1`, `calloop 0.13.0`, `calloop 0.14.4`, `calloop-wayland-source 0.3.0`, `calloop-wayland-source 0.4.1`, `cfg_aliases 0.2.2`, `combine 4.6.7`, `crunchy 0.2.4`, `dispatch 0.2.0`, `dlib 0.5.3`, `endi 1.1.1`, `fax 0.2.7`, `fsevent-sys 4.1.0`, `glutin-winit 0.5.0`, `harfrust 0.7.0`, `kqueue 1.2.0`, `kqueue-sys 1.1.2`, `libm 0.2.16`, `libredox 0.1.18`, `memoffset 0.9.1`, `mio 1.2.2`, `nom 8.0.0`, `objc-sys 0.3.5`, `objc2 0.5.2`, `objc2 0.6.4`, `objc2-app-kit 0.2.2`, `objc2-cloud-kit 0.2.2`, `objc2-contacts 0.2.2`, `objc2-core-data 0.2.2`, `objc2-core-image 0.2.2`, `objc2-core-location 0.2.2`, `objc2-encode 4.1.0`, `objc2-foundation 0.2.2`, `objc2-foundation 0.3.2`, `objc2-link-presentation 0.2.2`, `objc2-metal 0.2.2`, `objc2-quartz-core 0.2.2`, `objc2-symbols 0.2.2`, `objc2-ui-kit 0.2.2`, `objc2-uniform-type-identifiers 0.2.2`, `objc2-user-notifications 0.2.2`, `onig 6.5.3`, `onig_sys 69.9.3`, `orbclient 0.3.55`, `os_pipe 1.2.3`, `phf 0.13.1`, `phf_generator 0.13.1`, `phf_macros 0.13.1`, `phf_shared 0.13.1`, `plist 1.10.0`, `quick-xml 0.41.0`, `redox_syscall 0.4.1`, `redox_syscall 0.5.18`, `redox_syscall 0.9.1`, `rfd 0.17.2`, `ropey 1.6.1`, `sctk-adwaita 0.10.1`, `simd-adler32 0.3.10`, `slab 0.4.12`, `smithay-client-toolkit 0.19.2`, `smithay-client-toolkit 0.20.0`, `smithay-clipboard 0.7.3`, `strict-num 0.1.1`, `synstructure 0.13.2`, `syntect 5.3.0`, `tiff 0.11.3`, `tracing 0.1.44`, `tracing-attributes 0.1.31`, `tracing-core 0.1.36`, `trash 5.2.6`, `tree_magic_mini 3.2.2`, `uds_windows 1.2.1`, `urlencoding 2.1.3`, `wayland-backend 0.3.16`, `wayland-client 0.31.15`, `wayland-csd-frame 0.3.0`, `wayland-cursor 0.31.14`, `wayland-protocols 0.32.13`, `wayland-protocols-experimental 20250721.0.1`, `wayland-protocols-misc 0.3.12`, `wayland-protocols-plasma 0.3.12`, `wayland-protocols-wlr 0.3.12`, `wayland-scanner 0.31.11`, `wayland-sys 0.31.11`, `winnow 1.0.4`, `x11-dl 2.21.0`, `xcursor 0.3.11`, `xkbcommon-dl 0.4.2`, `xml-rs 0.8.28`, `zbus 5.18.0`, `zbus-lockstep 0.5.2`, `zbus-lockstep-macros 0.5.2`, `zbus_macros 5.18.0`, `zbus_names 4.3.4`, `zbus_xml 5.2.1`, `zmij 1.0.23`, `zvariant 5.13.1`, `zvariant_derive 5.13.1`, `zvariant_utils 3.5.0`

### `Apache-2.0 OR MIT` — 46

Licence text: [Apache-2.0](https://spdx.org/licenses/Apache-2.0.html) [MIT](https://spdx.org/licenses/MIT.html)

`async-channel 2.5.0`, `async-executor 1.14.0`, `async-io 2.6.0`, `async-lock 3.4.2`, `async-process 2.5.0`, `async-signal 0.2.14`, `async-task 4.7.1`, `atomic-waker 1.1.2`, `atspi 0.29.0`, `atspi-common 0.13.0`, `atspi-proxies 0.13.0`, `autocfg 1.5.1`, `bit-set 0.9.1`, `bit-vec 0.9.1`, `blocking 1.6.2`, `color 0.3.3`, `concurrent-queue 2.5.0`, `equivalent 1.0.2`, `event-listener 5.4.2`, `event-listener-strategy 0.5.4`, `fastrand 2.5.0`, `fearless_simd 0.4.1`, `futures-lite 2.6.1`, `glifo 0.1.1`, `idna_adapter 1.2.2`, `indexmap 2.14.0`, `kurbo 0.13.1`, `linebender_resource_handle 0.1.1`, `nohash-hasher 0.2.0`, `parking 2.2.1`, `peniko 0.6.1`, `pin-project 1.1.13`, `pin-project-internal 1.1.13`, `pin-project-lite 0.2.17`, `polling 3.11.0`, `pollster 0.4.0`, `portable-atomic 1.14.0`, `portable-atomic-util 0.2.7`, `rustc-hash 1.1.0`, `rustc-hash 2.1.3`, `simd_cesu8 1.2.0`, `utf8_iter 1.0.4`, `uuid 1.24.0`, `vello_common 0.0.9`, `vello_cpu 0.0.9`, `zeroize 1.9.0`

### `Unicode-3.0` — 18

Licence text: [Unicode-3.0](https://spdx.org/licenses/Unicode-3.0.html)

`icu_collections 2.2.0`, `icu_locale_core 2.2.0`, `icu_normalizer 2.2.0`, `icu_normalizer_data 2.2.0`, `icu_properties 2.2.0`, `icu_properties_data 2.2.0`, `icu_provider 2.2.0`, `litemap 0.8.2`, `potential_utf 0.1.5`, `tinystr 0.8.3`, `writeable 0.6.3`, `yoke 0.8.3`, `yoke-derive 0.8.2`, `zerofrom 0.1.8`, `zerofrom-derive 0.1.7`, `zerotrie 0.2.4`, `zerovec 0.11.6`, `zerovec-derive 0.11.3`

### `Apache-2.0` — 14

Licence text: [Apache-2.0](https://spdx.org/licenses/Apache-2.0.html)

`ab_glyph 0.2.32`, `ab_glyph_rasterizer 0.1.10`, `accesskit_winit 0.32.2`, `codespan-reporting 0.13.1`, `gethostname 1.1.0`, `gl_generator 0.14.0`, `glutin 0.32.3`, `glutin_egl_sys 0.7.1`, `glutin_glx_sys 0.6.1`, `glutin_wgl_sys 0.6.1`, `khronos_api 3.1.0`, `owned_ttf_parser 0.25.1`, `unicode-general-category 1.1.0`, `winit 0.30.13`

### `Unlicense OR MIT` — 8

Licence text: [MIT](https://spdx.org/licenses/MIT.html) [Unlicense](https://spdx.org/licenses/Unlicense.html)

`aho-corasick 1.1.4`, `byteorder-lite 0.1.0`, `globset 0.4.19`, `ignore 0.4.31`, `memchr 2.8.3`, `same-file 1.0.6`, `walkdir 2.5.0`, `winapi-util 0.1.11`

### `Zlib OR Apache-2.0 OR MIT` — 8

Licence text: [Apache-2.0](https://spdx.org/licenses/Apache-2.0.html) [MIT](https://spdx.org/licenses/MIT.html) [Zlib](https://spdx.org/licenses/Zlib.html)

`bytemuck 1.25.2`, `bytemuck_derive 1.11.0`, `dispatch2 0.3.1`, `objc2-app-kit 0.3.2`, `objc2-core-foundation 0.3.2`, `objc2-core-graphics 0.3.2`, `objc2-io-surface 0.3.2`, `objc2-ui-kit 0.3.2`

### `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` — 7

Licence text: [Apache-2.0](https://spdx.org/licenses/Apache-2.0.html) [LLVM-exception](https://spdx.org/licenses/LLVM-exception.html) [MIT](https://spdx.org/licenses/MIT.html)

`linux-raw-sys 0.12.1`, `linux-raw-sys 0.4.15`, `rustix 0.38.44`, `rustix 1.1.4`, `wasi 0.11.1+wasi-snapshot-preview1`, `wasip2 1.0.4+wasi-0.2.12`, `wit-bindgen 0.57.1`

### `MIT OR Apache-2.0 OR Zlib` — 6

Licence text: [Apache-2.0](https://spdx.org/licenses/Apache-2.0.html) [MIT](https://spdx.org/licenses/MIT.html) [Zlib](https://spdx.org/licenses/Zlib.html)

`cursor-icon 1.2.0`, `glow 0.17.0`, `raw-window-handle 0.6.2`, `xkeysym 0.2.1`, `zune-core 0.5.1`, `zune-jpeg 0.5.15`

### `ISC` — 5

Licence text: [ISC](https://spdx.org/licenses/ISC.html)

`inotify 0.11.4`, `inotify-sys 0.1.8`, `libloading 0.8.9`, `rustls-webpki 0.103.13`, `untrusted 0.9.0`

### `BSD-3-Clause` — 3

Licence text: [BSD-3-Clause](https://spdx.org/licenses/BSD-3-Clause.html)

`subtle 2.6.1`, `tiny-skia 0.11.4`, `tiny-skia-path 0.11.4`

### `Zlib` — 3

Licence text: [Zlib](https://spdx.org/licenses/Zlib.html)

`foldhash 0.1.5`, `foldhash 0.2.0`, `slotmap 1.1.1`

### `BSD-2-Clause OR Apache-2.0 OR MIT` — 2

Licence text: [Apache-2.0](https://spdx.org/licenses/Apache-2.0.html) [BSD-2-Clause](https://spdx.org/licenses/BSD-2-Clause.html) [MIT](https://spdx.org/licenses/MIT.html)

`zerocopy 0.8.55`, `zerocopy-derive 0.8.55`

### `BSD-3-Clause OR Apache-2.0` — 2

Licence text: [Apache-2.0](https://spdx.org/licenses/Apache-2.0.html) [BSD-3-Clause](https://spdx.org/licenses/BSD-3-Clause.html)

`moxcms 0.8.1`, `pxfm 0.1.30`

### `BSD-3-Clause OR MIT OR Apache-2.0` — 2

Licence text: [Apache-2.0](https://spdx.org/licenses/Apache-2.0.html) [BSD-3-Clause](https://spdx.org/licenses/BSD-3-Clause.html) [MIT](https://spdx.org/licenses/MIT.html)

`num_enum 0.7.6`, `num_enum_derive 0.7.6`

### `BSL-1.0` — 2

Licence text: [BSL-1.0](https://spdx.org/licenses/BSL-1.0.html)

`clipboard-win 5.4.1`, `error-code 3.3.2`

### `CC0-1.0` — 2

Licence text: [CC0-1.0](https://spdx.org/licenses/CC0-1.0.html)

`hexf-parse 0.2.1`, `notify 8.2.0`

### `MIT OR Apache-2.0 OR LGPL-2.1-or-later` — 2

Licence text: [Apache-2.0](https://spdx.org/licenses/Apache-2.0.html) [LGPL-2.1-or-later](https://spdx.org/licenses/LGPL-2.1-or-later.html) [MIT](https://spdx.org/licenses/MIT.html)

`r-efi 5.3.0`, `r-efi 6.0.0`

### `(MIT OR Apache-2.0) AND OFL-1.1 AND Ubuntu-font-1.0` — 1

Licence text: [Apache-2.0](https://spdx.org/licenses/Apache-2.0.html) [MIT](https://spdx.org/licenses/MIT.html) [OFL-1.1](https://spdx.org/licenses/OFL-1.1.html) [Ubuntu-font-1.0](https://spdx.org/licenses/Ubuntu-font-1.0.html)

`epaint_default_fonts 0.35.0`

### `(MIT OR Apache-2.0) AND Unicode-3.0` — 1

Licence text: [Apache-2.0](https://spdx.org/licenses/Apache-2.0.html) [MIT](https://spdx.org/licenses/MIT.html) [Unicode-3.0](https://spdx.org/licenses/Unicode-3.0.html)

`unicode-ident 1.0.24`

### `0BSD OR MIT OR Apache-2.0` — 1

Licence text: [0BSD](https://spdx.org/licenses/0BSD.html) [Apache-2.0](https://spdx.org/licenses/Apache-2.0.html) [MIT](https://spdx.org/licenses/MIT.html)

`adler2 2.0.1`

### `Apache-2.0  OR  MIT` — 1

Licence text: [Apache-2.0](https://spdx.org/licenses/Apache-2.0.html) [MIT](https://spdx.org/licenses/MIT.html)

`fnv 1.0.7`

### `Apache-2.0 AND ISC` — 1

Licence text: [Apache-2.0](https://spdx.org/licenses/Apache-2.0.html) [ISC](https://spdx.org/licenses/ISC.html)

`ring 0.17.14`

### `Apache-2.0 AND MIT` — 1

Licence text: [Apache-2.0](https://spdx.org/licenses/Apache-2.0.html) [MIT](https://spdx.org/licenses/MIT.html)

`dpi 0.1.2`

### `Apache-2.0 OR GPL-2.0-only` — 1

Licence text: [Apache-2.0](https://spdx.org/licenses/Apache-2.0.html) [GPL-2.0-only](https://spdx.org/licenses/GPL-2.0-only.html)

`self_cell 1.3.0`

### `Apache-2.0 OR ISC OR MIT` — 1

Licence text: [Apache-2.0](https://spdx.org/licenses/Apache-2.0.html) [ISC](https://spdx.org/licenses/ISC.html) [MIT](https://spdx.org/licenses/MIT.html)

`rustls 0.23.43`

### `BSD-2-Clause` — 1

Licence text: [BSD-2-Clause](https://spdx.org/licenses/BSD-2-Clause.html)

`arrayref 0.3.9`

### `CDLA-Permissive-2.0` — 1

Licence text: [CDLA-Permissive-2.0](https://spdx.org/licenses/CDLA-Permissive-2.0.html)

`webpki-roots 1.0.9`

### `MIT  OR  Apache-2.0` — 1

Licence text: [Apache-2.0](https://spdx.org/licenses/Apache-2.0.html) [MIT](https://spdx.org/licenses/MIT.html)

`cgl 0.3.2`

### `MIT OR Zlib OR Apache-2.0` — 1

Licence text: [Apache-2.0](https://spdx.org/licenses/Apache-2.0.html) [MIT](https://spdx.org/licenses/MIT.html) [Zlib](https://spdx.org/licenses/Zlib.html)

`miniz_oxide 0.8.9`

