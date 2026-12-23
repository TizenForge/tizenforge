# Run and install apps

- `tizenforge install <file>` installs an `.apk`, `.tpk` or `.wgt` file. It signs a package if necessary, as [Certificates](#certificates) describes.
- `tizenforge install <name>` downloads and installs one TizenForge package, for example `ssh-user` or `firewall`. The names are those of `tizenforge setup --with`. For `ssh`, it asks for `ssh-user` or `ssh-root`, and without a terminal it prints both commands and stops. `<name>@<version>` installs one release, also an older one, for example `atl@0.1.0`.
- `tizenforge install launcher` installs the Launcher without root. A change of the Home button needs root. With `--root` in a terminal, it asks if the Launcher becomes your home screen. Without root it prints the command for this.
- `tizenforge run <target>` builds, installs and starts an app. Add `--root` for its log, exit code and screenshots.
- `tizenforge uninstall <name or package ID>` uninstalls a package and its data without a backup. It accepts the names of `install`, for example `tizenforge uninstall ssh-user`. Another app needs its package ID. Firewall, System and each app that TizenForge System installed on the TV with its root helpers need root, and tizenforge uses it when the TV has it.
  - Before the uninstall of the Launcher, tizenforge makes Samsung Home the Home app again when the Launcher is the Home app. Without root, it resets the boot settings over SSH (User), and the TV resets the Home button itself. When SSH (User) or its Python 3 is missing, tizenforge shows a warning and asks before the removal.
  - System stays while its app Startup is the Home app. Use `tizenforge teardown` for it.
  - Before the uninstall of the Android runtime (`atl`), tizenforge shows the Android apps that need it, and asks in a terminal.

`log`, `run --installed` and `home set` accept the same names. In a terminal, the commands print a short result. In a pipe or with `--json`, they print JSON, as [Output](#output) describes.

These commands use SDB for package installs and starts. Commands that read files or the package database of the TV use SSH (Root): a Home change, logs, screenshots and stop. [Root](#root-and-autostart) describes the other root parts.

## Android apps

Android apps run on the TV through the Android Translation Layer (ATL). Each APK gets a wrapper TPK. Its package ID is the Android package name, for example `org.smarttube.stable`. All wrappers use the ATL runtime package `io.github.tizenforge.atl`. tizenforge finds an APK by its extension `.apk`. The file must be a ZIP file with `AndroidManifest.xml`, or tizenforge stops with an error.

A wrapper has its APK as `shared/res/app/<package ID>.apk`, and tizenforge finds the Android apps on the TV by this file. `tizenforge install` prints the package ID, and with `--json` it is in the field `package`.

`tizenforge install app.apk` makes the wrapper on the PC and installs it over SDB. This needs no root, no Nix and no other TizenForge package. For an app with split APKs, give the base APK first and then the splits. tizenforge does these steps:

1. It verifies the signature of the APK, and reads the installed apps and the free space of the TV.
2. It applies the same rules as TizenForge System. It refuses an APK without code for 32-bit ARM, an older version than the installed one, and an APK with another signer.
3. It installs the ATL runtime from the release when the TV has none. When the TV has an older version, it asks. It keeps an equal or newer version, so a build of a developer stays. Without `--root`, it cannot read the version, so it keeps the installed runtime. `tizenforge install atl` updates it. `tizenforge install atl@<version>` goes back to an older version.
4. It builds and signs the wrapper, and installs it.

Without `--root`, SDB shows only if the app and the runtime are on the TV. tizenforge then does not compare the version and the signer of an installed app, and it does not check the free space. For an update, it prints a message about this.

`tizenforge run` then starts the app. With `--root`, it also reads its logs, which include `art.log`.

### Build with Nix

`--build` builds the wrapper on the PC with Nix, for developers of ATL. tizenforge then does these steps:

1. It builds the wrapper TPK on the PC. The command is `nix build --no-link --print-out-paths --impure --expr '(builtins.getFlake "<atl>").lib.wrapApk { apk = /. + "<absolute path of the APK>"; }'`. The result must have one `.tpk` file. Its package ID is the Android package name.
2. It builds the ATL runtime with `nix build --no-link --print-out-paths <atl>#default`. The result has the runtime TPK and the file `unsigned/shared/res/build-id`.
3. It reads `/opt/usr/apps/io.github.tizenforge.atl/shared/res/build-id` on the TV. If the file is missing or has another value, it signs and installs the runtime TPK. Without `--root`, it cannot read the file and always installs the runtime.
4. It signs and installs the wrapper TPK like each other TPK. `tizenforge run` then starts the app and reads its logs, which include `art.log`.

`<atl>` is the flake reference of ATL. tizenforge takes it from `--atl`, then from the environment variable `TV_ATL`. The default is `github:tizenforge/android-translation-layer/tizen`. To use your checkout of ATL, set the reference to it, for example `--atl path:../android-translation-layer` or `TV_ATL=path:$HOME/src/android-translation-layer`. tizenforge makes a relative path absolute, because `builtins.getFlake` needs an absolute path. A plain path, for example `../android-translation-layer`, becomes `git+file://` when the folder is a Git checkout, and Nix then uses only the files that Git tracks. tizenforge does not have ATL as a flake input, because ATL uses tizenforge. It gives the reference to `nix build` when it runs. With `tizenforge run`, `--nix-args` also goes to the two ATL builds, for example `--nix-args '--override-input loader ../loader'`.

A build of the runtime that is equal to the build on the TV gives no install, so a second run of an APK installs only the wrapper.

## Root and autostart

An Android app install uses only SDB. A new service that starts with the TV needs a separate decision. This applies to named packages such as SSH (Root) and Firewall and to your own `.tpk` and `.wgt` files with a startup service.

The TV installer turns off autostart at each install. Only root can turn it back on.

- Without `--root`, a new install asks once before using root. Answer **y** to install with autostart or **n** to cancel. A refusal installs nothing.
- Without a terminal, the same request stops and prints two alternatives. Use `--root` to allow root or `--no-autostart` to install without enabling the service. SSH (Root) and Firewall need root to work.
- With `--root`, tizenforge asks in a terminal. In a script, `--autostart` or `--no-autostart` gives the answer.
- `ssh-user` works without autostart, so its install without `--root` does not ask. Its app starts the service, and Startup starts it with the TV when Startup is the Home app.
- An update keeps the present state. When autostart is off, an update needs no flag.

With autostart, tizenforge sets `app_onboot` and `app_autorestart` in the package database from the manifest of the `.tpk` or the `.wgt`, and starts the on-boot services at once. It does not start a service that the user turned off on the Startup page of the TizenForge app. A service with the metadata `http://tizenforge.github.io/metadata/on-boot` also starts without these flags when Startup is the Home app. `tizenforge run` never turns on autostart for a new package.

With `--root`, tizenforge also creates the data folder `/home/owner/apps_rw/<package>/data` of a package with a service, with owner `owner`, group `system_share`, mode `2755` and SMACK label `User::Pkg::<package>`. `install` fails when a service does not start, but it still starts the other services. It starts the Home app again when the install ended it.

Some packages work only with root, for example SSH (Root) and Firewall. With `--root`, tizenforge uses SSH (Root). When SSH (Root) is not ready, tizenforge can start the root setup after a question in a terminal. It then installs TizenForge Root and SSH (Root), shows the restart on the TV and waits for it. After the restart, it starts SSH (Root), turns on its autostart and continues. This does not install System or the Launcher, and the Home app stays unchanged. Without `--root`, it only warns when the firmware build is newer than 2026-11.

## Output

| Command | Terminal | Redirected standard output |
| --- | --- | --- |
| status, install, uninstall, home, run, key, screenshot, power, push, pull, vconf | Short summary by default. Use `--json` for the script format. | Preserve the JSON schema, including scalar strings, and exit status. |
| check, setup, teardown, report | Readable text with status words or symbols. | Plain text. No terminal color codes. |
| exec, ssh, log, lock | Preserve the command or log stream. | Preserve the command or log stream. |

Questions, download progress and diagnostics belong on standard error. JSON selection changes presentation only. It never grants permission. Keep the existing flags for unattended installation. Avoid redraws and color-only distinctions. Respect `NO_COLOR`.

## Certificates

tizenforge installs a signed package as it is. It signs an unsigned package with the folder in `TV_SIGN_DIR`, or with the public development certificates without it. The folder holds `author.p12`, `distributor.p12` and the file `password`. With `TV_SIGN_DIR`, tizenforge signs each package again. A TV that refuses the public certificates needs your own certificate for this TV. The Certificate Manager of Tizen Studio makes it. [Package signing](https://github.com/TizenForge/loader/blob/main/docs/signing.md#certificates) of loader describes the certificates.

## Test an app with `tizenforge run`

Run these commands from a project folder or give the path to a built app. Pick the command for your target.

```sh
tizenforge run .
tizenforge run . --dev
tizenforge run app.tpk
tizenforge run app.apk
tizenforge run org.example.slint --installed
```

A normal run uses Developer Mode. It starts the app and returns immediately. The JSON result has `root: false`, no exit code and no screenshots or logs. Use the remote to leave the app.

### How the target affects the run

- A flake builds with `nix build`. The output must contain one TPK. Use `--nix-args` for additional build arguments.
- For local changes, `--dev` runs the package’s development command. It builds with Cargo in the app’s `target` folder without LTO. If the flake uses Loader and Platform, it can use their neighboring checkouts without changing `flake.lock`.
- Pass a TPK directly. For a WGT, use `tizenforge install` first and run the installed package by ID. The CLI [signs the package](#certificates) when needed. A run does not enable autostart for a new service.
- For an APK, the CLI [builds a wrapper on the PC](#android-apps). To test a local runtime build, use `tizenforge run app.apk --build --atl path:../android-translation-layer`.
- With `--installed`, supply a package ID. The CLI skips the build and installation. If the package has a window and a service, it opens the window.

### Collect logs and screenshots

Use `--root` for a timed test, an exit code, logs, remote keys or screenshots. These features require root access on the TV.

```sh
tizenforge run --root app.tpk --seconds 10
tizenforge run --root ../platform/templates/slint --keys down,screenshot,back
```

1. The CLI starts the app or brings it to the front. It waits for the time set by `--seconds`.
2. While the app runs, `--keys` sends a sequence of remote keys, pauses in seconds and screenshot requests. Available keys are `up`, `down`, `left`, `right`, `enter`, `back`, `home` and `menu`.
3. If the sequence has no `screenshot`, the CLI attempts a capture. A service has no screenshot.
4. The CLI stops the app unless you pass `--keep`. It prints JSON and writes logs and screenshots to `--out`. The default directory is `$XDG_CACHE_HOME/tizenforge/run` or `~/.cache/tizenforge/run`.

## The result

The JSON object has `app`, `package`, `service`, `web`, `root`, `running`, `ended`, `exit_code`, `error`, `note`, `screenshots`, `log`, `host_log` and `art_log`. `app` is the app ID and `web` is `true` for a web app. `note` is present only in a run without `--root`, with a message that tizenforge cannot read the log, take screenshots, send keys or stop the app. `log` has the lines of the app log, `host_log` the lines of `host.log`, and `art_log` the lines of `art.log`. Only an ATL wrapper has `art_log`. tizenforge also writes the logs to `<app ID>.log`, `<app ID>.host.log` and `<app ID>.art.log` in the folder `--out`. [Logs](logs.md) describes the files and `tizenforge log`, which prints them at any time.

- `ended` is `itself`, `terminated`, `killed` or `crashed`. A non-web app that stopped itself or was terminated and has no exit code is `crashed`. After the stop, tizenforge waits up to 10 s until the process of the app is gone, because the app writes its exit code at its end.
- `exit_code` comes from the last line of the app log (`app: exit code <code>`) or of the host log (`host: the app returned <code>`). It is `null` if the app still runs or if neither log contains this line. A web app has no exit code, so its `exit_code` is always `null`.
- `error` is the error of a key step or of a screenshot, or `null`. After such an error, tizenforge skips the other steps, but it still stops the app, unless you gave `--keep`, and saves the logs.

tizenforge ends with 0 if `error` is `null` and one of these is true: the app ended with 0, the app still runs with `--keep`, or the TV started the app without root. For a web app, tizenforge ends with 0 if `error` is `null` and `ended` is `itself` or `terminated`. In all other cases, it ends with 1.

## Screenshots

For a native app, the screenshot needs the crate `tizenforge-window`, because the compositor cannot capture a GLES window. tizenforge makes the file `dump` in the data folder. The app writes the next frame to `frame.ppm` and deletes `dump`. If this does not happen in 10 s, the list `screenshots` is empty. An Android app draws a frame only when its screen changes, so for an Android app tizenforge then captures the screen with the compositor.

For a web app, tizenforge captures the screen with `enlightenment_info -dump_screen`. If the compositor writes no file in 10 s, the list `screenshots` is empty.

`tizenforge screenshot` takes a screenshot outside a run and changes no app. Without `--app`, it captures the screen with the compositor, so a GLES window can be black in the picture. With `--app <package>`, the running native app writes its own frame, as above. The default file is `~/.cache/tizenforge/screenshots/<time>.png`.

`tizenforge key <keys>` sends the keys of `--keys` outside a run, to the app that has the focus. It accepts the same keys, pauses and `screenshot`, and writes its screenshots to `~/.cache/tizenforge/key`.
