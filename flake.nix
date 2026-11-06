{
  description = "fastspice: a fast headless circuit simulator for LTspice/PSpice netlists";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs }:
    let
      # macOS arm64 is the primary target; the others build but are not validated yet
      # (cross-ISA work is discussed before it starts).
      systems = [
        "aarch64-darwin"
        "x86_64-darwin"
        "aarch64-linux"
        "x86_64-linux"
      ];
      forAll = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      packages = forAll (
        pkgs:
        let
          inherit (pkgs) lib;
          # Sources plus the public test decks/fixtures the check phase reads; no target/
          src = lib.fileset.toSource {
            root = ./.;
            fileset = lib.fileset.unions [
              ./Cargo.toml
              ./Cargo.lock
              ./clippy.toml
              # x86-64 builds target x86-64-v3 (fs-libm refuses x86-64 without FMA)
              ./.cargo
              ./crates
              ./tests
              ./bench
            ];
          };
          fastspice = pkgs.rustPlatform.buildRustPackage {
            pname = "fastspice";
            version = "0.0.0";
            inherit src;
            cargoLock.lockFile = ./Cargo.lock;
            cargoBuildFlags = [
              "-p"
              "fs-cli"
            ];
            cargoTestFlags = [ "--workspace" ];
            meta = {
              description = "Fast headless circuit simulator for LTspice/PSpice netlists";
              license = lib.licenses.mit0;
              mainProgram = "fastspice";
              platforms = systems;
            };
          };
          # The Python package (crates/fs-py, maturin): wheel built for the pinned python3 and
          # installed; the import check loads the extension. The tests (pytest against the CLI)
          # run outside nix.
          fastspice-py = pkgs.python3Packages.buildPythonPackage {
            pname = "fastspice";
            version = "0.0.0";
            pyproject = true;
            inherit src;
            cargoDeps = pkgs.rustPlatform.importCargoLock { lockFile = ./Cargo.lock; };
            buildAndTestSubdir = "crates/fs-py";
            nativeBuildInputs = with pkgs.rustPlatform; [
              cargoSetupHook
              maturinBuildHook
            ];
            pythonImportsCheck = [ "fastspice" ];
            meta = {
              description = "Python binding of fastspice";
              license = lib.licenses.mit0;
              platforms = systems;
            };
          };
        in
        {
          inherit fastspice fastspice-py;
          default = fastspice;
        }
      );

      # The toolchain every CI uses (<remote runner> pins the same nixpkgs).
      devShells = forAll (pkgs: {
        default = pkgs.mkShell {
          packages = with pkgs; [
            cargo
            rustc
            clippy
            rustfmt
            rust-analyzer
            python3
            uv
          ];
        };
      });

      checks = forAll (pkgs: {
        fastspice = self.packages.${pkgs.stdenv.hostPlatform.system}.fastspice;
      });

      formatter = forAll (pkgs: pkgs.nixfmt-rfc-style);
    };
}
