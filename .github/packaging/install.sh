#!/bin/sh
# Install a pinned CLI release into a user-owned directory. No shell profile changes.
set -eu
version=1.2.0
case "$(uname -s)/$(uname -m)" in
  Linux/x86_64)
    target=x86_64-unknown-linux-musl
    digest=60d5f0ee0999d6bfb60bbb2b03bb0f96164abcf3ac0d27edb74f6fba437826d5 ;;
  Linux/aarch64|Linux/arm64)
    target=aarch64-unknown-linux-musl
    digest=98331b3f88ad6fabb1c47a88e340479818c1708dddc37b353e4566e5efdb17f0 ;;
  Darwin/arm64)
    target=aarch64-apple-darwin
    digest=9a80f7d61b6f2566fdbf7cd136f5be6129937eea635e81c94e5f16af9f8814da ;;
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
tar -xzf "$name.tar.gz"
"./$name/fastspice" --version
# other programs of the release stay beside fastspice
for extra in "$name"/fastspice-*; do
  [ ! -f "$extra" ] || mv -f "$extra" "$dest/"
done
mv -f "$name/fastspice" "$dest/fastspice"
echo "Installed $dest/fastspice"
case ":$PATH:" in
  *":$dest:"*) ;;
  *) echo "Add $dest to PATH or run $dest/fastspice directly." ;;
esac
