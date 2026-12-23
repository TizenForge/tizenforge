# TV access

- `tizenforge ssh [<args>]` runs `ssh` with the arguments, for example `tizenforge ssh df -h`. It needs SSH (User) or SSH (Root).
  - It connects as `root` when port 22 answers, and otherwise as `owner` on port 2222. `--root` or `--user` before the arguments selects one.
- `tizenforge exec --root <command>` runs one root shell command on the TV and exits with the exit code of the command. Give the commands as a string, because the TV refuses unsigned script files. [What the TV allows](https://github.com/TizenForge/loader/blob/main/docs/uep.md#executable-files) of loader describes the check.
- `tizenforge push --root <files> <folder>` copies local files to a folder on the TV.
- `tizenforge pull --root <remote> <local>` copies a file from the TV. It splits a large file in the TV staging folder, so the source folder can be read-only.

## Home app, vconf and power

- `tizenforge home get` prints the current Home app. With `--json` or in a pipe, it also prints the autostart and cold boot settings. When TizenForge Startup is the Home app, it also prints `chosen`, the app that Startup opens.
- `tizenforge home set <app>` makes an installed app the Home app. When Startup is the Home app, it changes `chosen`. `tizenforge home set --tv <app>` replaces Startup.
- `tizenforge vconf --root get <key>...` prints the type and value of each key.
- `tizenforge vconf --root set <type> <key> <value>...` writes one or more keys and reads them back. The types are `string`, `int`, `double` and `bool`.
- `tizenforge power on` sends Wake-on-LAN and waits for SDB. It uses `--mac`, then the neighbour table of the PC, then the last MAC address that it saved. If the TV is already on, tizenforge sends no packet. In standby the S90C ignores Wake-on-LAN while its network still answers. tizenforge then waits up to 1200 s until the network stops, and sends the packet after that. The network stopped after about 2 minutes in one measurement and after about 9 minutes in another.
- `tizenforge power --root off` presses the power key of the TV and waits up to 600 s until the TV no longer answers on the SDB port. After the key, the TV stays in standby while its services hold a standby lock. If the TV still answers at the end, tizenforge fails and shows the power state and the lock from the TV log. If the TV does not answer at the start, tizenforge presses no key.
- `tizenforge power --root reboot` reboots the TV, waits for the new boot, and checks that the Home app runs.

## Root requirements

tizenforge uses the `tizenforge-root-session` daemon for root commands. The daemon listens on the TV loopback and tizenforge reaches it through SDB `tcp:<port>`. tizenforge saves the session in the cache folder and reuses it while it answers with uid 0. tizenforge does not use the `SAMSUNG-TV-ROOT/1` agent for this.

TizenForge Root runs a persistent root service and writes a status file with a heartbeat. `tizenforge check` reads this file as the SDK user without root. A current heartbeat passes the root check. A stopped service gives a warning while the boot hook is present. `tizenforge check --root` also tries the temporary root session when the service is not active.

A command uses root only with `--root`. Without this flag, tizenforge does not start or use the root session. The one exception is `install`, which can ask in a terminal. The command `setup` uses root unless you give `--no-root`, and `reset` always needs root. A command marked "SDB" needs only Developer Mode. It uses the restricted SDB shell and the SDK user.

| Command | Access | Behavior |
| --- | --- | --- |
| `install` | SDB | tizenforge installs with `vd_appinstall`. `--root` permits the autostart of services, as [Root and autostart](run.md#root-and-autostart) describes. |
| `uninstall` | SDB | tizenforge uses `appcmd:appinfo` and `vd_appuninstall`. `vd_appuninstall` does not know the apps that the root helpers of TizenForge System installed, so they need `--root` for `pkgcmd -u`. Firewall needs `--root`, because it can keep WiFi off at the start of the TV. |
| `run` | SDB | tizenforge installs and starts the app. The log, exit code, keys, screenshots and stop need `--root`. |
| `home get` | SDB | tizenforge runs the helper as the SDK user and reads the choice of Startup. |
| `home set` | SDB | When Startup is the Home app, a change of the app that it opens needs `--root`. With `--tv`, the app replaces Startup without root. |
| `power on` | SDB | tizenforge reads `memory/pm/state` as the SDK user. It needs no access when the TV is off. |
| `check` | SDB | tizenforge tests the TV and installs nothing. `--root` tests the root service status and the temporary root session too. |
| `report` | SDB | `--root` adds the logs. |
| `lock`, `ssh` | None | tizenforge holds the local lock or runs `ssh`. |
| `setup` | Root | `setup --no-root` needs only SDB and leaves out the tools that need root. |
| `reset` | Root | This command has no `--root` flag. |
| `exec`, `push`, `pull` | Root | tizenforge uses the root session. |
| `vconf` | Root | tizenforge reads and writes vconf keys through the root session. |
| `screenshot`, `key`, `log` | Root | tizenforge reads the screen and the logs, and writes the key events, through the root session. |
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
