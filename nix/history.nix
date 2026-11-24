{ lib, rustPlatform }:

rustPlatform.buildRustPackage {
  pname = "plugin-history";
  version = "0.1.0";
  src = lib.cleanSource ../.;
  cargoLock = { lockFile = ../Cargo.lock; allowBuiltinFetchGit = true; };
  cargoBuildFlags = [ "-p" "plugin-history" ];
  cargoTestFlags = [ "-p" "plugin-history" ];
  doCheck = true;
  installPhase = "mkdir -p $out";
}
