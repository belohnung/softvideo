#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

version=$(python3 -c 'import tomllib; print(tomllib.load(open("Cargo.toml", "rb"))["package"]["version"])')
name="softvideo-$version-linux-x86_64"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
bundle="$work/$name"
mkdir -p "$bundle/source/.cargo" "$bundle/source/packaging" "$bundle/layer" target/dist
sed 's|\.\./target/release/libsoftvideo\.so|../libsoftvideo.so|' layer/softvideo.json > "$bundle/layer/softvideo.json"
cp -r .github .gitignore Cargo.toml Cargo.lock README.md \
    LICENSE openh264.py layer src "$bundle/source/"
cp -r packaging/{*.py,*.sh,NOTICES.md,licenses} "$bundle/source/packaging/"
cp LICENSE openh264.py "$bundle/"
sed 's|(src/|(source/src/|g' README.md > "$bundle/README.md"

(
    cd "$bundle/source"
    cargo vendor --locked --versioned-dirs vendor > .cargo/config.toml
    export CARGO_HOME="$work/cargo-home" CARGO_TARGET_DIR="$work/target"
    source packaging/build-env.sh
    cargo build --frozen --release
)
cp "$work/target/release/libsoftvideo.so" "$bundle/"
python3 packaging/notices.py "$bundle"
{
    echo "Softvideo $version (AGPL-3.0-only)"
    echo "Revision: ${GITHUB_SHA:-local working tree}"
    echo 'Rebuild: cd source && source packaging/build-env.sh && cargo build --frozen --release'
    rustc -Vv
    rpm -q fedora-release-common rust rust-src rust-std-static cargo gcc gcc-c++ binutils glibc.x86_64 libgcc.x86_64 libstdc++.x86_64
} > "$bundle/BUILD.txt"

(
    cd "$bundle"
    find . -type f -print0 | LC_ALL=C sort -z | xargs -0 sha256sum > "$work/SHA256SUMS"
    mv "$work/SHA256SUMS" .
)
tar --sort=name --owner=0 --group=0 --numeric-owner --mtime=@0 -C "$work" -czf "target/dist/$name.tar.gz" "$name"
sha256sum "target/dist/$name.tar.gz"
