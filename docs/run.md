# Run and install apps

- `tizenforge install <file>` installs an `.apk`, `.tpk` or `.wgt` file. It signs a package if necessary, as [Certificates](#certificates) describes.
- `tizenforge install <name>` downloads and installs one TizenForge package, for example `ssh` or `firewall`. The names are those of `tizenforge setup --with`, and `ssh` is `sshd`. `<name>@<version>` installs one release, also an older one, for example `atl@0.1.0`.
- `tizenforge install launcher` installs the Launcher without root. In a terminal, it asks if the Launcher becomes your home screen. In a script, it prints the command for this.
- `tizenforge run <target>` builds, installs and starts an app. Add `--root` for its log, exit code and screenshots.
- `tizenforge uninstall <pkg>` uninstalls a package without a backup. Apps that TizenForge System installed on the TV and Firewall need `--root`.

These commands use only SDB. They need root only for the parts that [Root](#root-and-autostart) describes.

## Android apps

Android apps run on the TV through the Android Translation Layer (ATL). Each APK gets a wrapper TPK. Its package ID is the Android package name, for example `org.smarttube.stable`. All wrappers use the ATL runtime package `io.github.tizenforge.atl`. tizenforge finds an APK by its extension `.apk`. The file must be a ZIP file with `AndroidManifest.xml`, or tizenforge stops with an error.

A wrapper has its APK as `shared/res/app/<package ID>.apk`, and tizenforge finds the Android apps on the TV by this file. `tizenforge install` prints the package ID in the field `package` of its JSON output.

`tizenforge install app.apk` makes the wrapper on the PC and installs it over SDB. This needs no root, no Nix and no other TizenForge package. For an app with split APKs, give the base APK first and then the splits. tizenforge does these steps:

1. It verifies the signature of the APK, and reads the installed apps and the free space of the TV.
2. It applies the same rules as TizenForge System. It refuses an APK without code for 32-bit ARM, an older version than the installed one, and an APK with another signer.
3. It installs the ATL runtime from the release when the TV has none. When the TV has an older version, it asks. It keeps an equal or newer version, so a build of a developer stays. `tizenforge install atl@<version>` goes back to an older version.
4. It builds and signs the wrapper, and installs it.

`tizenforge run` then starts the app. With `--root`, it also reads its logs, which include `art.log`.

### Build with Nix

`--build` builds the wrapper on the PC with Nix, for developers of ATL. tizenforge then does these steps:

1. It builds the wrapper TPK on the PC. The command is `nix build --no-link --print-out-paths --impure --expr '(builtins.getFlake "<atl>").lib.wrapApk { apk = /. + "<absolute path of the APK>"; }'`. The result must have one `.tpk` file. Its package ID is the Android package name.
2. It builds the ATL runtime with `nix build --no-link --print-out-paths <atl>#default`. The result has the runtime TPK and the file `unsigned/shared/res/build-id`.
3. It reads `/opt/usr/apps/io.github.tizenforge.atl/shared/res/build-id` on the TV. If the file is missing or has another value, it signs and installs the runtime TPK.
4. It signs and installs the wrapper TPK like each other TPK. `tizenforge run` then starts the app and reads its logs, which include `art.log`.

`<atl>` is the flake reference of ATL. tizenforge takes it from `--atl`, then from the environment variable `TV_ATL`. The default is `github:tizenforge/android-translation-layer/tizen`. To use your checkout of ATL, set the reference to it, for example `--atl path:../android-translation-layer` or `TV_ATL=path:$HOME/src/android-translation-layer`. tizenforge makes a relative path absolute, because `builtins.getFlake` needs an absolute path. A plain path, for example `../android-translation-layer`, becomes `git+file://` when the folder is a Git checkout, and Nix then uses only the files that Git tracks. tizenforge does not have ATL as a flake input, because ATL uses tizenforge. It gives the reference to `nix build` when it runs. With `tizenforge run`, `--nix-args` also goes to the two ATL builds, for example `--nix-args '--override-input loader ../loader'`.

A build of the runtime that is equal to the build on the TV gives no install, so a second run of an APK installs only the wrapper.

## Root and autostart

A normal Android install uses the developer connection. A new service that starts with the TV needs a separate decision. This applies to named packages such as SSH and Firewall and to your own `.tpk` and `.wgt` files with a startup service.

The TV installer turns off autostart at each install. Only root can turn it back on.

- Without `--root`, a new install asks once before using root. Answer **y** to install with autostart or **n** to cancel. A refusal installs nothing.
- Without a terminal, the same request stops and prints two alternatives. Use `--root` to allow root or `--no-autostart` to install without enabling the service. SSH and Firewall need root to work.
- With `--root`, tizenforge asks in a terminal. In a script, `--autostart` or `--no-autostart` gives the answer.
- An update keeps the present state. When autostart is off, an update needs no flag.

With autostart, tizenforge sets `app_onboot` and `app_autorestart` in the package database from the manifest of the `.tpk` or the `.wgt`, and starts the on-boot services at once. It does not start a service that the user turned off on the Startup page of the TizenForge app. A service with the metadata `http://tizenforge.github.io/metadata/on-boot` also starts without these flags when Startup is the Home app. `tizenforge run` never turns on autostart for a new package.

With `--root`, tizenforge also creates the data folder `/home/owner/apps_rw/<package>/data` of a package with a service, with owner `owner`, group `system_share`, mode `2755` and SMACK label `User::Pkg::<package>`. `install` fails when a service does not start, but it still starts the other services. It starts the Home app again when the install ended it.

Some packages work only with root, for example SSH and Firewall. With `--root`, tizenforge tries to get root before the download, and it installs nothing when this fails. Without `--root`, it only warns when the project did not test the firmware.

## Certificates

tizenforge installs a signed package as it is. It signs an unsigned package with the folder in `TV_SIGN_DIR`, or with the public development certificates without it. The folder holds `author.p12`, `distributor.p12` and the file `password`. With `TV_SIGN_DIR`, tizenforge signs each package again. A TV that refuses the public certificates needs your own certificate for this TV. The Certificate Manager of Tizen Studio makes it. [Package signing](https://github.com/TizenForge/loader/blob/main/docs/signing.md#certificates) of loader describes the certificates.

## Test an app with `tizenforge run`

`tizenforge run` tests one app with one command:

```sh
tizenforge run .                                        # the default package of this flake
tizenforge run . --dev                                  # a fast build with cargo, for a change of the code
tizenforge run --root ../platform/templates/slint --keys down,screenshot,back   # with remote keys
tizenforge run app.tpk --seconds 10                     # a built package
tizenforge run app.apk                                           # an Android app
tizenforge run app.apk --build --atl path:../android-translation-layer   # an Android app built with Nix
tizenforge run org.example.hello --installed --keep     # the installed app, which stays open
```

The command does these steps:

1. If the target is a flake reference, it builds it with `nix build`. The result must have one `.tpk` file. `--nix-args` gives more arguments to `nix build`. With `--dev`, it runs the `dev` command of the package instead. This command builds with cargo in the `target` folder of the app, without LTO. When the folders `loader` and `platform` are beside the app and are inputs of its flake, the build uses them in place of the locked revisions, and it does not change `flake.lock`. A path to a `.tpk` file is used as it is. System installs an `.apk` file, or with `--build` tizenforge builds the wrapper TPK, as [Android apps](#android-apps) describes.
2. It signs the package if necessary, as [Certificates](#certificates) describes, and installs it with `vd_appinstall`. Unlike `tizenforge install`, it does not start the Home application or the on-boot services of the package.
3. It starts the app with `appcmd:runapp` and waits `--seconds`. An app that already runs comes to the front.
4. It does the steps of `--keys`: a remote key, a pause in seconds or `screenshot`. The keys are `up`, `down`, `left`, `right`, `enter`, `back`, `home` and `menu`. It sends a key only while the app runs.
5. It takes a screenshot if `--keys` has no `screenshot`. A service gives no screenshot.
6. It stops the app, or it lets the app run with `--keep`.
7. It prints a JSON object and writes the logs and the screenshots to the folder `--out`. The default folder is `run` in the cache folder of tizenforge, `$XDG_CACHE_HOME/tizenforge/run` or `~/.cache/tizenforge/run`.

With `--installed`, the target is the ID of an installed `.tpk` or `.wgt` package, and tizenforge does not do the steps 1 and 2. tizenforge gets the app from the package database. If the package has a window app and a service, tizenforge starts the window app.

tizenforge installs and starts an app as `tizen install` and `tizen run` of Tizen Studio do. It pushes the package to `/home/owner/share/tmp/sdk_tools/tmp`, installs it with `vd_appinstall` in the restricted SDB shell and starts it with the SDB service `appcmd:runapp`. These steps need only Developer Mode. Without `--root`, `run` only installs and starts the app, and the result has `root: false`. The log, the exit code, the keys, the screenshots and the stop need `--root`.

## The result

The JSON object has `app`, `package`, `service`, `web`, `root`, `running`, `ended`, `exit_code`, `error`, `note`, `screenshots`, `log`, `host_log` and `art_log`. `app` is the app ID and `web` is `true` for a web app. `note` is present only when the TV has no root, with a message that tizenforge cannot read the log, take screenshots, send keys or stop the app. `log` has the lines of the app log, `host_log` the lines of `host.log`, and `art_log` the lines of `art.log`. Only an ATL wrapper has `art_log`. tizenforge also writes the logs to `<app ID>.log`, `<app ID>.host.log` and `<app ID>.art.log` in the folder `--out`. [Logs](logs.md) describes the files and `tizenforge log`, which prints them at any time.

- `ended` is `itself`, `terminated`, `killed` or `crashed`. A non-web app that stopped itself or was terminated and has no exit code is `crashed`. After the stop, tizenforge waits up to 10 s until the process of the app is gone, because the app writes its exit code at its end.
- `exit_code` comes from the last line of the app log (`app: exit code <code>`) or of the host log (`host: the app returned <code>`). It is `null` if the app still runs or if neither log contains this line. A web app has no exit code, so its `exit_code` is always `null`.
- `error` is the error of a key step or of a screenshot, or `null`. After such an error, tizenforge skips the other steps, but it still does the steps 6 and 7.

tizenforge ends with 0 if `error` is `null` and one of these is true: the app ended with 0, the app still runs with `--keep`, or the TV started the app without root. For a web app, tizenforge ends with 0 if `error` is `null` and `ended` is `itself` or `terminated`. In all other cases, it ends with 1.

## Screenshots

For a native app, the screenshot needs the crate `tizenforge-window`, because the compositor cannot capture a GLES window. tizenforge makes the file `dump` in the data folder. The app writes the next frame to `frame.ppm` and deletes `dump`. If this does not happen in 10 s, the list `screenshots` is empty. An Android app draws a frame only when its screen changes, so for an Android app tizenforge then captures the screen with the compositor.

For a web app, tizenforge captures the screen with `enlightenment_info -dump_screen`. If the compositor writes no file in 10 s, the list `screenshots` is empty.

`tizenforge screenshot --root` takes a screenshot outside a run and changes no app. Without `--app`, it captures the screen with the compositor, so a GLES window can be black in the picture. With `--app <package>`, the running native app writes its own frame, as above. The default file is `~/.cache/tizenforge/screenshots/<time>.png`.

`tizenforge key <keys>` sends the keys of `--keys` outside a run, to the app that has the focus. It accepts the same keys, pauses and `screenshot`, and writes its screenshots to `~/.cache/tizenforge/key`.
