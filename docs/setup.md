# Set up a TV

`tizenforge setup` takes a Samsung TV with Developer Mode to a working TizenForge setup. It installs TizenForge System and Launcher, and it makes Startup, an app of System, the Home app. Startup opens the Launcher. `tizenforge setup --remove` makes Samsung Home the Home app again and removes what setup installed. `tizenforge reset` removes the TizenForge packages and their changes, also without a setup record. Setup normally uses root. For a TV without root, see [Set up without root](#set-up-without-root).

The project tested setup only on the Samsung S90C with Tizen 7.0 and the firmware `T-PTMCDEUC-2000.2`. Setup checks each step on the TV, so a TV that does not work stops at a clear step, and you can roll back.

## Before you start

1. Connect the PC and the TV to the same network. Find the IP address of the PC, for example with `ip -4 addr`.
2. On the TV, open Apps. Type `1 2 3 4 5` on the remote. The Developer Mode dialog opens.
3. Set Developer Mode to On. Enter the IP address of the PC as Host PC IP. Select OK.
4. Restart the TV. Standby is not a restart: hold the power button of the remote until the logo shows, or disconnect the power for 30 seconds.
5. Find the IP address of the TV in Settings, General, Network, Network Status, IP Settings.

## Check the connection

Try `tizenforge check` first. It uses SDB without installing an app. If you want full setup, `tizenforge check --root` also tests root access. [Read the result](compatibility.md#read-the-result) before you continue. Neither check tests the certificate.

## Run setup

```sh
tizenforge setup 192.0.2.50
```

Without an address, tizenforge uses `TV_HOST`, then the address that setup saved before, and then it asks for the address. After the SDB check, tizenforge saves the address in `~/.config/tizenforge/host`. The other commands use this file when `TV_HOST` is not set.

Setup has three parts:

1. It connects to the TV on port 26101, reads the model, the Tizen version and the firmware (`info`), and gets root (`root`). The root session starts in memory. It installs nothing, and a restart of the TV removes it. When the connection fails, setup names the cause and the fix. Then you can try again or type another address. See [Connection problems](#connection-problems).
   Before it uses root, setup does the checks of `tizenforge check`. They need no root and install nothing. They test the commands and the upload over SDB, the TV version, the installer, .NET, the free space, the clock, the screen and the libraries that TizenForge uses. An unknown firmware, a wrong clock and standby only give a warning. A failed check shows how to correct the problem.
2. It asks for the optional packages. Then it shows all steps and asks before it starts.
3. It does the steps without more questions, unless a step fails. A long step prints a line every 30 seconds.

The third part has these steps, in this order:

1. `system`, `system-root`, `launcher`: install TizenForge System, its root helpers and Launcher. System also works without `system-root`, with [these limits](https://github.com/TizenForge/system#root-helpers).
2. `home`: make Startup the Home app. Startup opens the Launcher.
3. The optional packages that you select: `firewall`, `ssh-user`, `ssh-root`, `python3`, `strace` and `atl`.

For the optional packages, type their numbers or names, for example `2 5`. When a package needs TizenForge SSH, setup asks which of the two SSH packages it adds. `--with firewall,ssh-root` selects packages without a question, and `--with none` selects no more packages. With `--with`, also name the SSH package that a tool needs, for example `--with ssh-user,strace`.

To add packages later, run `tizenforge setup` again, or for example `tizenforge setup --with atl`. The packages of the earlier setup stay selected.

These are the optional packages:

- `firewall` is TizenForge Firewall. Only the apps that you allow get network access.
- `ssh-user` is SSH (User), an SSH server with SFTP on port 2222. Its shells run as `owner`, without root. `tizenforge install ssh-user` also installs it on a TV without root.
- `ssh-root` is SSH (Root), the same server on port 22. Its shells run as `root` and have full control of the TV. Usually you need only one of the two packages.
  - Setup copies no key. Open the app SSH (User) or SSH (Root) on the TV, select `Pair a device`, run `tizenforge ssh` and type the code from the TV.
  - For a script, `--ssh-key FILE` copies a public key file and adds the step `ssh-user-keys` or `ssh-root-keys`.
- `python3` adds Python 3 with pip to TizenForge SSH. It needs `ssh-user` or `ssh-root`.
- `strace` adds strace to TizenForge SSH. It needs `ssh-user` or `ssh-root`.
- `atl` is the ATL runtime for Android apps. `tizenforge install app.apk` also installs it when necessary.

Setup does not offer the [add-ons](https://github.com/TizenForge/addons). Their README shows how to install one with `--with`.

`--dry-run` shows the steps and does nothing on the TV. `--yes` answers the questions: it starts without a confirmation and it adds no optional package unless `--with` names it.

## Set up without root

```sh
tizenforge setup --no-root
```

This setup never uses root. It installs System and Launcher, makes Startup the Home app and offers only the tools that need no root, for example `ssh-user` and `atl`. It does not install `system-root`, so System has [these limits](https://github.com/TizenForge/system#root-helpers). Developer Mode must stay on, because System uses SDB for the installation of apps on the TV. No TV test of this setup exists yet.

- When a normal setup cannot get root, it offers `c` to continue without root. A script must give `--no-root`.
- Startup starts the services. The TV itself does not start them at boot.
- To test the Home app, setup opens Startup, because only root can press the Home key.
- `--ssh-key` needs root. Pair a device with the app SSH (User) instead.
- The setup record keeps this choice, so `tizenforge setup --remove` also works without root. On another PC, add `--no-root`.
- A later `tizenforge setup` with root adds `system-root`.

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

Setup records each step and each change in `~/.local/state/tizenforge/setup/<address>.json`. `XDG_STATE_HOME` changes the folder. The record has the versions that were installed before setup, the Home app before setup and the cold boot setting. A second run reads the record. It checks the steps that are done again and continues at the first step that is not done. If the record belongs to another TV, setup stops.

## Remove TizenForge

```sh
tizenforge setup --remove
tizenforge setup --remove --all
```

`--remove` reverts the changes of setup, the newest first.

- It uninstalls each package that setup installed. A package that was installed before setup stays installed.
- It makes Samsung Home the Home app, also when another app was the Home app before setup.

`--all` also uninstalls the TizenForge packages of the setup list that setup did not install. It asks first, because the removal deletes the data of these apps. `--yes` confirms without a question. `--dry-run` shows the steps.

The removal of TizenForge Firewall also deletes its active rules. If you remove Firewall in the menu of the TV while it is On, the rules stay until the next restart.

## Go back to Samsung Home

```sh
tizenforge reset --dry-run
tizenforge reset
```

`tizenforge reset` removes the TizenForge packages and their changes from the TV. It does not remove the boot hook of TizenForge Root. If you use that app, select `Remove access` in it and restart the TV before the reset. Reset does not need the setup record, so it also works after a manual install or on a TV that another PC set up. It gets root first, then it does these steps:

1. It makes Samsung Home the Home app again. This also sets the automatic start of Smart Hub back. When the setup record has the cold boot setting from before setup, reset sets it back too.
2. It waits until TizenForge System (Root) gives the remote controls back to the TV.
3. It uninstalls all packages with an ID that starts with `io.github.tizenforge.`: the Android apps if you agree, the optional packages, the ATL runtime, the Launcher, System (Root) and System. This also stops the services of System, the keys service and TizenForge SSH.
4. It deletes the firewall chain `TF_FIREWALL` and its rules for IPv4 and IPv6. The option `wifi waits` of the firewall sets `AutoConnect=false` in saved WiFi profiles and names them in `/var/lib/connman/tizenforge-firewall.wifi`. When that list exists, the reset sets `AutoConnect=true` again in these profiles and deletes the list. It does this also when the firewall was removed from the TV menu before the reset.
5. It stops the TizenForge processes that remain.
6. It deletes the staging folders of tizenforge on the TV, and `/opt/usr/tizenforge`. That folder holds the package signing keys that `install-keys.sh` of System put on the TV. Only the installer of System (Root) uses them, so they go with System. Run `install-keys.sh` again after a new setup.
7. It stops the root session of tizenforge and deletes its folder.

Reset finds the Android apps by the file `shared/res/app/<package ID>.apk` in each package. It lists them and asks about them in a separate question. `--apps` removes them without this question. Without them, the ATL runtime is gone, so these apps do not start.

Reset asks before it starts, because the removal deletes the data of the apps, for example the Launcher settings and the SSH keys. `--yes` confirms without a question. `--dry-run` shows the list and removes nothing, but it also needs root. Reset does not change Developer Mode.

After the reset, tizenforge checks the TV: Samsung Home must be the Home app, and no TizenForge package, firewall chain, copy of the remote controls, process or staging folder must remain. It prints each change that it could not undo. A restart of the TV removes the firewall rules and the copies of the remote controls that remain. Reset also deletes the setup record of the TV on the PC.

## Package sources

By default, setup downloads the `<package id>.tpk` files of the GitHub release of each package, with the version that this tizenforge pins. It checks each file with the `SHA256SUMS` file of the release, and it keeps the files in `~/.cache/tizenforge/packages`.

- `--from-source` builds each package from its pinned flake. This needs Nix.
- `--flake NAME=REF` builds one package from a flake, for example `--flake launcher=path:../launcher`.

- `--packages FOLDER` installs the `<package id>.tpk` files of a folder. tizenforge keeps the signature of a signed file and signs an unsigned file with the public development certificates.

The SSH tools come from the release of TizenForge SSH, and `--from-source` builds them from its flake.

Setup installs a package again only when the version on the TV is different.

## Connection problems

When the connection fails, setup names the cause:

- No answer on port 26101: the TV is off, the address is wrong, or Developer Mode is off. Turn on Developer Mode as above.
- The TV refuses the connection: Developer Mode is on, but the TV does not allow this PC. Enter the IP address of this PC as Host PC IP. Some apps set it to `127.0.0.1` or to another PC. Then restart the TV.
- The TV answers, but it ends the SDB connection: another program or PC uses SDB, or the TV does not allow this PC. The TV allows only one SDB connection. Close Tizen Studio and other SDB programs, and run `sdb kill-server`.
- With a right-to-left menu language, the TV can keep the Host PC IP in the reverse order, for example `2.2.0.192` for `192.0.2.2`. Set the menu language to English, and enter the address again.

After a change of the Developer Mode settings, the TV needs a restart. Standby is not a restart.

## Report a problem

```sh
tizenforge report
```

`tizenforge report` writes `tizenforge-report-<time>.md` in the current folder. `--out FILE` sets another file. The report has:

- the tizenforge version and the operating system of the PC;
- the setup record;
- the model, the Tizen version and the firmware of the TV;
- the TizenForge packages and their versions, and the Home app;
- the results of `tizenforge check`;
- with `--root`, the last lines of the log files of the TizenForge packages, of the package installer and of the kernel.

tizenforge removes the TV address, the DUID, MAC addresses, IP addresses, email addresses, the user name, the host name of the PC and the home folder. Read the file before you send it. Attach it to a new issue at https://github.com/TizenForge/tizenforge/issues.
