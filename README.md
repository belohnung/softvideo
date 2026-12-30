# Softvideo

WARNING: I DO NOT KNOW WHAT IM DOING

Softvideo is an explicit Vulkan layer that adds the video codecs your driver lacks. It decodes H.264 and VP9 on the CPU and can encode H.264 with OpenH264. It runs on Linux, over Mesa lavapipe without a GPU or a display server, or [beside a graphics card's own codecs](#run-with-a-graphics-card).

**Experimental.** Softvideo has not passed Vulkan conformance testing. Nobody has tried it on a real graphics card yet.

## Run with lavapipe

[Download the Linux bundle](#linux-x86-64-download) or [build the release library](#build-from-source-on-linux). On Fedora 45 x86-64, install the Vulkan loader, Mesa lavapipe and `vulkaninfo`:

```sh
sudo dnf install vulkan-loader mesa-vulkan-drivers vulkan-tools
```

Run this from the extracted directory or the repository root:

```sh
VK_DRIVER_FILES=/usr/share/vulkan/icd.d/lvp_icd.x86_64.json \
VK_LAYER_PATH="$PWD/layer" \
VK_INSTANCE_LAYERS=VK_LAYER_SOFTVIDEO_video \
vulkaninfo --show-video-props
```

Look for `llvmpipe` and `Video Profiles`. Expect 8 decode profiles with bundled libvpx or 9 with a high-bit-depth system `libvpx.so.12`. [Enabling H.264 encoding](#optional-h264-encoder) adds 3 profiles.

Replace `vulkaninfo --show-video-props` with your application. `VK_DRIVER_FILES` selects Mesa's lavapipe manifest. Adjust the filename for your distribution. `VK_LAYER_PATH` points to the directory containing the Softvideo layer manifest.

The application must request Vulkan 1.3 or later. Lavapipe before Mesa 26.1 passes through unchanged, as it reports the wrong place for the chroma plane.

## Run with a graphics card

Some drivers come without some codecs. Fedora's Mesa leaves out H.264, for example, but has VP9. Softvideo decides for each device and each codec: what the driver has stays with the driver, and Softvideo fills in the rest.

```sh
VK_LAYER_PATH="$PWD/layer" VK_INSTANCE_LAYERS=VK_LAYER_SOFTVIDEO_video vulkaninfo --show-video-props
```

A device passes through unchanged if its driver has all of these codecs, supports less than Vulkan 1.3, or can't sample and copy linear NV12 images.

The driver's queue families, sessions and images stay as they are. Softvideo's codecs are on one more queue family after them. An application that takes the first family with any video support misses them; it has to look for the codec in `VkQueueFamilyVideoPropertiesKHR`. Name the profiles when you create video images, buffers and query pools. An image can't be for a codec of the driver and one of Softvideo's at once.

The pictures of Softvideo's codecs are in memory that the CPU can write, so shaders on a card read them more slowly than the driver's own.

## Linux x86-64 download

Open a successful **Linux** run in GitHub Actions and download `softvideo-<version>-linux-x86_64.tar.gz` from **Artifacts**. Extract it and verify the files inside the extracted directory:

```sh
sha256sum --check --quiet SHA256SUMS
```

Keep `libsoftvideo.so` in the bundle root and `softvideo.json` in `layer/`. Follow [Run with lavapipe](#run-with-lavapipe) to load it. The bundle targets Fedora 45 and compatible Linux systems with glibc and libgcc. Install `libvpx` for 10-bit VP9 and `openh264` for H.264 encoding.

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

Softvideo automatically uses `libopenh264.so.8` (OpenH264 2.6 or 2.7). The layer stays offline. You can skip the installer when using the system package.

### Optional encoder controls

OpenH264 Video Codec provided by Cisco Systems, Inc.

You can copy [openh264.py](openh264.py) anywhere. It needs Python 3.10 or later and includes Cisco's binary terms.

```sh
./openh264.py status          # Show the current selection
./openh264.py disable         # Disable encoding and keep any Cisco download
./openh264.py enable system   # Use the package-managed library again
./openh264.py license         # Read Cisco's binary terms
./openh264.py enable cisco    # Install or re-enable Cisco's separate download
```

Review the terms with `./openh264.py license` before choosing Cisco. Only `enable cisco` downloads anything. On Linux x86-64, it downloads OpenH264 2.7.0 directly from Cisco, verifies the decompressed library against [Cisco's SHA-256 checksum](https://ciscobinary.openh264.org/libopenh264-2.7.0-linux64.8.so.signed.sha256.txt) and saves it alongside the terms and your selection in `$XDG_DATA_HOME/softvideo/openh264` (default: `~/.local/share/softvideo/openh264`). Re-enabling reuses a verified copy offline. OpenH264 requires `libstdc++`.

Restart applications after changing the selection. If encoding is disabled or the selected library is unavailable, only the decode profiles appear. Softvideo keeps your choice instead of switching providers. Repeat the [lavapipe check](#run-with-lavapipe) and look for `H.264 Encode`.

## Build from source on Linux

Use stable Rust and recent C and C++ compilers. Cargo builds the fallback VP9 decoder from source. The default build loads [OpenH264](#optional-h264-encoder) at runtime.

On Fedora 45, run these commands from the repository root:

```sh
sudo dnf install cargo gcc-c++ vulkan-loader mesa-vulkan-drivers vulkan-tools libvpx
cargo build --locked --release
```

[Run with lavapipe](#run-with-lavapipe) to check the build. In a checkout, `layer/softvideo.json` resolves `../target/release/libsoftvideo.so` relative to the manifest. For a debug build or a custom Cargo target directory, point `library_path` in a copy of the manifest at the resulting library and set `VK_LAYER_PATH` to the copy's directory.

For an offline encoder build, run `cargo build --locked --release --features openh264-source` with the dependencies cached, or use `--frozen` inside the bundle's `source/` directory. This links OpenH264 from source instead of loading a shared library. Encoding stays enabled in this build regardless of `openh264.py` settings. Cisco's binary patent terms exclude source builds. On x86-64, installing NASM before building enables OpenH264 assembly optimizations.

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

Softvideo decodes with `rust_h264` and encodes with OpenH264. The layer reports Level 5.2 and a maximum of 4096 pixels on each axis. OpenH264 also limits **encode** to 36,864 macroblocks per picture: `ceil(width / 16) × ceil(height / 16) ≤ 36864`. The encoder accepts 4096×2304, 2304×4096 and 3072×3072. A 4096×4096 sequence exceeds that budget and fails at session parameter creation.

For decode, put sequence and picture parameter sets in the session parameters. Supply one picture's Annex B slices per command, in decode order. The decoder handles multiple slices, B pictures, arithmetic coding and macroblock-adaptive frame/field coding. Separate top and bottom fields go into alternating rows of both planes. Custom scaling matrices, redundant pictures, transform bypass and slice groups are unsupported.

For encode, fetch the generated sequence and picture headers with `vkGetEncodedVideoSessionParametersKHR`. The encoder produces one Annex B slice per picture, using context-adaptive variable-length coding, caller-requested keyframes and single-reference predicted pictures. It supports one rate-control layer:

- Variable bitrate (VBR) targets the requested average. This is the default mode.
- Constant bitrate (CBR) requires equal average and maximum rates. OpenH264 adds filler data on undershoot. The encoder keeps every requested picture, so a complex picture can exceed the target.
- With rate control disabled, set the slice's `constantQp` to a quantization parameter within the reported range. OpenH264 2.7 supports 12 to 51. Version 2.6 uses a smaller single-slice buffer, so Softvideo limits it to 36 to 51 for high-detail frames. Switch back to VBR or CBR on an instantaneous decoding refresh (IDR) picture so OpenH264 can initialize the bitrate model.

### VP9

Softvideo prefers the system `libvpx.so.12` for both profiles. It checks the decoder interface at runtime. If the library is missing or incompatible, Softvideo uses the bundled 8-bit decoder from `sk-vpx-sys`. Other major versions of libvpx can coexist with the bundled decoder.

With high-bit-depth system libvpx, both profiles support up to 8192×4352 at Level 6.1. Otherwise, Softvideo exposes Profile 0 up to 4096×4096. Pass one complete frame per decode command, including the uncompressed header. Resume with a keyframe after a decode error.

## Images and submission

Use even-sized, optimally tiled images and transfer the two planes separately. Plane 0 holds luma. Plane 1 holds interleaved chroma pairs, with half the width and height in texels.

| Layout | Format | Bytes per plane 0 / plane 1 texel |
| --- | --- | --- |
| NV12 | `VK_FORMAT_G8_B8R8_2PLANE_420_UNORM` | 1 / 2 |
| P010 | `VK_FORMAT_G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16` | 2 / 4 |

P010 stores each 10-bit sample in the high bits of a 16-bit component. Start each stream with a keyframe. Decode output can share the decoded picture buffer (DPB) image or use a distinct image. The codecs track their own references, so arbitrary rebinding of reference pictures is unsupported.

For compute access to NV12, create the image with `MUTABLE_FORMAT | EXTENDED_USAGE` and `STORAGE` usage. Bind plane 0 as `R8_UNORM` and plane 1 as `R8G8_UNORM` with storage view usage. The layer uses linear backing and the driver's per-plane offsets and row pitches. The codecs and shaders share the same memory.

The driver handles graphics, compute, transfers and synchronization. Softvideo adds one queue family with one queue after the driver's families. Over lavapipe:

| Family | Operations |
| --- | --- |
| 0 | Graphics, compute and transfers |
| 1 | Compute, transfers, H.264 and VP9 decode, optional H.264 encode |

Select a queue by its flags and video codec operations. Use separate primary command buffers for uploads, video and compute. Within one command buffer the layer executes video and video queries before the driver's commands, so an upload or shader in that buffer cannot feed the codec. Secondary command buffers support native commands only.

A worker thread runs the codecs and hands the rest to one of the driver's compute queues, preferably one without graphics. If the driver has no queue to spare there, the worker shares the application's. It waits on the CPU and submits only what can run at once. On a shared queue, the application's own submissions wait there too, so that neither blocks the other. Use timeline semaphores between submissions. One queue can wait for a future value while another makes progress. Wait for a fence or timeline semaphore before reusing resources. Each session allocates its own codec workspace and reports zero application-side session memory bindings.

## Development

The codec tests run without Vulkan. The installer tests run offline and need Python 3.11 or later.

```sh
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
python3 -B -m unittest discover -s packaging
```

For the full suite, install `glslc` and the [lavapipe prerequisites](#run-with-lavapipe). The loader tests explicitly enable the layer and load the release library. Some of them need a driver that has VP9 but lacks H.264. A second build of the layer with only VP9 plays that driver. Build both first. To test the source-built encoder, add `--features openh264-source` after `--release` in both commands.

```sh
cargo build --locked --release
cargo build --locked --release --no-default-features --features vp9 --target-dir target/vp9-driver
export VK_DRIVER_FILES=/usr/share/vulkan/icd.d/lvp_icd.x86_64.json
export VK_LAYER_PATH="$PWD/layer:$PWD/src/tests/layer"
cargo test --locked --release -- --include-ignored
```

To run all of them beside that driver, set `VK_INSTANCE_LAYERS=VK_LAYER_SOFTVIDEO_video:VK_LAYER_SOFTVIDEO_vp9_driver`. With `VK_LAYER_SOFTVIDEO_video:VK_LAYER_KHRONOS_validation`, Khronos' validation layer checks what Softvideo asks of the driver. It reports fences that the application waits for while the worker submits them, which Mesa allows.

The resize test submits a decode before the input is ready, releases it from the graphics queue, resizes the decoded NV12 image from 32×24 to 16×12 with a compute shader and checks both output planes.

The loader tests cover queue selection, a driver with codecs of its own, a queue shared with the application, transfer commands, queries, synchronization, profile discovery, session headers, interlaced H.264 output and VP9 decoding and recovery. The encoder unit tests use the active backend or, for decode-only installations, the source-built codec from the test dependencies. The VP9 tests check every output sample and row padding in both planes. Without high-bit-depth libvpx, the P010 test checks that profile discovery rejects the request. The H.264 fixtures in `src/decode_h264/` are synthetic 64×64 sequences generated with FFmpeg and libx264. The generation settings and expected samples are in [the decoder tests](src/decode_h264/tests.rs).

To build the download from a checkout on Fedora 45, install `rust-src`, `python3`, `tar`, `gzip` and `findutils` alongside the build tools, then run `bash packaging/bundle.sh`. The archive goes into `target/dist/`. Packaging uses Fedora's Rust and GCC notices. Review the license choices and any native subcomponents when updating dependencies.

## License

Softvideo is free software under the [GNU Affero General Public License, version 3 only](LICENSE) (`AGPL-3.0-only`). It comes without warranty.

Dependencies retain their own licenses. Each download includes `THIRD_PARTY_NOTICES.md`, the license texts in `licenses/` and matching sources in `source/`. Keep these together when redistributing the layer.

Keep [openh264.py](openh264.py) with Softvideo. Run `./openh264.py license` to read Cisco's full binary terms. Leave the Cisco binary out of distributions so each user can download it directly. Check the origin and license of system packages with your distributor. Cisco's patent license applies only to its own binary under the stated conditions and uses. It excludes Softvideo's independent `rust_h264` decoder and source-built OpenH264. Review patent licensing for your use and distribution separately from copyright licensing. See [Cisco's FAQ](https://www.openh264.org/faq.html#binary).
