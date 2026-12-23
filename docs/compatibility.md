# What works on a Samsung TV

We tested a Samsung S90C with Tizen 7.0 and firmware `T-PTMCDEUC-2000.2` and `T-PTMCDEUC-2005.3` (build 2026-11-13). Other models and firmware versions remain unverified. The PC tool runs on Linux for x86_64 or aarch64. The TV runs 32-bit ARM code.

## Read the result

Turn on [Developer Mode](setup.md#before-you-start) before running the check. This changes a TV setting. The standard check installs the probe app through SDB, runs it and removes it again. It changes no TV setting.

| Result | What to do |
| --- | --- |
| Ready | Try one compatible app. The check cannot tell whether the TV will accept its certificate. |
| Ready, with warnings | Read each warning. For example, a firmware build newer than 2026-11 can trigger a warning. |
| Not supported | Stop and review the failed checks. |
| The connection fails | Check both addresses, restart the TV and follow the [connection guide](setup.md#connection-problems). |

For SSH (Root), Firewall or full setup with root, use `tizenforge check --root`. The check reads the status file of the background TizenForge Root service over SSH (Root). It also tests SSH (Root) on port 22. The certificate remains untested. If only root fails, the command returns exit code 1. The Android checks passed, so you can still try a compatible app. Skip the features that need root.

## What we have tested

| Area | Evidence and limits |
| --- | --- |
| Android apps | SmartTube ran on the test TV. Most app tests did not include signing in. Google Play Services and 64-bit-only builds are unsupported. |
| Launcher alone | With System removed, switching Home in both directions and updating Launcher worked. Launcher opened after a restart. After a stop, it reopened with one press of Home. Home control uses the TizenForge root TFR1 helper when root is available. Without root, System uses the redirect method. |
| Check | A check over SDB ran the probe app and removed it. The probe checked the libraries and functions of Rust programs and TV facts such as firmware, free space and the .NET runtime. A unit test covers failure of root alone. |
| SSH installation | The interactive accept and cancel paths and the noninteractive prompt path were tested on the TV. |
| Full setup | On the tested firmware versions, a second setup kept installed packages and restored the missing strace package. Newer firmware blocks the SDK command shell, so TizenForge uses SSH (Root) for file reads and commands. |
| Add-ons | HDMI Passthrough still needs a receiver test. USB Ethernet still needs an adapter test. |

Use the [Android guide](run.md#android-apps) for package requirements. A successful check alone cannot establish that an app will sign in or play protected video.

## Disconnect your PC

Remove any apps you no longer want before disconnecting. For full setup, follow [Remove TizenForge](setup.md#remove-tizenforge). Open the Developer Mode dialog again, set it to Off and restart the TV. Turning off Developer Mode does not uninstall apps.

The CLI saves the TV address in `~/.config/tizenforge/host`. Remove that file to forget it. Keep the [setup record](setup.md#the-record) if you still need to undo setup.
