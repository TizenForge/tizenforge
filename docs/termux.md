# Run from an Android phone (Termux)

This page shows how to run the ARM64 release binary in [Termux](https://termux.dev/) on an Android phone. It covers the no-root steps. We have not tested this path on a phone yet. The steps use the same options as the Linux guide.

The CLI has its own SDB client. It starts `curl` to download packages and the Android runtime, and `ssh` and `ssh-keygen` for the SSH tools. The release binary is static, so it needs no Termux libraries and no Nix.

## Install

Open Termux and install the programs that the CLI starts:

```sh
pkg install curl openssh
```

Download the ARM64 release binary into the Termux home folder and make it executable. Termux cannot run a program from shared storage such as `/sdcard`, so keep `tizenforge` out of that folder.

```sh
curl -L -o tizenforge https://github.com/TizenForge/tizenforge/releases/latest/download/tizenforge-aarch64-linux
chmod +x tizenforge
./tizenforge --version
```

An APK can stay in the phone's Downloads folder, or you can copy it to the Termux home folder. Run `termux-setup-storage` once, then for example:

```sh
cp ~/storage/downloads/app.apk ~/app.apk
```

## Connect the TV

1. Connect the phone to the same Wi-Fi network as the TV.
2. Find the Wi-Fi address of the phone in Android's Wi-Fi settings, or run `ip -4 addr` after `pkg install iproute2`.
3. On the TV, open Developer Mode and enter the phone's address as Host PC IP. Restart the TV. The steps are the same as [Before you start](setup.md#before-you-start).
4. Find the address of the TV in Settings, General, Network, Network Status, IP Settings.

The TV treats the phone as its PC. The examples below use `192.0.2.50` for the TV address and `app.apk` for an APK in the Termux home folder.

```sh
./tizenforge check 192.0.2.50
```

`check` uses the developer connection (SDB) of the TV and needs no root. [Read the result](compatibility.md#read-the-result).

## Install an Android app

```sh
./tizenforge install app.apk
```

Choose an APK with 32-bit ARM (`armeabi-v7a`) code if the app offers a choice. The first app also installs the shared Android runtime. This needs no root. See [Android apps](run.md#android-apps).

## Set up the TV without root

```sh
./tizenforge setup --no-root 192.0.2.50
```

This installs System and Launcher and does not use root. Keep Developer Mode on, because System installs apps over SDB. The Home key stays with Samsung Home. See [Set up without root](setup.md#set-up-without-root).

## Use the TV address again

The first command that needs the TV address saves it in `~/.config/tizenforge/host`. To use another address, give it on the command line or set `TV_HOST`. The option `--host` works for every command.

```sh
TV_HOST=192.0.2.50 ./tizenforge check
./tizenforge --host 192.0.2.50 status
```

## Limits

- The root path and the SSH tools run `ssh` and `ssh-keygen`. Install OpenSSH in Termux (`pkg install openssh`) before you use `tizenforge check --root`, `tizenforge setup` (root is its default), or `tizenforge ssh`.
- Some Android versions limit access to the local network for apps. If Termux cannot reach the TV, allow local network access for Termux in the settings of Android.
- The phone and the TV must be on the same network. A guest network or a VPN can block the connection, as on a Linux PC.
- `tizenforge power on` from standby needs root. Without root it uses Wake-on-LAN, which starts the `ip` command. Install `iproute2` for that path.
- `install` and `run` accept `--sign-dir FOLDER` (or `TV_SIGN_DIR`) for custom certificates, as on a Linux PC. See [Tizen versions](compatibility.md#tizen-versions) for TVs that need a custom certificate.
