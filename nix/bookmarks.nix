{ lib, rustPlatform, stdenv }:

rustPlatform.buildRustPackage {
  pname = "bookmarks";
  version = "0.1.0";
  src = lib.cleanSource ../.;

  cargoLock = {
    lockFile = ../Cargo.lock;
    allowBuiltinFetchGit = true;
  };

  cargoBuildFlags = [ "-p" "bookmarks" ];
  cargoTestFlags = [ "-p" "bookmarks" ];
  doCheck = true;

  installPhase = ''
    runHook preInstall
    install -Dm755 \
      target/${stdenv.hostPlatform.rust.rustcTarget}/release/libbookmarks.so \
      "$out/lib/libbookmarks.so"
    runHook postInstall
  '';

  meta = {
    description = "Chrome and Firefox bookmark search for anyrun";
    license = lib.licenses.gpl3Plus;
    platforms = lib.platforms.linux;
  };
}
