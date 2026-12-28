#!/bin/sh
# Install a pinned CLI release into a user-owned directory. No shell profile changes.
set -eu
version=1.1.0
case "$(uname -s)/$(uname -m)" in
  Linux/x86_64)
    target=x86_64-unknown-linux-musl
    digest=f0402229be9b9dd6364c6258ec73e939ea845a6124b51787429437c6405cf2ed ;;
  Linux/aarch64|Linux/arm64)
    target=aarch64-unknown-linux-musl
    digest=5f7295b573e515a00a88248ea53d12fb5c23bb6dac1ac27b6beb1291cdc30e0c ;;
  Darwin/arm64)
    target=aarch64-apple-darwin
    digest=9c06c449a01f1d3ba26622328599c68901bf0c0f74de72de9c52a328214e7eca ;;
  *) echo "FastSpice requires Linux x86-64-v3, Linux arm64 or macOS arm64." >&2; exit 2 ;;
esac
dest=${FASTSPICE_BIN_DIR:-"$HOME/.local/bin"}
case "$dest" in
  /*) ;;
  *) echo "FASTSPICE_BIN_DIR must be an absolute path." >&2; exit 2 ;;
esac
mkdir -p "$dest"
if [ -L "$dest/fastspice" ] || [ -d "$dest/fastspice" ]; then
  echo "Refusing to replace a symlink or directory at $dest/fastspice" >&2
  exit 1
fi
work=$(mktemp -d "$dest/.fastspice.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
trap 'exit 1' HUP INT TERM
cd "$work"
name="fastspice-$version-$target"
curl --fail --silent --show-error --location --retry 3 -o "$name.tar.gz" \
  "https://github.com/xuio/fastspice/releases/download/v$version/$name.tar.gz"
if command -v sha256sum >/dev/null 2>&1; then
  echo "$digest  $name.tar.gz" | sha256sum -c -
else
  echo "$digest  $name.tar.gz" | shasum -a 256 -c -
fi
tar -xzf "$name.tar.gz" "$name/fastspice"
"./$name/fastspice" --version
mv -f "$name/fastspice" "$dest/fastspice"
echo "Installed $dest/fastspice"
case ":$PATH:" in
  *":$dest:"*) ;;
  *) echo "Add $dest to PATH or run $dest/fastspice directly." ;;
esac
