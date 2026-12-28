# Softvideo

WARNING: I DO NOT KNOW WHAT IM DOING

Softvideo is a Rust implementation of Vulkan Video that runs on a CPU. Use it to test H.264 encoding, H.264 decoding and VP9 decoding on Linux without a GPU. The Vulkan loader opens Softvideo as an installable client driver (ICD). No graphics driver or running display server is required.

**Experimental.** Softvideo supports Vulkan 1.3 video and transfer operations. It has no graphics, compute, presentation or window-system support. It has not passed Vulkan conformance testing. Select it per process instead of installing it as your system driver.

## Linux x86-64 download

Open a successful **Linux** run in GitHub Actions and download `softvideo-<version>-linux-x86_64.tar.gz` from **Artifacts**. Extract it and run these commands inside the extracted directory:

```sh
sha256sum --check --quiet SHA256SUMS
VK_DRIVER_FILES="$PWD/softvideo.json" vulkaninfo --summary
```

Keep `softvideo.json` next to `libsoftvideo.so`. The bundle targets Fedora 45 and compatible Linux systems with glibc, libgcc and a recent Vulkan loader. On Fedora, install `vulkan-loader` and `vulkan-tools` for the command above. Add `libvpx` for 10-bit VP9. H.264 and VP9 decoding work out of the box. For [H.264 encoding](#optional-h264-encoder), Softvideo uses an installed OpenH264 package by default.

The `source/` directory contains the code, build scripts and all locked Cargo dependencies, including native codec sources. With the build tools below installed, you can rebuild offline:

```sh
cd source
cargo build --frozen --release
```

`BUILD.txt` records the revision, toolchain and command for reproducing the packaged build with Python 3 and Bash. Each run rebuilds from the extracted archive with an empty Cargo cache, compares the library byte for byte and tests both VP9 backends and the encoder controls before upload.

## Optional H.264 encoder

Install OpenH264 through your package manager. On Fedora 45:

```sh
sudo dnf install openh264
```

Softvideo automatically uses `libopenh264.so.8` (OpenH264 2.6 or 2.7). The driver stays offline. You can skip the installer when using the system package.

### Optional encoder controls

OpenH264 Video Codec provided by Cisco Systems, Inc.

[openh264.py](openh264.py) is a standalone script. You can copy it anywhere. It needs Python 3.10 or later and includes Cisco's binary terms.

```sh
./openh264.py status          # Show the current selection
./openh264.py disable         # Disable encoding and keep any Cisco download
./openh264.py enable system   # Use the package-managed library again
./openh264.py license         # Read Cisco's binary terms
./openh264.py enable cisco    # Install or re-enable Cisco's separate download
```

Review the terms with `./openh264.py license` before choosing Cisco. Only `enable cisco` downloads anything. On Linux x86-64, it downloads OpenH264 2.7.0 directly from Cisco, verifies the decompressed library against [Cisco's SHA-256 checksum](https://ciscobinary.openh264.org/libopenh264-2.7.0-linux64.8.so.signed.sha256.txt) and saves it alongside the terms and your selection in `$XDG_DATA_HOME/softvideo/openh264` (default: `~/.local/share/softvideo/openh264`). Re-enabling reuses a verified copy offline. OpenH264 requires `libstdc++`.

Restart applications after changing the selection. If encoding is disabled or the selected library is unavailable, only the decode profiles appear. Softvideo keeps your choice instead of switching providers. Run `VK_DRIVER_FILES="$PWD/softvideo.json" vulkaninfo --show-video-props` in the extracted directory to check for `H.264 Encode`.

## Build from source on Linux

Use current stable Rust, C and C++ compilers and a recent Vulkan loader. `vulkaninfo` from Vulkan Tools is useful for inspecting the driver. Cargo builds the fallback VP9 decoder from source. The default build loads [OpenH264](#optional-h264-encoder) at runtime.

For example, on Fedora 45:

```sh
sudo dnf install cargo gcc-c++ vulkan-loader vulkan-tools libvpx
```

From the repository root:

```sh
cargo build --locked --release
VK_DRIVER_FILES="$PWD/softvideo-release.json" vulkaninfo --summary
VK_DRIVER_FILES="$PWD/softvideo-release.json" vulkaninfo --show-video-props | grep -E '^(Video Profiles:|H\.264 |VP9 )'
```

Look for `Softvideo (CPU)`. A recent `vulkaninfo` lists 8 decode profiles with bundled libvpx or 9 with high-bit-depth `libvpx.so.12`. Enabling the encoder adds 3 profiles for a total of 11 or 12.

For an offline encoder build, run `cargo build --locked --release --features openh264-source` with the dependencies cached, or use `--frozen` inside the bundle's `source/` directory. This links OpenH264 from source instead of loading a shared library. Encoding stays enabled in this build regardless of `openh264.py` settings. Cisco's binary patent terms exclude source builds. On x86-64, installing NASM before building enables OpenH264 assembly optimizations.

To run a client, replace `vulkaninfo --summary` with its command. The release manifest resolves `./target/release/libsoftvideo.so` relative to the manifest. For a debug build, use `cargo build --locked` and `softvideo.json`. If you override Cargo's target directory, point `library_path` in a copy of the manifest at the resulting library.

## Queue selection

By default, Softvideo exposes one transfer queue family, one decode family and, when OpenH264 is available, one encode family. Each family has one queue. The video queues also handle transfers. Select a family by its queue flags and video codec operations instead of a fixed index.

Some video clients, including existing Pinniped builds, require graphics and compute flags during device selection. For their video-only paths, set `SOFTVIDEO_QUEUES=compat` before starting the process. For example, from a release build in the repository:

```sh
SOFTVIDEO_QUEUES=compat VK_DRIVER_FILES="$PWD/softvideo-release.json" vulkaninfo --show-video-props
```

This mode advertises a graphics/compute/transfer family and a compute/transfer family in place of the transfer family. It cannot run shaders. Leave the variable unset for applications that select video queues directly.

## Video profiles

| Operation | Profile | Picture layout | Vulkan image |
| --- | --- | --- | --- |
| H.264 decode | Baseline | Progressive 4:2:0 | NV12 |
| H.264 decode | Main, High | Progressive or interlaced 4:2:0 | NV12 |
| H.264 decode | High | Progressive or interlaced monochrome | NV12 with neutral chroma |
| H.264 encode | Baseline, Main, High | Progressive 4:2:0 | NV12 |
| VP9 decode | Profile 0 | 8-bit 4:2:0 | NV12 |
| VP9 decode | Profile 2 | 10-bit 4:2:0 | P010 |

With encoding and high-bit-depth system libvpx enabled, these match the H.264 and VP9 profiles reported by RADV on a Radeon RX 7900 XTX. The encoder has fewer references, slices and quality levels. H.265 and AV1 are outside this subset. Vulkan provides a standard VP9 decode extension only.

### H.264

Softvideo decodes with `rust_h264` and encodes with OpenH264. The driver reports Level 5.2 and a maximum of 4096 pixels on each axis. OpenH264 also limits **encode** to 36,864 macroblocks per picture: `ceil(width / 16) × ceil(height / 16) ≤ 36864`. The encoder accepts 4096×2304, 2304×4096 and 3072×3072. A 4096×4096 sequence exceeds that budget and fails at session parameter creation.

For decode, put sequence and picture parameter sets in the session parameters. Supply one picture's Annex B slices per command, in decode order. The decoder handles multiple slices, B pictures, arithmetic coding and macroblock-adaptive frame/field coding. Separate top and bottom fields go into alternating rows of both planes. Custom scaling matrices, redundant pictures, transform bypass and slice groups are unsupported.

For encode, fetch the generated sequence and picture headers with `vkGetEncodedVideoSessionParametersKHR`. The encoder produces one Annex B slice per picture, using context-adaptive variable-length coding, caller-requested keyframes and single-reference predicted pictures. It supports one rate-control layer:

- Variable bitrate (VBR) targets the requested average. This is the default mode.
- Constant bitrate (CBR) requires equal average and maximum rates. OpenH264 adds filler data on undershoot. The encoder keeps every requested picture, so a complex picture can exceed the target.
- With rate control disabled, set the slice's `constantQp` to a quantization parameter within the reported range. OpenH264 2.7 supports 12 to 51. Version 2.6 uses a smaller single-slice buffer, so Softvideo limits it to 36 to 51 for high-detail frames. Switch back to VBR or CBR on an instantaneous decoding refresh (IDR) picture so OpenH264 can initialize the bitrate model.

### VP9

Softvideo prefers the system `libvpx.so.12` for both profiles. It checks the decoder interface at runtime. If the library is missing or incompatible, Softvideo uses the bundled 8-bit decoder from `sk-vpx-sys`. Other major versions of libvpx can coexist with the bundled decoder.

With high-bit-depth system libvpx, both profiles support up to 8192×4352 at Level 6.1. Otherwise, Softvideo exposes Profile 0 up to 4096×4096. Pass one complete frame per decode command, including the uncompressed header. Resume with a keyframe after a decode error.

### Images and submission

Use even-sized, optimally tiled images and transfer the two planes separately. Plane 0 holds luma. Plane 1 holds interleaved chroma pairs, with half the width and height in texels.

| Layout | Format | Bytes per plane 0 / plane 1 texel |
| --- | --- | --- |
| NV12 | `VK_FORMAT_G8_B8R8_2PLANE_420_UNORM` | 1 / 2 |
| P010 | `VK_FORMAT_G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16` | 2 / 4 |

P010 stores each 10-bit sample in the high bits of a 16-bit component. Start each stream with a keyframe. Decode output can share the decoded picture buffer (DPB) image or use a distinct image. The codecs track their own references, so arbitrary rebinding of reference pictures is unsupported.

Softvideo executes ready work on the calling thread, in submission order per queue. A submission can wait for a future timeline semaphore value while other queues make progress. Use a fence or a timeline semaphore to check completion before reusing resources. Each session allocates its own codec workspace and reports zero application-side session memory bindings.

## Development

The tests need a Vulkan loader that supports `VK_LUNARG_direct_driver_loading`. They select Softvideo directly. They run without a GPU, a display server, `vulkaninfo` or a separate client checkout.

```sh
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo test --locked --features openh264-source
SOFTVIDEO_QUEUES=compat cargo test --locked
python3 -B -m unittest discover -s packaging
```

The loader tests cover queue selection, transfer commands, queries, synchronization, profile discovery, session headers, interlaced H.264 output and VP9 decoding and recovery. The encoder unit tests use the active backend or, for decode-only installations, the source-built codec from the test dependencies. The installer tests use Python 3.11 or later and run offline. The VP9 tests check every output sample and row padding in both planes. Without high-bit-depth libvpx, the P010 test checks that profile discovery rejects the request. The H.264 fixtures in `src/decode_h264/` are synthetic 64×64 sequences generated with FFmpeg and libx264. The generation settings and expected samples are in [the decoder tests](src/decode_h264/tests.rs).

The [Khronos Vulkan Conformance Test Suite (CTS) 1.4.7.2](https://github.com/KhronosGroup/VK-GL-CTS/tree/vulkan-cts-1.4.7.2/external/vulkancts) requires a compute queue when it initializes the default device, even for video tests. Use `SOFTVIDEO_QUEUES=compat` for diagnostics only. A run in this mode cannot establish conformance for the default driver.

To build the download from a checkout on Fedora 45, install `rust-src`, `python3`, `tar`, `gzip` and `findutils` alongside the build tools, then run `bash packaging/bundle.sh`. The archive goes into `target/dist/`. Packaging uses Fedora's Rust and GCC notices. Review the license choices and any native subcomponents when updating dependencies.

## License

Softvideo is free software under the [GNU Affero General Public License, version 3 only](LICENSE) (`AGPL-3.0-only`). It comes without warranty.

Dependencies retain their own licenses. Each download includes `THIRD_PARTY_NOTICES.md`, the license texts in `licenses/` and matching sources in `source/`. Keep these together when redistributing the driver.

Keep [openh264.py](openh264.py) with Softvideo. Run `./openh264.py license` to read Cisco's full binary terms. Leave the Cisco binary out of distributions so each user can download it directly. Check the origin and license of system packages with your distributor. Cisco's patent license applies only to its own binary under the stated conditions and uses. It excludes Softvideo's independent `rust_h264` decoder and source-built OpenH264. Review patent licensing for your use and distribution separately from copyright licensing. See [Cisco's FAQ](https://www.openh264.org/faq.html#binary).
