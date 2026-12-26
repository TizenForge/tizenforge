{
  lib,
  rustPlatform,
  makeWrapper,
  util-linux,
  assets,
  platformSetup,
  bootSetup,
  cargoLock,
  gnutar,
  coreutils,
  iproute2,
}:
rustPlatform.buildRustPackage {
  pname = "tizenforge";
  version = "0.2.3";
  src = lib.fileset.toSource {
    root = ./.;
    fileset = lib.fileset.unions [
      ./Cargo.toml
      ./Cargo.lock
      ./rustfmt.toml
      ./setup-plan.json
      ./crates
    ];
  };
  inherit cargoLock;
  cargoBuildFlags = [
    "--package"
    "tizenforge"
  ];
  cargoTestFlags = [
    "--package"
    "tizenforge"
  ];
  nativeBuildInputs = [
    makeWrapper
    gnutar
  ];
  postPatch = platformSetup + bootSetup;
  doCheck = true;
  # The signing test needs the development certificates of the assets.
  preCheck = "export TIZENFORGE_ASSETS_DIR=${assets}";
  postInstall = ''
    wrapProgram $out/bin/tizenforge \
      --set TIZENFORGE_ASSETS_DIR ${assets} \
      --suffix PATH : ${
        lib.makeBinPath [
          util-linux
          gnutar
          coreutils
          iproute2
        ]
      }
  '';
  meta = {
    mainProgram = "tizenforge";
    license = with lib.licenses; [
      gpl3Only
      mit
      unlicense
    ];
  };
}
