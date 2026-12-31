<img src="icon.svg" alt="" width="96" height="96">

# TizenForge CLI

Install an Android app from your Linux PC and open it with your Samsung TV remote. You can keep Samsung Home or choose [Launcher](https://github.com/TizenForge/launcher) as your Home app.

[Connect your TV](#connect-your-tv) · [Install an Android app](#install-an-android-app) · [Choose another tool](#choose-another-tool) · [Compatibility](docs/compatibility.md) · [Discord](https://discord.gg/9puTnDfnQv)

![The Library of Launcher shows three rows of apps. Jellyfin is selected. SmartTube, NewPipe, Moonlight and F-Droid are also there.](docs/launcher.webp)

*The picture shows our optional Launcher with example apps. App names and icons belong to their owners.*

## Getting started

You need a Linux PC (x86_64 or aarch64) and a Samsung TV with Tizen on the same network. You can also run the tool on an Android phone with Termux; see [Run from an Android phone](docs/termux.md). We tested one TV, the Samsung S90C with Tizen 7.0.

Download the tool and make it executable. For an ARM PC, replace `x86_64` with `aarch64`.

```sh
curl -L -o tizenforge https://github.com/TizenForge/tizenforge/releases/latest/download/tizenforge-x86_64-linux
chmod +x tizenforge
./tizenforge --version
```

The examples run the tool from this folder. Other guides write `tizenforge`, so put the file in a folder on your `PATH`, for example `~/.local/bin`. [Build and test](docs/build.md) shows how to build the tool from source.

## Connect your TV

[Turn on Developer Mode](docs/setup.md#before-you-start) on the TV. Enter the PC address and restart the TV. The first install or setup asks for the **TV address**, checks the TV and saves the address on the PC.

To test only if the TV is compatible, run this optional command.

```sh
./tizenforge check
```

This uses the TV’s developer connection (SDB). It needs no root. It installs a small probe app, runs it and removes it again. It changes no TV settings. Read any warnings. Even “Ready” leaves the signing certificate and root untested. You can stop here and [turn off Developer Mode](docs/compatibility.md#disconnect-your-pc).

## Install an Android app

Download the APK from its developer. Choose a 32-bit ARM build if offered. Replace `app.apk` with the file path.

```sh
./tizenforge install app.apk
```

This needs no root. The first app also installs a shared Android runtime. Save the package ID from the output. Select the app on your TV and press **OK**. Apps that require Google Play Services will not work.

**To remove one app**, use its package ID. This example removes SmartTube Stable.

```sh
./tizenforge uninstall org.smarttube.stable
```

After removing the last Android app, you can remove the shared runtime with `./tizenforge uninstall atl`. See [Android apps](docs/run.md#android-apps) for split APKs and updates.

## Choose another tool

| What you want | Start here | Root |
| --- | --- | --- |
| Pick the apps on your Home screen | [Launcher](https://github.com/TizenForge/launcher) | No |
| Choose which apps can go online | [Firewall](https://github.com/TizenForge/firewall) | Yes |
| Open a shell or transfer files | [SSH](https://github.com/TizenForge/sshd) | `ssh-user`: No. `ssh-root`: Yes |
| Start Launcher and services together | [Full setup and removal](docs/setup.md) | Yes. [Without root](docs/setup.md#set-up-without-root), it has fewer functions |
| Build a native TV app in Rust | [Platform SDK](https://github.com/TizenForge/platform) | No for a windowed app. Logs and remote control need root. |

For a tool that requires root, `./tizenforge check --root` also tests SSH (Root). Root commands and file transfers use SSH (Root) on port 22. Installed packages and startup settings stay.

For example, `./tizenforge install firewall` asks before using root to enable autostart on a new install. Answer **n** to cancel without installing anything. Answer **y** to install and enable autostart. Without a terminal, the tool prints the choices and stops. See [Root and autostart](docs/run.md#root-and-autostart).

## Command reference

- [Install, run and remove apps](docs/run.md) covers APK, TPK, WGT and named packages. [Logs](docs/logs.md) explains how to inspect a run.
- [Set up a TV](docs/setup.md) covers optional tools, rollback, teardown and issue reports.
- [Run from an Android phone](docs/termux.md) covers Termux, the no-root steps and the limits.
- [TV access](docs/tv-access.md) covers the Home app, remote keys, screenshots, file transfers and power controls.
- [Environment variables](docs/environment.md) includes `TV_HOST`. [Build and test](docs/build.md) covers development builds.

`./tizenforge status` shows what is installed on the TV. `./tizenforge completions bash` prints the completion script for your shell; zsh and fish also work.

Run `./tizenforge help` or `./tizenforge install --help` for the available options.

> Most of the code and the documentation in this repository were written with AI tools.

## License

Copyright (C) 2026 TizenForge contributors.

This program is released under the [GNU General Public License v3.0](LICENSE) (GPL-3.0-only).

TizenForge is an independent project. Samsung, Google and The Linux Foundation do not make, approve or support it. Samsung is a trademark of Samsung Electronics Co., Ltd. Tizen is a trademark of The Linux Foundation. Android and Google Play are trademarks of Google LLC. Other names are trademarks of their owners.
