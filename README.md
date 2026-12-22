<img src="icon.svg" alt="" width="96" height="96">

# TizenForge CLI

> Most of the code and the documentation in this repository were written with AI tools.

The TizenForge CLI installs Android apps on a Samsung Tizen TV from a Linux PC, and it can set up all of TizenForge. `tizenforge install app.apk` needs only Developer Mode, and no root. `tizenforge setup` installs TizenForge System and Launcher, and makes Startup, an app of System, the Home app. For developers, the CLI runs root commands on the TV over SDB, so you can install and test apps, read their logs and change the system. The root session runs in memory, and a restart of the TV ends it.

## Getting started

You need a Linux PC (`x86_64` or `aarch64`) that reaches the TV over SDB on port 26101. The project tested the CLI only on the Samsung S90C with Tizen 7.0 (firmware `T-PTMCDEUC-2000.2`).

Download the binary from the latest release. It has no dependencies:

```sh
curl -L -o tizenforge https://github.com/TizenForge/tizenforge/releases/latest/download/tizenforge-x86_64-linux
chmod +x tizenforge
```

On an ARM PC, download `tizenforge-aarch64-linux`. With Nix, you can also use `nix run github:TizenForge/tizenforge -- --help`.

Turn on Developer Mode on the TV with the IP address of your PC as Host PC IP, and restart the TV. Then choose one of these ways:

```sh
./tizenforge install app.apk          # an Android app, without root
./tizenforge install --root ssh       # only SSH; use firewall for Firewall
./tizenforge setup                    # System, Launcher and optional packages, with root
```

The first command asks for the IP address of your TV.

[Set up your TV](https://tizenforge.github.io/setup.html) is the guide for this. The CLI saves the address, and the other commands use it. `TV_HOST` overrides it.

## Commands

- `check [<address>]` tests if the TV can run TizenForge, and installs nothing. `--root` tests the root session too.
- `setup [<address>]` sets up the TV, checks each step and can roll back. `setup --remove` undoes it. `reset` removes every TizenForge change. `report` writes a file for a bug report. See [Set up a TV](docs/setup.md).
- `run <target>` builds, installs and starts an app from a flake, a `.tpk` or an `.apk` file. `install <file>` installs an `.apk`, `.tpk` or `.wgt` file, and `uninstall <pkg>` removes a package. See [Run and install apps](docs/run.md).
- `log <package>` prints the logs of an app. See [Logs](docs/logs.md).
- `screenshot [<file>]` saves the screen as a PNG file. `key <keys>` presses remote keys, for example `key --root down,enter,1.5,screenshot`.
- `exec`, `push`, `pull`, `ssh` and `lock` give root access to the TV. `home`, `vconf` and `power` set the Home app, read and write vconf keys, and turn the TV on and off. See [TV access](docs/tv-access.md).

A command uses root only with `--root`, except `setup` and `reset`. `install` can ask for it in a terminal. `tizenforge --help` marks each command with `[SDB]` or `[root]`. [Environment variables](docs/environment.md) lists the settings, and [Build and test](docs/build.md) describes the flake packages and the checks.

## Related projects

- [TizenForge Loader](https://github.com/TizenForge/loader): native Rust apps for the TV, the certificates and the [root session](https://github.com/TizenForge/loader/blob/main/docs/root/session.md).
- [TizenForge SSH](https://github.com/TizenForge/sshd): an SSH server that runs on the TV as a root service.

## License

Copyright (C) 2026 TizenForge contributors.

This program is released under the [GNU General Public License v3.0](LICENSE) (GPL-3.0-only).

TizenForge is an independent project. Samsung, Google and The Linux Foundation do not make, approve or support it. Samsung is a trademark of Samsung Electronics Co., Ltd. Tizen is a trademark of The Linux Foundation. Android and Google Play are trademarks of Google LLC. Other names are trademarks of their owners.
