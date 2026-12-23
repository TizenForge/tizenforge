tizenforge is the command-line tool on the PC. It uses the crates of `platform` and `root`, and it starts the root session on the TV. [README.md](README.md) describes the commands and links to the pages in `docs/`. Describe only the public tool in these files.

While you change code, use the local toolchain. Run `nix flake check` before a commit:

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
```

tizenforge installs and runs Android APKs through ATL (`../android-translation-layer`). `crates/tizenforge/src/apk.rs` applies the install rules of TizenForge System with the crate of `../apk-wrapper`, so change both together. `Session::new` gives a client without root, and `--root` gives `Session::with_root`. `setup` without `--no-root`, and `teardown` when SSH (Root) works, use it. For a setup without root, `teardown` uses SSH (User). `install` uses it after a yes. Read the TV with `Host::read`, which needs no root. ATL uses tizenforge, so ATL must not become a flake input of tizenforge. tizenforge gives the ATL flake reference from `--atl` or `TV_ATL` to `nix build` when it runs. `crates/tizenforge/src/apk.rs` holds the only copy of the ATL interface: `lib.wrapApk { apk; }`, the `default` package with one `.tpk` file and `unsigned/shared/res/build-id`, the package ID `io.github.tizenforge.atl`, the package ID of a wrapper, which is the Android package name, and the wrapper file `shared/res/app/<package ID>.apk`. Change them there when ATL changes. `crates/tizenforge/src/logs.rs` reads the logs for `tizenforge run` and `tizenforge log`. [docs/logs.md](docs/logs.md) describes the log files.

Cargo uses the checkouts in `../platform`, `../root` and `../sdb`. Nix uses the pinned commits of `loader`, `platform`, `root` and `sdb`. Run `nix build --override-input platform ../platform --override-input root ../root` to use the checkouts.
