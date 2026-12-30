# Release packaging

Run from a clean **public** FastSpice checkout matching the release. Use Python 3.11+
with `python -m pip install wheel twine tomlkit`. Run `cargo fetch --locked` and
`python .github/packaging/notices.py` first. The notices include the workspace dependency
inventory, license texts found in the Cargo cache and device model notices.

## Python wheels

Download the matching release wheels into a clean directory and verify their SHA-256
digests against the release. For example, from the public repo with the GitHub CLI,

```sh
gh release download v1.2.0 -p '*.whl' -p SHA256SUMS -D out/release
(cd out/release && grep '\.whl$' SHA256SUMS | sed 's|wheels/||' | shasum -a 256 -c -)
python .github/packaging/wheels.py out/release/*.whl
python -m twine check --strict out/pypi/*.whl
```

The script adds project URLs, keywords and notices to the wheel metadata. It leaves
the native module and Python files intact. Test the repacked wheel in a fresh environment
with `python examples/circuit-regression-testing/check.py`. Publish the checked files with
`python -m twine upload out/pypi/*.whl` using PyPI publisher credentials.

## WebAssembly

Use Node 24+, Rust with the wasm32-wasip1 and wasm32-wasip1-threads targets, and
Binaryen. Keep the package and playground dependency versions in sync with the release.

```sh
cd web
npm ci
bash scripts/build-wasm.sh
npm run build
npm run typecheck
npm test
cd packages/fastspice
cp ../../../out/THIRD_PARTY_LICENSES.txt dist/
npm pack --pack-destination ../../../out
```

Install the resulting tarball into a separate app and check a known measurement.

The published package and the playground carry the compiled engine of the release. It also has coils
on a magnetic core with hysteresis, the memory interface test `ddr` and the eye of a data link `link`; an engine
built here refuses all three by name. To use that engine,
run `bash scripts/release-engine.sh` instead of `bash scripts/build-wasm.sh`.

## Rust CLI

```sh
python .github/packaging/crates.py
cd out/crates-io
cargo package --locked --workspace --allow-dirty
target/debug/fastspice --version
```

Use a fresh staging directory each time. This creates a separate workspace of
`fastspice-*` dependencies and the `fastspice` CLI, pinned to the same version.
The original checkout retains its private Cargo publication setting. The staged
workspace is ignored by Git, hence `--allow-dirty`. The staged build embeds a
distribution-specific source identity for worker compatibility. Use matching
registry builds with each other. Restage after any source change.

Review `publish-order.txt` and the package contents under `target/package`. A crates.io
publisher with a verified email can run `cargo publish --locked --workspace --allow-dirty`
in the staging directory. If a partial upload stops, check which versions were
published and resume with the remaining packages in dependency order using
`cargo publish --locked --allow-dirty -p PACKAGE`. Use the same staged files.

## Installer and GitHub Action

On each release, update the version and digests in [install.sh](install.sh)
and in [release-engine.sh](../../web/scripts/release-engine.sh) (npm tarball; Pages builds with it),
and check the pinned links in the installation guide and README. The [action](action.sh) uses the same installer. Test with an empty input
(install only), a single file and a directory of independent decks.

## Scoped npm releases

Download the GitHub release `.tgz` and its matching `.tgz.sha256` into a fresh
directory. Run `python3.12 .github/packaging/browser.py path/to/fastspice-VERSION.tgz`.
This verifies the digest, preserves the compiled files, adds the license and
updates the package identity to `@fastspice/browser`. Run `npm pack` in the
generated `npm/package` directory. Smoke-test the resulting tarball in a fresh
project before staging it with `npm stage publish ./TARBALL.tgz --access public`.
Review the stage and approve with two-factor authentication before advertising
a registry release. Preserve the unscoped GitHub tarball for existing users.

[Distribution review files](distributions/) cover WinGet, Conda, Arch Linux and Nixpkgs.
