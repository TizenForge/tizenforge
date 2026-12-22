# Logs

`tizenforge log` prints the log files of an app, the kernel log and the platform log of the TV. It needs root on the TV.

```sh
tizenforge log --root org.example.hello                    # the last 100 lines of each log file of the app
tizenforge log --root org.example.hello --lines 500 --follow
tizenforge log --root --kernel --lines 300                 # the kernel log
tizenforge log --root --dlog                               # the platform log, when the TV allows it
tizenforge log --root --dlog -- -v time APP_FW             # dlogutil with your arguments
```

## The log files of an app

`tizenforge log --root <package>` takes the package ID of an installed app. It reads these files in the data folder `/home/owner/apps_rw/<package>/data`:

- `host.log` is the log of the TizenForge Loader. It has the start of the app, the `elf:` lines of the loaded libraries and the exit code.
- `<app ID>.log` is the log of the app. The crate `tizenforge-app` writes it. If this file does not exist, tizenforge reads the newest other `.log` file in the folder.
- `art.log` is the log of ART, ATL and the Android app. Only an ATL wrapper has it. tizenforge reads it for a package with the file `shared/res/app/<package ID>.apk`, which marks a wrapper.

When the command prints more than one file, a header `==> <file> <==` comes before the lines of each file. `--lines` sets the number of last lines of each file. The default is 100. If the folder has no log file, tizenforge prints a note to standard error.

`tizenforge run` reads the same files with the same code. It puts the lines in `log`, `host_log` and, for an ATL wrapper, `art_log` of its result.

## Follow a log

With `--follow`, tizenforge prints the new lines of each file until you press Ctrl-C. The TV has no `timeout` command, so tizenforge does not start a process on the TV that runs for a long time. It reads the new bytes of each file once each second, with one short root command. When you stop tizenforge, no process stays on the TV. A file that becomes shorter is a new file, for example after a log rotation, and tizenforge prints it from the start.

A follow takes the TV lock only for each read. Other tizenforge commands can use the TV between two reads, so you can follow a log in one terminal and run `tizenforge run --root` in another one.

## The kernel log

`tizenforge log --root --kernel` prints the last lines of `dmesg`. With `--follow`, it reads `dmesg` once each second and prints the lines after the last line that it printed.

The kernel log shows the address of a crash, because the log of the app does not have it. [Crash diagnosis](https://github.com/TizenForge/loader/blob/main/docs/crashes.md) of loader describes how to find the function from the `PC:` line of the kernel log and the `elf:` lines of `host.log`.

## The platform log

`tizenforge log --root --dlog` runs `dlogutil` on the TV. Without arguments, it runs `dlogutil -d -t <lines>`, which prints the last lines and ends. Give your own arguments after `--`. The command ends after 300 s, so do not give arguments that make `dlogutil` wait for new lines. `--follow` and `--dlog` do not go together.

Some TVs turn off the platform log. On the Samsung S90C, the file `/opt/etc/disable_dlogutil` exists, and `dlogutil` then prints nothing. tizenforge finds this file and stops with an error that names the file. If `dlogutil` prints no lines for another reason, tizenforge prints a note to standard error.
