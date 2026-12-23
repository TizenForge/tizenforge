# Build and test

The flake exposes these packages:

- `tizenforge` is the Rust command-line tool.
- `tizenforge-static` is a static `bin/tizenforge` for `x86_64-linux` or `aarch64-linux`, linked with musl. It has the root assets in the binary, so it runs on a PC without Nix. The release attaches it as `tizenforge-x86_64-linux` and `tizenforge-aarch64-linux`. The assets also have the public development certificates, so the binary can sign packages.
- `tizenforge-assets` holds the files that tizenforge pushes to the TV, the root assets and the public development certificates. The `tizenforge` package sets `TIZENFORGE_ASSETS_DIR` to this folder.
- `tizenforge-clippy` runs clippy and the format check.

The flake builds on an `x86_64-linux` or `aarch64-linux` host, because the Rust crates of loader and the .NET 6 SDK use host binaries for those systems. The TV target is 32-bit ARM. The project tested the build on `x86_64-linux`.

Run the checks with `nix flake check`. The `tizenforge` package runs the Rust tests during its build. The checks run clippy and the format check. To run the Rust tests locally:

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
```

To run `tizenforge` from a local build with the root assets, set `TIZENFORGE_ASSETS_DIR`. The folder also has the certificates to sign packages:

```sh
export TIZENFORGE_ASSETS_DIR=$(nix build .#tizenforge-assets --no-link --print-out-paths)
cargo run --bin tizenforge -- --help
```

To put the assets in a local build, set `TIZENFORGE_EMBED_ASSETS` to the assets folder when you build. Then the binary needs no `TIZENFORGE_ASSETS_DIR`.

The packages of `tizenforge setup` and their versions are in `crates/tizenforge/src/setup/manifest.json`. Change the versions there for a new release.
