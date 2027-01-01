# Distribution review files

These recipes target the published 1.3.0 release. They are maintained here for
review before any submission to a package index. None of these files by itself
registers a package with an external distribution.

| Target | Contents | Verification |
| --- | --- | --- |
| [WinGet](winget/manifests/x/xuio/FastSpice/1.3.0/) | Portable x64 and arm64 manifests | Validate the folder with WinGet. Compare each nested path and SHA-256 with the published ZIP. |
| [Arch](aur/PKGBUILD) | Static x86-64-v3 and arm64 CLI | Run `makepkg --verifysource` and `makepkg` in a clean Arch build environment. Generate .SRCINFO with `makepkg --printsrcinfo`. |
| [Conda](conda/recipe.yaml) | Native CLI built from source for Linux and Apple silicon | The recipe uses conda-forge compiler variants and bundles dependency notices. Linux x86-64 uses the v3 microarchitecture dependency. |
| [Nixpkgs](nixpkgs/package.nix) | Pinned source and Cargo vendor hashes | Build with `nix-build -E 'with import <nixpkgs> {}; callPackage ./nixpkgs/package.nix {}'`. The test environment disables ANSI color so the help width test counts visible characters. |

The WinGet and Arch recipes use release binaries. Keep the x64 IBIS-AMI
helpers next to the executable. Arch x64 also ships `fastspice-ami.exe` for
Windows models under Wine. Conda and Nixpkgs build the
public source and have the [source build limitations](../../../docs/INSTALL.md#build-from-source).

For a local Apple silicon Conda build from this directory, supply a variant file.

```sh
printf "c_stdlib: [macosx_deployment_target]\nc_stdlib_version: ['11.0']\n" > /tmp/fastspice-variants.yaml
rattler-build build --recipe conda -m /tmp/fastspice-variants.yaml
```

On each update, fetch the exact release, compare published checksums, inspect
the archive layout and repeat the native smoke tests. Coordinate separately
with each upstream maintainer before submission. The Nixpkgs maintainer list
must be filled in by a willing maintainer.
