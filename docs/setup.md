# Set up a TV

`tizenforge setup` takes a Samsung TV with Developer Mode to a working TizenForge setup. It installs TizenForge System and Launcher, and it makes Startup, an app of System, the Home app. Startup opens the Launcher. Setup normally uses root. `tizenforge teardown` removes TizenForge and restores Samsung Home. For a TV without root, see [Set up without root](#set-up-without-root).

The project tested setup on the Samsung S90C with Tizen 7.0 and the firmware `T-PTMCDEUC-2000.2` and `T-PTMCDEUC-2005.3` (build 2026-11-13). Setup checks each step on the TV, so a TV that does not work stops at a clear step, and you can roll back.

## Before you start

1. Connect the PC and the TV to the same network. Find the IP address of the PC, for example with `ip -4 addr`.
2. On the TV, open Apps. Type `1 2 3 4 5` on the remote. The Developer Mode dialog opens.
3. Set Developer Mode to On. Enter the IP address of the PC as Host PC IP. Select OK.
4. Restart the TV. Standby is not a restart: hold the power button of the remote until the logo shows.
5. Find the IP address of the TV in Settings, General, Network, Network Status, IP Settings.

## Check the connection

This step is optional, because setup checks the TV itself. To see if the TV can run TizenForge before you install something, run `tizenforge check`. It uses SDB, installs a small probe app, runs it and removes it again. The probe app checks that the libraries and functions of TizenForge apps load, and it reads TV facts that SDB cannot read. It changes no TV setting. After setup, `tizenforge check --root` also tests root access. [Read the result](compatibility.md#read-the-result). Neither check tests the certificate.

## Run setup

```sh
tizenforge setup 192.0.2.50
```

Without an address, tizenforge uses `TV_HOST`, then the address that setup saved before, and then it asks for the address. After the SDB check, tizenforge saves the address in `~/.config/tizenforge/host`. The other commands use this file when `TV_HOST` is not set.

Setup has three parts:

1. It connects to the TV on port 26101, reads the model, the Tizen version and the firmware (`info`), and prepares root (`root-access`). The first run installs the root packages over SDB and sets Startup as the boot Home app. Then you must restart the TV once, and setup opens TizenForge Root on the TV, which also asks for the restart. In a terminal, setup waits for the restart and continues by itself; without a terminal, it ends before the restart and you run the same command again. After the restart, setup finishes root setup. It copies your SSH public keys, so there is no pairing step. When the connection fails, setup names the cause and the fix, and you can try again or type another address. See [Connection problems](#connection-problems).
   Before it uses root, setup does the SDB checks of `tizenforge check` that need no app: the SDB services and the installer. This step installs nothing. After the questions and the confirmation, setup installs the probe app through SDB, runs it and removes it again before the package steps. The probe app loads the system libraries and functions of TizenForge apps in the owner context, and it reads TV facts that SDB cannot read. If the probe app fails, setup stops before it installs any TizenForge package. When SSH (Root) works, `tizenforge check --root` tests the full list over SSH. A firmware build newer than 2026-11, a wrong clock and standby only give a warning. A failed check shows how to correct the problem.
   The Root app selects the installation method for the TV. A build before 2026-11 uses the archive or debug menu method. Firmware in the physmap allowlist uses physmap. Other firmware uses the SDB sync race as the fallback. The archive, debug menu and physmap methods run as root and save the vendor boot hook backup. If a selected method fails, the app tries the SDB sync race.
2. It shows what it installs, asks for the public keys and asks before it starts. On the first run with root, this happens before the restart, so setup needs no more answers after it.
3. It does the steps without more questions, unless a step fails. A long step and the wait for the restart print a line every 30 seconds.

With root, the third part has these steps, in this order:

1. `root`, `system`, `system-root`, `launcher`: install TizenForge Root, TizenForge System, its root helpers and Launcher. System also works without `system-root`, with [these limits](https://github.com/TizenForge/system#root-helpers).
2. `ssh-root`, `python3`, `strace`: install SSH (Root) and the development tools. tizenforge uses SSH (Root) for root commands, and the Home helper needs Python 3.
3. `home`: make Startup the Home app. Startup opens the Launcher.
4. The optional packages that you select with `--with`.

The first setup with root shows a short summary. A later plan shows the packages that are already on the TV in one line. `--dry-run` shows each step.

Setup does not ask about optional packages. It names these two at the end:

- `firewall` is TizenForge Firewall. Only the apps that you allow get network access. It needs root. `tizenforge install firewall` installs it.
- `ssh-user` is SSH (User), an SSH server with SFTP on port 2222, for development. Its shells run as `owner`, without root. `tizenforge install ssh-user` installs it.

To install them during setup, use `--with firewall,ssh-user`. `--with` also accepts these packages:

- `atl` is the ATL runtime for Android apps. `tizenforge install app.apk` installs it when it is missing.
- `python3` and `strace` are the development tools for SSH sessions. Setup installs them with each SSH package. To remove one, run for example `tizenforge uninstall strace`.
- `ssh-root` is SSH (Root), the SSH server on port 22. Its shells run as `root` and have full control of the TV. A setup with root always installs it.

To add packages later, run for example `tizenforge setup --with firewall`. The packages of the earlier setup stay selected.

Setup copies the public keys in `~/.ssh` (`id_ed25519.pub`, `id_ecdsa.pub`, `id_rsa.pub`) to SSH (Root) and SSH (User). In a terminal, it lists the keys before the first step and asks for their numbers, for example `1 2`. Press Enter for all keys. When no key exists, setup shows the `ssh-keygen` command and offers to create a key. For a script, `--ssh-key FILE` selects a public key file without a question. After setup, run `tizenforge ssh --root` or `tizenforge ssh --user`.

A new SSH package has a new host key. When setup installs an SSH package, it removes the old host key of the TV from `~/.ssh/known_hosts`. When the host key is different at a later connection, tizenforge asks in a terminal before it removes the old key.

Setup does not offer the [add-ons](https://github.com/TizenForge/addons). Their README shows how to install one with `--with`.

`--dry-run` shows the steps and does nothing on the TV. `--yes` answers the questions: it starts without a confirmation and uses all public keys that it finds.

## Set up from a script or an agent

Setup needs no terminal. Give all answers as options:

```sh
tizenforge setup 192.0.2.50 --yes --with firewall,ssh-user --ssh-key ~/.ssh/id_ed25519.pub --on-failure stop
```

Without `--ssh-key`, setup copies all public keys that it finds in `~/.ssh`. The exit code gives the result:

| Exit code | Meaning |
| --- | --- |
| 0 | Setup is complete. |
| 1 | Setup stopped. The output gives the cause. |
| 2 | An option is wrong. |
| 3 | The first part is complete. A person must hold the power button of the remote until the TV restarts. Then run the same command again. |

## Set up without root

```sh
tizenforge setup --no-root
```

This setup never uses root. It installs System and Launcher. To add SSH (User), use `--with ssh-user`. SSH (User) brings the development tools `python3` and `strace`. Setup does not install `system-root`, so System has [these limits](https://github.com/TizenForge/system#root-helpers). Developer Mode must stay on, because System uses SDB for the installation of apps on the TV. Package version and service checks need SSH (Root). The Home app stays unchanged during setup, and setup opens the Launcher at the end. Without root, the Home key always opens Samsung Home, see [Home change](https://github.com/TizenForge/system/blob/main/docs/home.md#home-change).

- When a normal setup cannot get root, it offers `c` to continue without root. A script must give `--no-root`.
- Startup starts the services. The TV itself does not start them at boot.
- Run `tizenforge setup` with root to make Startup the Home app.
- `--ssh-key FILE` works without root for SSH (User). Setup stages the key in the SDK folder and starts the SSH (User) service.
- The setup record keeps this choice, so `tizenforge teardown` also works without root and without SSH.
- A later `tizenforge setup` with root adds `system-root` and changes the Home app.

## See the state of the TV

```sh
tizenforge status
```

To read a TV other than the saved one, add its address, for example `tizenforge status 192.0.2.50`.

`tizenforge status` shows the TV, the root access, both [Home settings](tv-access.md#home-app-vconf-and-power), the progress of setup, the installed tools and the Android apps. It changes nothing.

## Checks

After each step, setup does a check on the TV:

- A package must be in the package database, and its services that start at boot must run.
- For `home`, the Home app must be Startup, and Startup must open the Launcher. Setup closes the Launcher, presses the Home key and waits until the Launcher runs.
- For `ssh-root`, port 22 of the TV must answer, and for `ssh-user`, port 2222. With keys, `ssh` must log in as `root` or as `owner`.

When a check fails, setup prints the error and asks what to do:

- `t` tries the step again.
- `c` continues with the next step. The record marks the step as accepted.
- `s` stops. A second `tizenforge setup` continues at the failed step.
- `r` rolls back all changes of setup.

Without a terminal, setup stops. `--on-failure continue`, `--on-failure stop` and `--on-failure rollback` select the answer before the start. After a failure of root, `--on-failure continue` stops too.

## The record

Setup records each step and each change in `~/.local/state/tizenforge/setup/<address>.json`. `XDG_STATE_HOME` changes the folder. The record has the versions that were installed before setup and the Home app before setup. A second run reads the record. It checks the steps that are done again and continues at the first step that is not done. If the record belongs to another TV, setup stops.

## Update TizenForge

Download the new `tizenforge` and run `tizenforge setup` again. Setup updates each package that is older than the version that this tizenforge pins. The settings of the apps stay.

### Update from version 0.1.0

The same command updates a TV with version 0.1.0. You do not have to remove anything first.

- Setup removes the old package `io.github.tizenforge.sshd` after a question, because SSH (Root) replaces it on the same port. It copies the public keys of this PC to SSH (Root). Pair your other computers again.
- Version 0.1.0 had root only until a restart of the TV. The new root is persistent, so setup asks for one restart.
- Setup does not update the 240p Test Suite, which is no longer in the setup list. It stays on the TV.

Use tizenforge 0.2.2 or later. The versions 0.2.0 and 0.2.1 can leave old packages on the TV. Setup of a later version also corrects this.

## Remove TizenForge

```sh
tizenforge teardown --dry-run
tizenforge teardown
tizenforge teardown --all
```

`tizenforge teardown` removes TizenForge from the TV and restores Samsung Home. It uses SSH (Root) when it works. For a setup without root, it uses SDB and the Teardown app. Restart the TV after the teardown.

With a setup record, the teardown restores the state before setup:

- It uninstalls each package that setup installed. A package that was installed before setup stays installed.
- It restores the Home app from before setup when that app is installed, and makes Samsung Home the Home app otherwise. The TV then starts with this app. For Samsung Home, the teardown uses the default start values of the TV and not the values from before setup.
- Without root, it installs TizenForge Teardown, a small app that runs as `owner`. The app makes Samsung Home the start app again and deletes the files of tizenforge on the TV. The teardown removes the app at the end. It stops before it removes a package when the Home key opens another app, because only root can change that.

Without a setup record, it removes all TizenForge packages and their changes. `--all` also removes TizenForge packages that existed before setup. It is the full removal, also when the setup record exists.

The teardown finds the Android apps by the file `shared/res/app/<package ID>.apk` in each package. It lists them and asks about them in a separate question. `--apps` removes them without this question. Without them, the ATL runtime is gone, so these apps do not start.

It asks before it starts, because the removal deletes the data of the apps, for example the Launcher settings and the SSH keys. `--yes` confirms without a question. `--dry-run` shows the list and removes nothing. It does not change Developer Mode.

With root, the teardown does these steps:

1. It restores the Home app and makes it the start app of the TV.
2. It waits until TizenForge System (Root) gives the remote controls back to the TV.
3. It uninstalls the TizenForge packages: the Android apps if you agree, the optional packages, the ATL runtime, the Launcher, System (Root) and System. This also stops the services of System, the keys service and TizenForge SSH.
4. It deletes the firewall chain `TF_FIREWALL` and its rules for IPv4 and IPv6. The option `wifi waits` of the firewall sets `AutoConnect=false` in saved WiFi profiles and names them in `/var/lib/connman/tizenforge-firewall.wifi`. When that list exists, the teardown sets `AutoConnect=true` again in these profiles and deletes the list. It does this also when the firewall was removed from the TV menu before the teardown.
5. It stops the TizenForge processes that remain.
6. It deletes the staging folders of tizenforge on the TV, and `/opt/usr/tizenforge` when System is removed. That folder holds the package signing keys that `install-keys.sh` of System put on the TV. Run `install-keys.sh` again after a new setup.
7. It restores the vendor boot script of TizenForge Root before it removes the root package. It removes Python 3, Root and SSH (Root) last, because the teardown needs them. When a step fails, they stay for the next teardown.

The preview has the groups removed, restored and kept, and the Android apps. `--dry-run` also names the files that go. When the TV has no TizenForge package, the teardown says so and ends.

After the teardown, tizenforge checks the TV: the Home app must be the target Home app, and no removed package, firewall chain, copy of the remote controls, process or staging folder must remain. It prints each change that it could not undo. A restart of the TV removes the firewall rules and the copies of the remote controls that remain. The teardown deletes the setup record of the TV on the PC.

The removal of TizenForge Firewall also deletes its active rules. If you remove Firewall in the menu of the TV while it is On, the rules stay until the next restart.

## Package sources

By default, setup downloads the `<package id>.tpk` files of the GitHub release of each package, with the version that this tizenforge pins. It checks each file with the `SHA256SUMS` file of the release, and it keeps the files in `~/.cache/tizenforge/packages`.

- `--from-source` builds each package from its pinned flake. This needs Nix.
- `--flake NAME=REF` builds one package from a flake, for example `--flake launcher=path:../launcher`.

- `--packages FOLDER` installs the `<package id>.tpk` files of a folder. tizenforge keeps the signature of a signed file and signs an unsigned file with the public development certificates.

The SSH tools come from the release of TizenForge SSH, and `--from-source` builds them from its flake.

Setup installs a package again only when the version on the TV is different.

## Signed setup plan

The repository publishes `setup-plan.json`, a signed plan of the package releases, features, compatibility rules and ordered setup steps. The public copy is at `https://raw.githubusercontent.com/TizenForge/tizenforge/main/setup-plan.json`. The CLI and TV-Store use the same plan and the same action vocabulary. The plan keeps release facts, order, restart steps and post-install actions. Package presentation and app-local facts stay in the package manifests.

Verify the shipped plan on the PC with:

```sh
tizenforge setup-plan setup-plan.json
```

The TV-Store path runs the Tizen 4+ flow with a user-confirmed restart and resume. It refuses Tizen 3 setup and tells the user to run the CLI. Teardown and deep recovery stay with the CLI and the package UIs. Read [Signed setup plan](setup-plan.md) for the envelope, signature, action vocabulary, executor contract and conformance tests.

## Connection problems

When the connection fails, setup names the cause:

- No answer on port 26101: the TV is off, the address is wrong, or Developer Mode is off. Turn on Developer Mode as above.
- The TV refuses the connection: Developer Mode is on, but the TV does not allow this PC. Enter the IP address of this PC as Host PC IP. Some apps set it to `127.0.0.1` or to another PC. Then restart the TV.
- The TV answers, but it ends the SDB connection: another program or PC uses SDB, or the TV does not allow this PC. The TV allows only one SDB connection. Close Tizen Studio and other SDB programs, and run `sdb kill-server`.
- With a right-to-left menu language, the TV can keep the Host PC IP in the reverse order, for example `2.2.0.192` for `192.0.2.2`. Set the menu language to English, and enter the address again.

### Set up through a tunnel

The address can be a tunnel on this PC, for example `127.0.0.1`. A setup without root needs only port 26101. A setup with root also needs port 22 of the TV, because it uses SSH (Root) after the restart. Setup stops before the installation when the tunnel does not forward port 22. Linux lets only root listen on port 22 by default. A route to the network of the TV, for example a VPN, needs no tunnel.

### After a change of Developer Mode

After a change of the Developer Mode settings, the TV needs a restart. Standby is not a restart.

## Report a problem

```sh
tizenforge report
```

`tizenforge report` writes `tizenforge-report-<time>.md` in the current folder. `--out FILE` sets another file. The report has:

- the tizenforge version and the operating system of the PC;
- the setup record;
- the model, the Tizen version, the firmware version and the build date of the TV;
- the TizenForge packages and their versions, and the Home app;
- the results of `tizenforge check`, which installs the probe app briefly and removes it;
- with `--root`, the last lines of the log files of the TizenForge packages and the Android apps, of the package installer and of the kernel;
- without `--root`, the steps to copy the app logs to a USB drive with the folder `tizenforge-logs` and the list of Android apps on the TV.

tizenforge removes the TV address, the DUID, MAC addresses, IP addresses, email addresses, the user name, the host name of the PC and the home folder. Read the file before you send it. Attach it to a new issue at https://github.com/TizenForge/tizenforge/issues.
