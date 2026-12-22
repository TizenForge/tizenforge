{
  lib,
  stdenvNoCC,
  rustc-cross,
  binutils,
  toolchain,
  tv,
  platformSetup,
  bootSetup,
  python3,
}:
stdenvNoCC.mkDerivation {
  pname = "tizenforge-home-control";
  version = "0.1.0";
  src = lib.fileset.toSource {
    root = ../..;
    fileset = lib.fileset.unions [
      ../../Cargo.toml
      ../../Cargo.lock
      ../../crates
    ];
  };
  cargoDeps = rustc-cross.rustPlatform.importCargoLock {
    lockFile = ../../Cargo.lock;
  };
  nativeBuildInputs = [
    rustc-cross
    rustc-cross.rustPlatform.cargoSetupHook
    binutils
  ];
  postPatch = ''
        ${platformSetup}
        ${bootSetup}
        ${lib.getExe python3} - <<'PYGEN'
    import re
    path = "Cargo.toml"
    text, count = re.subn(r"(?m)^members\s*=\s*\[[^\]]*\]", 'members = ["crates/tizenforge-home-control"]', open(path).read(), count=1)
    assert count == 1, "members"
    open(path, "w").write(text)
    PYGEN
  '';
  buildPhase = ''
    runHook preBuild
    export CARGO_TARGET_${tv.cargoEnv}_LINKER=${toolchain.linker}
    export CARGO_TARGET_${tv.cargoEnv}_RUSTFLAGS="${tv.rustFlags}"
    cargo build --offline --release --target ${tv.rustTarget} --package tizenforge-home-control
    runHook postBuild
  '';
  doCheck = true;
  checkPhase = ''
    runHook preCheck
    library=target/${tv.rustTarget}/release/libtizenforge_home_control.so
    readelf -h "$library" | grep -q 'soft-float ABI' || { echo "tizenforge-home-control is not soft-float" >&2; exit 1; }
    if readelf -d "$library" | grep -q 'ld-linux-armhf'; then echo "tizenforge-home-control uses the hard-float loader" >&2; exit 1; fi
    runHook postCheck
  '';
  installPhase = ''
    runHook preInstall
    install -Dm444 target/${tv.rustTarget}/release/libtizenforge_home_control.so $out/libtizenforge_home_control.so
    runHook postInstall
  '';
  meta = {
    mainProgram = "tizenforge-home-control";
    license = lib.licenses.gpl3Only;
  };
}
