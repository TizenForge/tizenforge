{
  description = "tizenforge: set up your TV and install apps from your Linux terminal";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.11";
    loader = {
      url = "git+https://github.com/TizenForge/loader.git";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    platform.url = "git+https://github.com/TizenForge/platform.git";
    root = {
      url = "git+https://github.com/TizenForge/root.git";
      inputs.loader.follows = "loader";
      inputs.platform.follows = "platform";
    };
    sdb = {
      url = "git+https://github.com/TizenForge/sdb.git";
      flake = false;
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      loader,
      platform,
      root,
      sdb,
    }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      platformSource = platform.outPath;
      cargoLock = {
        lockFile = ./Cargo.lock;
        outputHashes."tizenforge-apk-wrapper-0.2.0" = "sha256-0mgPVsRDxi+7XNoNuiP0hggnWJvcCeV6D0e+oePcVgc=";
      };
      # Copy the crates that the lock file uses into a workspace of their own.
      workspaceSetupFor =
        pkgs: source: target:
        ''
          mkdir -p ../${target}
          ${pkgs.lib.getExe pkgs.python3} - <<'PYGEN'
        import json
        import re
        import shutil
        import tomllib
        from pathlib import Path

        source = Path("${source}")
        workspace = Path("../${target}")
        crates = workspace / "crates"
        crates.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source / "Cargo.toml", workspace / "Cargo.toml")
        locked = {package["name"] for package in tomllib.loads(Path("Cargo.lock").read_text())["package"]}
        members = []
        for crate in sorted((source / "crates").iterdir()):
            manifest = crate / "Cargo.toml"
            if not manifest.is_file():
                continue
            if tomllib.loads(manifest.read_text())["package"]["name"] not in locked:
                continue
            shutil.copytree(crate, crates / crate.name)
            members.append(f"crates/{crate.name}")
        path = workspace / "Cargo.toml"
        text = path.read_text()
        text, count = re.subn(r"(?m)^members\s*=\s*\[[^\]]*\]", f"members = {json.dumps(members)}", text, count=1)
        assert count == 1, "members"
        text = re.sub(r"(?ms)^\[workspace\.dependencies\]\n.*?(?=^\[)", "", text, count=1)
        path.write_text(text)
        PYGEN
          chmod -R u+w ../${target}
        '';
      rootSetupFor = pkgs: workspaceSetupFor pkgs root.outPath "root";
      sdbSetupFor = pkgs: workspaceSetupFor pkgs sdb.outPath "sdb";
      # Copy the platform crates that the lock file uses into a platform workspace of their own.
      platformSetupFor = pkgs: ''
          mkdir -p ../platform
          ${pkgs.lib.getExe pkgs.python3} - <<'PYGEN'
        import json
        import re
        import shutil
        import tomllib
        from pathlib import Path

        source = Path("${platformSource}")
        platform = Path("../platform")
        crates = platform / "crates"
        crates.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source / "Cargo.toml", platform / "Cargo.toml")
        locked = {package["name"] for package in tomllib.loads(Path("Cargo.lock").read_text())["package"]}
        members = []
        for crate in sorted((source / "crates").iterdir()):
            manifest = crate / "Cargo.toml"
            if not manifest.is_file():
                continue
            if tomllib.loads(manifest.read_text())["package"]["name"] not in locked:
                continue
            shutil.copytree(crate, crates / crate.name)
            members.append(f"crates/{crate.name}")
        path = platform / "Cargo.toml"
        text = path.read_text()
        for key in ("members", "default-members"):
            text, count = re.subn(rf"(?m)^{key}\s*=\s*\[[^\]]*\]", f"{key} = {json.dumps(members)}", text, count=1)
            assert count == 1, key
        path.write_text(text)
        PYGEN
          chmod -R u+w ../platform
      '';
      buildFor =
        pkgs:
        let
          system = pkgs.stdenv.hostPlatform.system;
          loaderPackages = loader.packages.${system};
          rootPackages = root.packages.${system};
          platformSetup = platformSetupFor pkgs;
          bootSetup = rootSetupFor pkgs + sdbSetupFor pkgs;
          probe = loader.lib.nativeApp {
            crate = ./probe;
            inherit platform;
            prefix = "io.github.tizenforge";
            id = "probe";
            name = "TizenForge Probe";
            service = true;
            nodisplay = true;
            metadata."tizenforge.loader.trace" = "/home/owner/share/tmp/sdk_tools/tizenforge-probe.request";
          };
          teardown = loader.lib.nativeApp {
            crate = ./teardown;
            inherit platform;
            prefix = "io.github.tizenforge";
            id = "teardown";
            name = "TizenForge Teardown";
            service = true;
            nodisplay = true;
          };
          # Only for tests of setup and teardown. It is not in the assets, so no release has it.
          restart = loader.lib.nativeApp {
            crate = ./restart;
            inherit platform;
            prefix = "io.github.tizenforge";
            id = "dev.restart";
            name = "TizenForge Restart (Development)";
            service = true;
            onBoot = true;
            autoRestart = true;
            nodisplay = true;
            context = "root";
            extraApps = [
              {
                appId = "io.github.tizenforge.dev.restart.now";
                name = "Restart Now";
                service = true;
                nodisplay = true;
                shared = true;
                library = "libtizenforge_restart.so";
              }
            ];
          };
          assets = pkgs.runCommand "tizenforge-assets" { } ''
            mkdir -p $out
            cp ${rootPackages.root-payload}/TizenForge.Loader.dll $out/
            cp ${rootPackages.root-payload}/libtfloader.so $out/
            cp ${loaderPackages.native-host}/bin/tfhost $out/
            cp ${rootPackages.root-service-tizen3}/libtizenforge_root_service.so $out/
            cp ${probe}/io.github.tizenforge.probe.tpk $out/probe.tpk
            cp ${teardown}/io.github.tizenforge.teardown.tpk $out/teardown.tpk
            mkdir -p $out/sign
            cp ${loaderPackages.sign}/share/tizenforge-sign/certificates/author.p12 $out/sign/
            cp ${loaderPackages.sign}/share/tizenforge-sign/certificates/distributor.p12 $out/sign/
          '';
          packageWith =
            arguments:
            pkgs.callPackage ./package.nix (
              {
                inherit
                  assets
                  platformSetup
                  bootSetup
                  cargoLock
                  ;
                inherit (loaderPackages.rustc-cross) rustPlatform;
              }
              // arguments
            );
        in
        {
          inherit
            pkgs
            assets
            probe
            teardown
            restart
            ;
          tizenforge = packageWith { };
          tizenforge-static = pkgs.callPackage ./static.nix {
            inherit (loaderPackages) rustc-cross;
            inherit
              assets
              platformSetup
              bootSetup
              cargoLock
              ;
            licenseScript = "${loader}/nix/licenses/third-party.py";
          };
        };
      outputsFor =
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          built = buildFor pkgs;
          inherit (built)
            assets
            probe
            teardown
            restart
            tizenforge
            tizenforge-static
            ;
          tizenforge-clippy = tizenforge.overrideAttrs {
            pname = "tizenforge-clippy";
            buildPhase = ''
              runHook preBuild
              cargo clippy --offline --package tizenforge --all-targets -- -D warnings
              cargo fmt --check
              runHook postBuild
            '';
            doCheck = false;
            installPhase = "mkdir -p $out";
          };
        in
        {
          packages.${system} = {
            default = tizenforge;
            inherit
              probe
              teardown
              restart
              tizenforge
              tizenforge-static
              tizenforge-clippy
              ;
            tizenforge-assets = assets;
          };

          checks.${system} = {
            inherit
              tizenforge
              tizenforge-clippy
              ;
          };

          formatter.${system} = pkgs.nixfmt;
        };
      perSystem = map outputsFor systems;
      merged = nixpkgs.lib.foldl' nixpkgs.lib.recursiveUpdate { } perSystem;
    in
    merged
    // {
      lib = {
        tizenforge =
          {
            pkgs ? nixpkgs.legacyPackages.x86_64-linux,
          }:
          (buildFor pkgs).tizenforge;
      };
    };
}
