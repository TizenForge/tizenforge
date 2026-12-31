# What works on a Samsung TV

We tested a Samsung S90C with Tizen 7.0 and firmware `T-PTMCDEUC-2000.2` and `T-PTMCDEUC-2005.3` (build 2026-11-13). Other models and firmware versions remain unverified. The PC tool runs on Linux for x86_64 or aarch64. On an Android phone, see [Run from an Android phone](termux.md). The TV runs 32-bit ARM code.

## Tizen versions

This table lists the reports we have. Untested means that nobody has reported a working setup or a failure yet. The 0.2.3 release does not include the open changes named below.

| Tizen | State | Evidence and limits |
| --- | --- | --- |
| 3 | Host-only root flow in main. No working report. | The CLI in main has the `tizen-3-host` flow, which needs root and runs on the host, for Tizen 3 to 4. See the [signed setup plan](setup-plan.md#signed-setup-plan). The 0.2.3 release does not include it. A Tizen 3 user on 0.2.3 saw the probe app fail ([#6 comment](https://github.com/TizenForge/tizenforge/issues/6#issuecomment-8126291912)). |
| 4 | Untested. | The `tizen-4-plus` flow starts at Tizen 4.0. See the [signed setup plan](setup-plan.md#signed-setup-plan). |
| 5.0 | Works with two open fixes. | On a UE49RU8005 with `T-MSMDEUC-1510.0`, a build with [#7](https://github.com/TizenForge/tizenforge/pull/7) and [loader#1](https://github.com/TizenForge/loader/pull/1) passes `check`, and Nuvio runs. TiviMate fails to launch ([#8](https://github.com/TizenForge/tizenforge/issues/8)). On 0.2.3 the probe app timed out and the apps did not launch ([#8](https://github.com/TizenForge/tizenforge/issues/8)). |
| 5.5 | Blocked by the check. | On a UA43T5310AKXXL, `check` stops at the .NET runtime: "The TV has no supported .NET runtime." ([#12](https://github.com/TizenForge/tizenforge/issues/12)). |
| 6 | Untested. | No reports. |
| 7.0 | Tested baseline. | Samsung S90C, firmware `T-PTMCDEUC-2000.2` and `T-PTMCDEUC-2005.3` (build 2026-11-13). |
| 8 | Untested. | No reports. |
| 9.0 | Check and setup fail with a custom certificate. | On a Smart Monitor M7 M70F, the TV refuses the probe app with `Invalid certificate chain` while a Launcher installed with the Samsung Partner certificate worked. `check` and `setup` in 0.2.3 do not read `TV_SIGN_DIR`. [PR #17, open,](https://github.com/TizenForge/tizenforge/pull/17) adds `--sign-dir` to both ([#13](https://github.com/TizenForge/tizenforge/issues/13)). |
| 10 | Apps install but exit when opened. | On a DU8300, setup and APK install ran; the apps exit on click ([#5](https://github.com/TizenForge/tizenforge/issues/5)). [ATL #2, open,](https://github.com/TizenForge/android-translation-layer/pull/2) keeps native libraries when `extractNativeLibs` is false. [PR #18, open,](https://github.com/TizenForge/tizenforge/pull/18) adds Android app logs to `report`. |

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
| Launcher alone | With System removed, switching Home in both directions and updating Launcher worked. Launcher opened after a restart. After a stop, it reopened with one press of Home. Home control uses the TizenForge root TFR1 helper when root is available. Without root, the Home key opens Samsung Home. |
| Check | A check over SDB ran the probe app and removed it. The probe checked the libraries and functions of Rust programs and TV facts such as firmware, free space and the .NET runtime. A unit test covers failure of root alone. |
| SSH installation | The interactive accept and cancel paths and the noninteractive prompt path were tested on the TV. |
| Full setup | On the tested firmware versions, a second setup kept installed packages and restored the missing strace package. Newer firmware blocks the SDK command shell, so TizenForge uses SSH (Root) for file reads and commands. |
| Add-ons | HDMI Passthrough still needs a receiver test. USB Ethernet still needs an adapter test. |

Use the [Android guide](run.md#android-apps) for package requirements. A successful check alone cannot establish that an app will sign in or play protected video.

## Disconnect your PC

Remove any apps you no longer want before disconnecting. For full setup, follow [Remove TizenForge](setup.md#remove-tizenforge). Open the Developer Mode dialog again, set it to Off and restart the TV. Turning off Developer Mode does not uninstall apps.

The CLI saves the TV address in `~/.config/tizenforge/host`. Remove that file to forget it. Keep the [setup record](setup.md#the-record) if you still need to undo setup.
