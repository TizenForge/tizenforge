# TV access

- `tizenforge ssh [<args>]` runs `ssh` with the arguments, for example `tizenforge ssh df -h`. It needs SSH (User) or SSH (Root).
  - It connects as `root` when port 22 answers, and otherwise as `owner` on port 2222. `--root` or `--user` before the arguments selects one.
- `tizenforge exec <command>` runs one root shell command on the TV and exits with the exit code of the command. Give the commands as a string, because the TV refuses unsigned script files. [What the TV allows](https://github.com/TizenForge/loader/blob/main/docs/uep.md#executable-files) of loader describes the check.
- `tizenforge push <files> <folder>` copies local files to a folder on the TV.
- `tizenforge pull <remote> <local>` copies a file from the TV. It splits a large file in the TV staging folder, so the source folder can be read-only.

## Home app, vconf and power

The TV has two Home settings. The Home button setting selects the app that the Home button opens, and only root can write it. The start setting selects the app that the TV opens at its start. It has three vconf keys, and the owner can write them over SSH (User) without root.

- `tizenforge home` prints both settings. With `--json` or in a pipe, it prints the values of the TV. When TizenForge Startup is the Home app, it also prints `chosen`, the app that Startup opens.
- `tizenforge home set <app>` changes both settings and needs root. `<app>` is a tool name, an app ID or `samsung`. When Startup is the Home app, the command changes `chosen`. `tizenforge home set --tv <app>` replaces Startup.
- `tizenforge home set --boot <app>` changes only the start setting and needs no root. With `samsung`, the TV opens Samsung Home at its start.
- `tizenforge vconf get <key>...` prints the type and value of each key.
- `tizenforge vconf set <type> <key> <value>...` writes one or more keys and reads them back. The types are `string`, `int`, `double` and `bool`.
- `tizenforge power on` turns the TV on and waits for SDB. It needs no root. It uses `--mac`, then the neighbour table of the PC, then the last MAC address that it saved for Wake-on-LAN. If the TV is already on, tizenforge does nothing. In standby the S90C ignores Wake-on-LAN while its network still answers. When SSH (Root) works, tizenforge turns the TV on from standby through its power service, which takes a few seconds. If this fails, it waits up to 1200 s until the network stops, and sends Wake-on-LAN after that. When the TV does not answer, it sends Wake-on-LAN at once. Without root and with the TV in standby, tizenforge cannot detect the state. Wait until the TV no longer answers, or use the remote. The network stopped after about 2 minutes in one measurement and after about 9 minutes in another.
- `tizenforge power off` presses the power key of the TV and waits up to 60 s until the TV is in standby or no longer answers. In standby the network can still answer for many minutes, because the services of the TV hold a standby lock. `tizenforge power on` works in this state. If the TV is not in standby at the end, tizenforge fails and shows the power state and the lock from the TV log. If the TV is already in standby or does not answer at the start, tizenforge presses no key.
- `tizenforge power reboot` reboots the TV, waits for the new boot, and checks that the Home app runs.

## Root requirements

Root commands and file transfers use SSH (Root) on port 22. tizenforge runs the local `ssh` command and keeps its host key in the usual `known_hosts` file. When the TV host key changes, tizenforge prints the `ssh-keygen -R` command. The TV runs the background TizenForge Root service on `/run/tizenforge-root.sock`; TV apps use it to obtain a non-owner context.

TizenForge Root runs a background root service and writes a status file with a heartbeat. `tizenforge check --root` reads this file and the boot script over SSH (Root). A current heartbeat passes the root check. A stopped service gives a warning while the boot script is present. The command also tests SSH (Root).

The first root setup installs TizenForge Root, System, System (Root), Launcher, Python 3 and SSH (Root) over SDB. The host CLI writes a marker and starts the helper owner app `<prefix>.root.bootstrap` over SDB. The app writes the boot script through the SDB sync write and sets Startup as the boot Home app with the shared boot keys. It stages the chosen public keys in the SDK folder for SSH (Root). Then the TV must restart, and setup waits for this. After the restart the boot script starts the root service, and Startup starts SSH (Root) and the other boot services. The second part of setup sets the Home key, enables the autostart flags and copies the keys to the SSH packages. Setup uses the public keys in `~/.ssh` or `--ssh-key FILE`. Pair a device in the SSH app only to add another key.

The table below gives the access that each command uses. Without root, tizenforge uses only fixed SDB services (`appcmd`, `vd_appinstall`, `vd_appuninstall`, `sync` SEND, STAT and LIST, and status queries such as `getduid`), never the patched appinstall command injection or the SDK user. A command marked "SDB" needs only Developer Mode.

| Command | Access | Behavior |
| --- | --- | --- |
| `install` | SDB or Root | An APK, TPK or WGT installs with `vd_appinstall`. For an APK without `--root`, `sync` STAT and `appcmd:appinfo` show if the runtime and the app are on the TV. `--root` allows service startup flags and data folder preparation over SSH (Root), as [Root and autostart](run.md#root-and-autostart) describes. Reinstalling SSH (Root) starts its service with `appcmd` before it continues. |
| `uninstall` | SDB or Root | tizenforge uses `appcmd:appinfo`, `shell:0 applist`, `sync` STAT and `vd_appuninstall`. `vd_appuninstall` does not know the apps that the root helpers of TizenForge System installed, so they need root for `pkgcmd -u`. Firewall needs root, because it can keep WiFi off at the start of the TV. System needs root to restore the Home app. The Launcher does not: tizenforge resets the boot settings of the Home app over SSH (User), and the TV resets the Home button itself. |
| `run` | SDB or Root | Without `--root`, tizenforge installs an installed TPK and starts the app with SDB services. The log, exit code, keys, screenshots and stop need `--root`. |
| `status` | SDB, SSH (User) or Root | tizenforge reads the installed tools and the Android apps. SSH and Python 3 add the Home settings, and root adds the versions and the firmware. |
| `home` | SSH (User) or Root | tizenforge runs the Python 3 helper over SSH. |
| `home set --boot` | SSH (User) or Root | The helper writes the three vconf keys of the start setting. |
| `home set` | Root | tizenforge changes the Home app through the Python 3 helper over SSH (Root). It needs the `python3` package of TizenForge SSH. |
| `power on` | None or Root | tizenforge sends Wake-on-LAN when the TV does not answer. When the TV has root, it also reads `memory/pm/state` over SSH (Root) to detect standby while the network still answers, and turns the TV on over SSH. |
| `check` | SDB and Root | Without `--root`, tizenforge installs the probe app over SDB, runs it, removes it and checks the TV facts, libraries and Rust programs. With `--root`, it runs the full checks over SSH (Root), including the root service status and SSH (Root). |
| `report` | SDB | `--root` adds the logs of TizenForge packages and Android apps, the installer log and `dmesg`. Without root the report explains the USB log copy (`tizenforge-logs`). |
| `lock`, `ssh` | None | tizenforge holds the local lock or runs `ssh`. |
| `setup` | Root, SDB or SSH (User) | A setup without root installs packages over SDB and copies the keys to SSH (User). Steps that read TV files need SSH (Root). |
| `teardown` | Root or SDB | It uses SSH (Root) when it works. For a setup without root, it installs the Teardown app over SDB, and this app resets the boot Home keys. A full teardown or `--all` needs SSH (Root). |
| `exec`, `push`, `pull` | Root | tizenforge uses SSH (Root). `push` writes as root with the requested mode. |
| `vconf` | Root | tizenforge reads and writes vconf keys through SSH (Root). |
| `screenshot`, `key`, `log` | Root | tizenforge reads the screen and the logs, and writes the key events, through SSH (Root). |
| `power off`, `power reboot` | Root | tizenforge sends the power key, or reboots the TV and checks the Home app. |

## Exclusive access

Each tizenforge command that uses the TV takes a local lock for its full duration, so two tizenforge processes never use the SDB link at the same time. Other TizenForge tools that use `tizenforge-sdb` take the same lock. If another process holds the lock, tizenforge prints its PID and its command, and waits until the lock is free.

A job of more than one command needs the TV for its full duration. For example, another process must not install an app between the install and the screenshot of your job. Run such a job with `tizenforge lock`:

```
tizenforge lock -- ./job.sh
tizenforge lock -- sh -c 'tizenforge install app.tpk && tizenforge run --root --installed org.example.app'
```

tizenforge takes the lock, runs the command, and releases the lock when the command ends. The tizenforge commands in the job do not wait for the lock, because the lock belongs to their job. A different process still waits.

Without its root helpers, TizenForge System on the TV also uses the SDB connection, to change the Home app of the TV and to install Android apps. The lock of the PC does not cover this. Do not run a tizenforge command while the TV does such a change.

The lock cannot stay held by mistake:

- The lock is a kernel `flock`. The kernel releases it when `tizenforge lock` ends for any reason, also after `kill -9`.
- There is no command that releases the lock. The lock lasts as long as the command.
- If `tizenforge lock` is killed, the kernel stops its command with `SIGTERM`. The job does not continue without the lock.
- A process that the job started in the background does not keep the lock after the job ends. If it calls tizenforge later, it waits for the lock like any other process.

tizenforge does not wait when the holder of the lock is one of its parent processes. `tizenforge lock` sets `TIZENFORGE_LOCK` to its own PID for its command. A script can use `[ "$TIZENFORGE_LOCK" = "$PPID" ]` to find out if `tizenforge lock` started it.

`tizenforge lock` ends with the exit code of its command, or with 128 plus the signal number if a signal stops the command. tizenforge forwards `SIGINT`, `SIGTERM` and `SIGHUP` to the command.
