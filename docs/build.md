# Build and test

The flake exposes these packages:

- `tizenforge` is the Rust command-line tool.
- `tizenforge-static` is a static `bin/tizenforge` for `x86_64-linux` or `aarch64-linux`, linked with musl. It has the root payload in the binary, so it runs on a PC without Nix. The release attaches it as `tizenforge-x86_64-linux` and `tizenforge-aarch64-linux`. It cannot sign a package, because `tizenforge-sign` is not in the binary. It installs signed packages, for example the release packages of `tizenforge setup`.
- `tizenforge-home-control` is the Home helper library. It runs through the .NET host as the SDK user.
- `tizenforge-payload` holds the files that tizenforge pushes to the TV: the root payload and the Home helper. The `tizenforge` package sets `TIZENFORGE_PAYLOAD_DIR` to this folder.
- `tizenforge-clippy` runs clippy and the format check.

The flake builds on an `x86_64-linux` or `aarch64-linux` host, because the Rust crates of loader and the .NET 6 SDK use host binaries for those systems. The TV target is 32-bit ARM. The project tested the build on `x86_64-linux`.

Run the checks with `nix flake check`. The `tizenforge` package runs the Rust tests during its build. The checks build the native Home helper, run clippy and the format check, and run the `tizenforge-home-control` unit tests. To run the Rust tests locally:

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
```

To run `tizenforge` from a local build with the root payload, set `TIZENFORGE_PAYLOAD_DIR`. A local build also needs `tizenforge-sign` on `PATH` to sign packages:

```sh
export TIZENFORGE_PAYLOAD_DIR=$(nix build .#tizenforge-payload --no-link --print-out-paths)
cargo run --bin tizenforge -- --help
```

To put the payload in a local build, set `TIZENFORGE_EMBED_PAYLOAD` to the payload folder when you build. Then the binary needs no `TIZENFORGE_PAYLOAD_DIR`.

The packages of `tizenforge setup` and their versions are in `crates/tizenforge/src/setup/manifest.json`. Change the versions there for a new release.
