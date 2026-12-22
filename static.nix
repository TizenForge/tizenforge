# A static tizenforge for one Linux system, with the root payload in the binary. It needs no Nix on the PC.
{
  lib,
  stdenv,
  fetchurl,
  pkgsStatic,
  rustc-cross,
  payload,
  platformSetup,
  bootSetup,
  python3,
  spdx-license-list-data,
  licenseScript,
  rootMetadata,
}:
let
  target =
    {
      x86_64-linux = {
        triple = "x86_64-unknown-linux-musl";
        hash = "sha256-B3o07jkVNHgv9LM+fUf5UX9pS5KufGDiqFJszgQ9qK0=";
      };
      aarch64-linux = {
        triple = "aarch64-unknown-linux-musl";
        hash = "sha256-rxUBaxLuDmPFTGFCxN0UGmzb2Yy6LM7LweGrIurcc1M=";
      };
    }
    .${stdenv.hostPlatform.system};
  rust = rustc-cross.overrideAttrs (old: {
    srcs = old.srcs ++ [
      (fetchurl {
        url = "https://static.rust-lang.org/dist/rust-std-${old.version}-${target.triple}.tar.xz";
        inherit (target) hash;
      })
    ];
  });
  cc = pkgsStatic.stdenv.cc;
  variable = lib.toUpper (builtins.replaceStrings [ "-" ] [ "_" ] target.triple);
in
stdenv.mkDerivation {
  pname = "tizenforge-static";
  version = "0.1.0";
  src = lib.fileset.toSource {
    root = ./.;
    fileset = lib.fileset.unions [
      ./Cargo.toml
      ./Cargo.lock
      ./crates
    ];
  };
  cargoDeps = rust.rustPlatform.importCargoLock { lockFile = ./Cargo.lock; };
  nativeBuildInputs = [
    rust
    python3
    rust.rustPlatform.cargoSetupHook
  ];
  postPatch = platformSetup + bootSetup;
  env = {
    TIZENFORGE_EMBED_PAYLOAD = payload;
    "CARGO_TARGET_${variable}_LINKER" = "${cc}/bin/${cc.targetPrefix}cc";
    "CARGO_TARGET_${variable}_RUSTFLAGS" = "-C target-feature=+crt-static";
    "CC_${builtins.replaceStrings [ "-" ] [ "_" ] target.triple}" = "${cc}/bin/${cc.targetPrefix}cc";
    "AR_${builtins.replaceStrings [ "-" ] [ "_" ] target.triple}" = "${cc}/bin/${cc.targetPrefix}ar";
  };
  buildPhase = ''
    runHook preBuild
    cargo build --offline --frozen --release --package tizenforge --target ${target.triple}
    runHook postBuild
  '';
  installPhase = ''
    runHook preInstall
    install -Dm755 target/${target.triple}/release/tizenforge $out/bin/tizenforge
    # The license files for the release: the crates, also of the embedded root payload, musl and Rust std.
    licenses=$out/share/licenses/tizenforge
    mkdir -p $licenses
    cp ${./LICENSE} $licenses/LICENSE
    echo "The source code is at https://github.com/TizenForge/tizenforge, tag v$version. flake.lock pins all other inputs." \
      > $licenses/README.txt
    cargo metadata --offline --format-version 1 --filter-platform ${target.triple} > metadata.json
    python3 ${licenseScript} collect metadata.json collected
    python3 ${licenseScript} write ${spdx-license-list-data.text}/text $licenses/THIRD-PARTY.txt \
      collected:tizenforge,tizenforge-home-control \
      ${rootMetadata}:tizenforge-root-archive,tizenforge-root-session
    tar -xOf ${cc.libc.src} --wildcards '*/COPYRIGHT' > $licenses/musl-COPYRIGHT
    cp ${rust}/share/doc/rust/COPYRIGHT-library.html $licenses/rust-std.html
    runHook postInstall
  '';
  # The binary must not depend on a file of the Nix store.
  postFixup = ''
    if grep -q -a /nix/store/ $out/bin/tizenforge && ${stdenv.cc.bintools.bintools}/bin/readelf -l $out/bin/tizenforge | grep -q INTERP; then
      echo "tizenforge-static is not a static binary" >&2
      exit 1
    fi
  '';
  meta = {
    mainProgram = "tizenforge";
    platforms = [
      "x86_64-linux"
      "aarch64-linux"
    ];
    license = with lib.licenses; [
      gpl3Only
      mit
      unlicense
    ];
  };
}
