#!/bin/sh
# Install a pinned CLI release into a user-owned directory. No shell profile changes.
set -eu
version=1.0.5
case "$(uname -s)/$(uname -m)" in
  Linux/x86_64)
    target=x86_64-unknown-linux-musl
    digest=5556d7383a6d73eb149c32eeb551601baeb3f92c9d624ee85a64164eaa5d32fe ;;
  Linux/aarch64|Linux/arm64)
    target=aarch64-unknown-linux-musl
    digest=91d7dbc4603bb0fb4a38eb1a61fd0c3de34e06a893fa42b7a9a7d8890985b76c ;;
  Darwin/arm64)
    target=aarch64-apple-darwin
    digest=8466a37ab5354002229abe4d63783786ff9bce69406a807d3610a0ad1c8f319d ;;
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
