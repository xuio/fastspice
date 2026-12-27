{
  lib,
  rustPlatform,
  fetchFromGitHub,
  stdenv,
  testers,
}:
rustPlatform.buildRustPackage (finalAttrs: {
  pname = "fastspice";
  version = "1.0.5";

  src = fetchFromGitHub {
    owner = "xuio";
    repo = "fastspice";
    tag = "v${finalAttrs.version}";
    hash = "sha256-EVGrI+8LoBdwcPPpP9Zccsutb2rgGeKcHEubSYYEo+k=";
  };

  cargoHash = "sha256-wMDpljt+hSYQXnHQepCHDfkz48Njh/riHduf8A7q+kY=";
  # Nix supplies a terminal. Exclude ANSI control bytes from help width checks.
  preCheck = "export NO_COLOR=1";
  cargoBuildFlags = [ "-p" "fs-cli" ];
  cargoTestFlags = [ "-p" "fs-cli" "--lib" ];
  env = lib.optionalAttrs stdenv.hostPlatform.isx86_64 {
    RUSTFLAGS = "-C target-cpu=x86-64-v3";
  };

  passthru.tests.version = testers.testVersion {
    package = finalAttrs.finalPackage;
  };
  meta = {
    description = "Parallel SPICE circuit simulator for LTspice netlists";
    homepage = "https://github.com/xuio/fastspice";
    license = lib.licenses.mit0;
    mainProgram = "fastspice";
    platforms = [ "aarch64-darwin" "aarch64-linux" "x86_64-linux" ];
    maintainers = [ ];
  };
})
