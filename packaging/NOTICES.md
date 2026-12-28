# Third-party notices

Softvideo is distributed under [AGPL-3.0-only](LICENSE). The following components retain their own licenses. Keep these notices, `licenses/` and the matching `source/` directory with the layer when sharing the bundle.

## Optional Cisco download

OpenH264 Video Codec provided by Cisco Systems, Inc.

The default encoder comes from your system package manager. The optional [openh264.py](openh264.py) script includes Cisco's complete binary license and patent conditions. Run `./openh264.py license` to read them. Only `./openh264.py enable cisco` downloads the encoder directly from Cisco to the user's device.

Keep the script with the layer and leave the downloaded module out of any redistribution. Cisco's patent terms concern its own binary and eligible uses. The `rust_h264` decoder and builds using `openh264-source` are separate.

## Native codec sources

- **OpenH264 2.7.0**, Copyright (c) 2013, Cisco Systems. All rights reserved. The archive includes [Cisco's source](https://github.com/cisco/openh264/tree/1bca62311e447fd9c39fc93de2c4b96cd5ce971c) for tests and the optional `openh264-source` build. The packaged layer uses the Rust bindings to load the system library by default or the separate download when selected. The package distributor supplies terms for system OpenH264. See [BSD-2-Clause](licenses/openh264/LICENSE), [file credits](licenses/openh264/COPYRIGHTS) and [Loongson's MSA header notice](licenses/openh264/msa_macros.txt).
- **libvpx 1.17.0**, Copyright (c) 2010, The WebM Project authors. All rights reserved. `sk-vpx-sys` includes the [VP9 decoder subset](source/vendor/sk-vpx-sys-0.15.0/VENDOR.md) as a fallback. See [BSD-3-Clause](licenses/libvpx/LICENSE), [Google's additional patent grant](licenses/libvpx/PATENTS), [authors](licenses/libvpx/AUTHORS) and [file credits](licenses/libvpx/COPYRIGHTS). The Google headers under `vpx_util` refer to `COPYING`; this release supplies the BSD terms in `LICENSE`.

## Supplemental license texts

The file credits above reproduce the copyright notices from the bundled native sources. The published crates below omit standalone license files. The copies in `source/packaging/licenses/` come from:

- `hex-slice 0.1.4`: Ceri Storey's copyright and the MIT text from `debian/copyright` in [Debian's 0.1.4-1 source package](https://deb.debian.org/debian/pool/main/r/rust-hex-slice/rust-hex-slice_0.1.4-1.debian.tar.xz), with Debian packaging fields removed.
- `mp4ra-rust 0.6.0`: [David Holroyd's workspace MIT license](https://github.com/dholroyd/mp4ra-rust/blob/3fc2d3a508b7867f3aa981ca902b24260fb0223f/LICENSE-MIT).
- `sk-vpx-sys 0.15.0`: [Argon Inc's workspace MIT license](https://github.com/argon-chat/skathi/blob/0db0a548d7189a494947d8b34e9daae738682746/LICENSE-MIT) for the wrapper. The libvpx terms also apply to the bundled decoder.
- `openh264-sys2` and `openh264 0.9.10`: Ralf Biedert's wrapper attribution from the [upstream README](source/vendor/openh264-0.9.10/README.md#license) and the [BSD-2-Clause terms](https://opensource.org/licenses/BSD-2-Clause) it links to. Softvideo uses `openh264` in tests only.

## Runtime and build environment

The binary includes code from the Rust standard library. See [Rust's copyright inventory](licenses/rust/COPYRIGHT-library.html), [MIT](licenses/rust/LICENSE-MIT), [Apache-2.0](licenses/rust/LICENSE-APACHE), [Unicode](licenses/rust/Unicode-3.0.txt), [LLVM exception](licenses/rust/LLVM-exception.txt) and the additional notices under `licenses/rust/`. The Rust dependency list below follows Fedora's `rust-std-static` inventory. `BUILD.txt` identifies the packages used.

The host supplies glibc, libgcc, the Vulkan loader, Mesa lavapipe and optional system libvpx. OpenH264 also requires libstdc++. The [GCC runtime license](licenses/libgcc/COPYING3) and [runtime exception](licenses/libgcc/COPYING.RUNTIME) are included for reference.

## Cargo dependencies

This includes build, test and other target dependencies shipped in `source/vendor/`. The linked license is the option used for this distribution. Original license choices, authorship and per-file notices remain in the sources.
