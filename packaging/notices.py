"""Collect notices from the exact Cargo and Fedora sources used for the build."""

import html
import sys
import tomllib
from pathlib import Path
from shutil import copyfile

bundle = Path(sys.argv[1])
source = bundle / "source"
vendor = source / "vendor"
packaging = source / "packaging"
supplements = packaging / "licenses"
licenses = bundle / "licenses"
stdlib = Path("/usr/lib/rustlib/src/rust/library")


def include(original: Path, destination: Path) -> None:
    if not original.stat().st_size:
        raise ValueError(f"Empty license file: {original}")
    destination.parent.mkdir(parents=True, exist_ok=True)
    copyfile(original, destination)


def crate_license(crate: Path, declared: str) -> tuple[str, Path]:
    match crate.name, declared:
        case "libloading-0.8.9" | "libloading-0.9.1", "ISC":
            return "ISC", crate / "LICENSE"
        case "generic-array-0.14.7", "MIT":
            return "MIT", crate / "LICENSE"
        case "openh264-0.9.10" | "openh264-sys2-0.9.10", "BSD-2-Clause":
            return "BSD-2-Clause", supplements / "openh264-rs-0.9.10-BSD-2-Clause.txt"
        case "sk-vpx-sys-0.15.0", "(MIT OR Apache-2.0) AND BSD-3-Clause":
            return "MIT", supplements / "sk-vpx-sys-0.15.0-MIT.txt"
        case _, (
            "MIT"
            | "MIT/Apache-2.0"
            | "MIT OR Apache-2.0"
            | "Apache-2.0 OR MIT"
            | "Unlicense/MIT"
            | "Unlicense OR MIT"
            | "Zlib OR Apache-2.0 OR MIT"
            | "MIT OR Zlib OR Apache-2.0"
            | "0BSD OR MIT OR Apache-2.0"
            | "MIT OR Apache-2.0 OR LGPL-2.1-or-later"
        ):
            if crate.name in ("hex-slice-0.1.4", "mp4ra-rust-0.6.0"):
                return "MIT", supplements / f"{crate.name}-MIT.txt"
            if crate.name == "r-efi-7.2.0":
                return "MIT", crate / "AUTHORS"
            for filename in (
                "LICENSE-MIT",
                "license-mit",
                "LICENSE-MIT.txt",
                "LICENSE-MIT.md",
            ):
                if (crate / filename).is_file():
                    return "MIT", crate / filename
    raise ValueError(f"Review terms and license files for {crate.name}: {declared}")


def crate_table(crates: list[Path], directory: Path) -> str:
    rows = ["| Package | Authors in Cargo.toml | License used |", "| --- | --- | --- |"]
    for crate in crates:
        package = tomllib.loads((crate / "Cargo.toml").read_text())["package"]
        choice, text = crate_license(crate, package["license"])
        notice = directory / crate.name / text.name
        include(text, notice)
        terms = f"[{choice}]({notice.relative_to(bundle)})"
        if crate.name == "sk-vpx-sys-0.15.0":
            terms += " AND [BSD-3-Clause](licenses/libvpx/LICENSE)"
        authors = html.escape(", ".join(package.get("authors", []))) or "See license"
        rows.append(
            f"| [{crate.name}]({package['repository']}) | {authors} | {terms} |"
        )
    return "\n".join(rows) + "\n"


openh264 = vendor / "openh264-sys2-0.9.10/upstream"
libvpx = vendor / "sk-vpx-sys-0.15.0/libvpx"
for filename in ("LICENSE", "VERSION"):
    include(openh264 / filename, licenses / "openh264" / filename)
for filename in ("LICENSE", "AUTHORS", "PATENTS"):
    include(libvpx / filename, licenses / "libvpx" / filename)
include(supplements / "libvpx-1.17.0-COPYRIGHTS", licenses / "libvpx/COPYRIGHTS")
include(supplements / "openh264-1bca6231-COPYRIGHTS", licenses / "openh264/COPYRIGHTS")
msa = (openh264 / "codec/common/inc/msa_macros.h").read_text()
header = msa[: msa.index("*/") + 2]
(licenses / "openh264/msa_macros.txt").write_text(header + "\n")

rust = licenses / "rust"
for filename in ("LICENSE-MIT", "LICENSE-APACHE", "COPYRIGHT"):
    include(Path("/usr/share/licenses/rust") / filename, rust / filename)
for filename in ("COPYING.RUNTIME", "COPYING3"):
    include(
        Path("/usr/share/licenses/libgcc") / filename, licenses / "libgcc" / filename
    )
for filename in (
    "COPYRIGHT-library.html",
    "licenses/Unicode-3.0.txt",
    "licenses/LLVM-exception.txt",
):
    include(Path("/usr/share/doc/rust") / filename, rust / Path(filename).name)
for filename in (
    "compiler-builtins/LICENSE.txt",
    "compiler-builtins/libm/LICENSE.txt",
    "backtrace/LICENSE-MIT",
    "portable-simd/LICENSE-MIT",
    "stdarch/LICENSE-MIT",
):
    include(stdlib / filename, rust / filename)

inventory = Path("/usr/share/licenses/rust-std-static/cargo-vendor.txt")
include(inventory, rust / inventory.name)
rust_crates = [
    stdlib / "vendor" / line.replace(" v", "-")
    for line in inventory.read_text().splitlines()
    if line
]
locked = tomllib.loads((source / "Cargo.lock").read_text())["package"]
crates = [vendor / f"{p['name']}-{p['version']}" for p in locked if "source" in p]
notices = (packaging / "NOTICES.md").read_text() + "\n"
notices += crate_table(crates, licenses / "cargo")
notices += "\n## Rust standard library dependencies\n\n"
notices += crate_table(rust_crates, rust / "crates")
(bundle / "THIRD_PARTY_NOTICES.md").write_text(notices)
