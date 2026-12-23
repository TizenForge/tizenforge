# Releasing TizenForge

A TizenForge version is a set of repositories with the same tag `vX.Y.Z`. Each repository has its own GitHub release for the tag. The file `crates/tizenforge/src/setup/manifest.json` in tizenforge pins the package of each repository that `tizenforge setup` installs: the package ID, the repository, the tag and the asset.

## Workflows

Each repository has the workflow `.github/workflows/ci.yml`. Platform has `nix.yml`, because its `ci.yml` runs the cargo checks. The workflow starts on a push to the release branch (`main`, or `tizen` in the forks) and on each pull request.

- In loader, platform, apk-wrapper, root, system, launcher, retro, sshd, firewall, addons and tizenforge, the job runs `nix flake check` and builds each package of the flake. Loader and tizenforge also run on the `ubuntu-24.04-arm` runner for `aarch64-linux`. Loader does not build `container`, a Docker image of several GB.
- In android-translation-layer, the job `nix` builds the package and its debug variant. The job `check` runs `nix flake check`, which builds the desktop runtime and runs the JUnit, CTS and app checks.
- In art-standalone and bionic-translation, the job builds the ATL package of the branch `tizen` of android-translation-layer with this tree as the input `art-standalone` or `bionic-translation`.

The workflow `release.yml` starts on a push of a tag `v*`. It also starts by hand with the tag as input, for example after a job stopped at the time limit.

- In root, system, launcher, retro, sshd, firewall, addons and android-translation-layer, it builds the package, signs it with the public development certificates (`nix run .#sign` without `TV_SIGN_DIR`) and attaches `<package ID>.tpk` and `SHA256SUMS` to the release. The tag must agree with the package version. Retro releases the example package `io.github.tizenforge.rom.240p.tpk`, which has the version of the ROM, so retro does not compare the versions. Addons attaches one package for each add-on. System also attaches `io.github.tizenforge.system.root.tpk`. Sshd attaches `io.github.tizenforge.sshd.user.tpk` and `io.github.tizenforge.sshd.root.tpk`, and its tools `io.github.tizenforge.sshd.tools.python3.tpk` and `io.github.tizenforge.sshd.tools.strace.tpk`, which have the versions of their upstream projects.
- In tizenforge, it builds `packages.<system>.tizenforge-static` on `x86_64-linux` and `aarch64-linux` and attaches `tizenforge-x86_64-linux`, `tizenforge-aarch64-linux` and `SHA256SUMS`. It also attaches `tizenforge-<system>-licenses.tar.gz` with the license texts and third-party notices of each binary.
- Loader, platform, apk-wrapper, art-standalone and bionic-translation have no release assets. Their tag only marks the version.

If the release exists already, the workflow replaces its assets and keeps its notes. Thus you can create the release with its notes before you push the tag, or edit the notes later.

## Binary cache

The workflows pull from and push to the public Cachix cache `tizenforge`. Loader makes the toolchain, the cross glibc and the .NET host, and nearly every other repository uses them. The cache lets each repository use the outputs of the others. A GitHub Actions cache cannot do this, because it belongs to one repository.

- Only a push to a branch or a tag pushes to the cache. Pull requests only pull, also from the same repository.
- The cache does not get the sources, the APKs of the checks, the CTS files and the Android SDK, because they are not free to share or GitHub has them already.
- Never push to the cache from a PC. Push only from the public workflows, because a local build can contain private data, for example the build of a site.
- The free plan of Cachix has 5 GB. When the cache is full, Cachix removes the paths that were not used for the longest time.
- Without the organization secret `CACHIX_AUTH_TOKEN`, the workflows only pull. If the cache does not exist, they build everything.

## Check the upgrade path

Setup compares package versions. A new binary with the same version can leave the old package on the TV. Check the version inside each changed package against the previous release and the setup manifest. A new CLI build alone does not update the packages it downloads.

Record clean installation and upgrade results separately. An upgrade that skips existing packages cannot establish that a clean installation works. Verify both the version on the TV and the behavior that changed.

## Release a version

1. Set the version `X.Y.Z` in each package and in `manifest.json` of tizenforge, and lock the final heads in each `Cargo.lock` and `flake.lock`.
2. Push loader and platform, and wait until their CI passes. Then the cache has their outputs.
3. Push the other repositories, and wait until their CI passes.
4. Push the tag `vX.Y.Z` in each repository. The order of step 2 also applies here.
5. Check that each release has its assets, and add the release notes.

A cold build of android-translation-layer takes hours. If a job stops at the time limit of 6 hours, start it again: the cache keeps the outputs that it built.
