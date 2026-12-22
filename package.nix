{
  lib,
  rustPlatform,
  makeWrapper,
  util-linux,
  payload,
  platformSetup,
  bootSetup,
  cargoLock,
  gnutar,
  coreutils,
  iproute2,
}:
rustPlatform.buildRustPackage {
  pname = "tizenforge";
  version = "0.2.0";
  src = lib.fileset.toSource {
    root = ./.;
    fileset = lib.fileset.unions [
      ./Cargo.toml
      ./Cargo.lock
      ./rustfmt.toml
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
  # The signing test needs the development certificates of the payload.
  preCheck = "export TIZENFORGE_PAYLOAD_DIR=${payload}";
  postInstall = ''
    wrapProgram $out/bin/tizenforge \
      --set TIZENFORGE_PAYLOAD_DIR ${payload} \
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
