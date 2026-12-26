# Signed setup plan

A signed setup plan is the shared setup contract for the CLI and TV-Store. It pins the package release facts, the feature selections, the ordered steps and the compatibility rules. Both executables verify the signature before they read the plan or change the TV. The crate `crates/tizenforge-setup-plan` holds the schema, the signature code, the generic reference executor and the conformance tests.

## Files

- `setup-plan.json` is the shipped signed envelope. It sits at the repository root. The published copy is at `https://raw.githubusercontent.com/TizenForge/tizenforge/main/setup-plan.json`.
- `crates/tizenforge-setup-plan/examples/setup-plan.payload.json` is the unsigned source payload of the shipped plan.
- `crates/tizenforge-setup-plan/schema/setup-plan.schema.json` is the JSON schema version 1 of the payload.
- `crates/tizenforge-setup-plan/keys/tizenforge-developer.der` is the embedded SPKI DER public key.
- `crates/tizenforge-setup-plan/tests/fixtures` holds the shared conformance test plans.
- `crates/tizenforge-setup-plan/src/bin/setup-plan.rs` is the maintainer signing and verification tool.

## Envelope and signature

The envelope has these fields:

- `format`: the value `tizenforge-setup-plan-envelope`.
- `format_version`: the value `1`. An executor refuses a newer value.
- `algorithm`: the value `rsa-pkcs1v15-sha512`. An executor refuses any other value.
- `key_id`: the value `sha256:<SPKI SHA-256>`, with 64 lowercase hexadecimal digits.
- `payload_sha256`: the SHA-256 of the canonical payload bytes as 64 hexadecimal digits.
- `signature`: the RSA PKCS#1 v1.5 SHA-512 signature as lowercase hexadecimal text.
- `payload`: the plan payload JSON object.

The canonical payload has no whitespace. Its object keys are sorted in byte order at all levels. Strings use standard JSON escaping and numbers use their shortest JSON form. The signature covers the bytes of the ASCII text `tizenforge-setup-plan-v1\n` followed by the canonical payload bytes.

The signature tool and the executors use this verification order:

1. Check that the envelope is a JSON object, that `format` matches and that `format_version` is not newer than 1.
2. Check that `algorithm` is `rsa-pkcs1v15-sha512` and that `key_id` is in the trust store.
3. Parse the envelope fields.
4. Compute the canonical payload bytes and check `payload_sha256`.
5. Verify the RSA signature with the trusted key.
6. Check the payload `schema` and `schema_version`. A newer schema version stops before any step or action parse.
7. Scan every step for an unknown action type and every condition for an unknown condition type.
8. Parse the typed payload with the schema of this crate and validate all references, ranges and fields.

The payload holds `publisher`, `plan_version`, `generated_at` as a UTC timestamp with seconds, `packages`, `features`, `flows` and `recovery`. Each package fact holds its own `sha256`.

## Trust and key rotation

The crate embeds the TizenForge public developer author key. The key ID is `sha256:cff31d190078fd8d6dbb234f1def81673fbd77fdbc2fc8590b774d648d628d11`. The certificate fingerprint is `57:A4:8D:46:86:B3:1A:8C:87:CE:94:A8:7A:F6:D8:DA:01:3F:C1:6B:20:B2:AA:26:53:0F:23:E0:1E:6E:72:CD` and its subject is `CN=developer`. The source key pair is `../loader/nix/sign/certificates/author.p12` with the password `developer`.

The initial trust set trusts only this key. A new signing key needs a new release of the executor with the new public key in its trust store. Keep the old key in the trust store while old plans remain valid. A key that is not in the trust store gives `UnknownKeyId`.

The test key in `tests/keys` exists only for the conformance tests. Never use it to sign a published plan.

## Plan model

The plan has these parts:

- `packages` holds the release facts of each TPK: `name`, package `id`, `version`, `source` as a URL or file, `sha256`, `min_tizen`, `architectures`, `requires_root`, `requires_system`, `provides`, `requires`, `requires_any`, `conflicts`, `optional` and `tool`.
- `features` holds named selections with stable IDs such as `ssh-root` and `full`. A feature holds `includes` for other features, `packages`, and `requires` for feature IDs or package names.
- `flows` holds one compatibility range each. A flow has `compatibility`, `store_policy`, `host_only`, `capabilities`, `default_features` and ordered `steps`.
- `recovery` names the owner of teardown and deep recovery. Setup flows do not include teardown steps. Both fields have the value `cli-and-package-ui` in the shipped plan.

A compatibility range has an inclusive `min_tizen`, an optional exclusive `max_tizen_exclusive` and an optional `architectures` list. An empty architecture list allows all architectures. Versions compare as dot-separated numbers, so `7.0` is later than `4.0` and `3.0` equal to `3`.

A step has a stable `id`, a `title`, an `action` and an optional `when` condition. Conditions are `always`, `feature-selected`, `package-selected`, `all`, `any`, `not`, `tizen-at-least` and `tizen-below`.

The shared action vocabulary is:

- `preflight`: checks `device-info`, `compatibility`, `developer-mode`, `sdb`, `certificates`, `free-space` with `min_bytes`, `installed-packages`, `root-state`, `tfr1-state`, `probe` and `home-app`.
- `install-package`: installs a package fact with `autostart` as `on` or `off`. The executor skips the install when the installed version is equal or newer.
- `launch-app`: starts an app ID. `hidden` marks a hidden app.
- `wait`: sleeps for `seconds` with a reason.
- `require-restart`: asks the user to confirm a restart. The executor stops with `AwaitingRestart` and never restarts the TV.
- `verify-root-service`: waits for the root service with a timeout.
- `verify-service`: checks a package service, port and optional login with a timeout.
- `verify-package`: checks an installed package.
- `set-home` and `verify-home`: change or check the Home app ID.
- `start-service`: starts a package service.
- `user-action`: asks the user for an action on the TV. Kinds are `ssh-pairing` and `manual`.
- `host-only`: runs a named host operation with parameters. Only the CLI context can run it.

## Manifest metadata and plan split

`crates/tizenforge/src/setup/manifest.json` stays the manifest metadata source. It holds the presentation and app-local facts: package titles, the `about` and `ask` text for the optional questions, the local tool names, repository names and attributes. Each package TPK own manifest holds its UI app ID, service app IDs, on-boot entries and privileges.

The signed setup plan holds the cross-package facts: release pins with URLs and SHA-256 values, Tizen and architecture limits, root and System capabilities, conflicts and dependencies, feature selections, step order, conditions, restart steps, service checks, Home steps and user actions. The executor for the CLI and the executor for TV-Store read these facts from the plan. They do not hardcode TizenForge package IDs or package order.

Update both the manifest and the plan when a release changes a package version. Regenerate and sign the plan after the manifest change.

## Compatibility and store policy

A flow has one of three store policies:

- `supported`: TV-Store can run the flow.
- `redirect-to-cli`: TV-Store refuses the flow and tells the user to run the CLI setup.
- `unsupported`: TV-Store refuses the flow and names the supported path.

A host-only flow has `host_only: true` and a store policy other than `supported`. TV-Store returns `StoreExecutionUnsupported` for a host-only flow or for a flow with a policy other than `supported`. It does this after the device probe selects the flow and before feature resolution or any step. TV-Store also refuses a `host-only` action as a deeper check.

The shipped Tizen 4+ flow `tizen-4-plus` uses `store_policy: supported` and covers Tizen 4.0 and later on `armv7` and `aarch64`. Its order is preflight, optional root bootstrap for the selected root package, Root package install and verification, hidden bootstrap app launch, wait for the hook, user-confirmed restart, resume with the root service check, System, System Root, Launcher, SSH (Root), pairing, tools, Startup as Home, then the optional Firewall and SSH (User) packages. Every root bootstrap step uses the condition `package-selected root`. A feature selection without root skips those steps.

The shipped Tizen 3 flow `tizen-3-host` uses `min_tizen: 3.0`, `max_tizen_exclusive: 4.0`, `host_only: true`, `store_policy: redirect-to-cli` and `capabilities: ["root", "tfr1"]`. It runs on the host with the CLI. Its steps are preflight, host operations for SDB `appcmd`, the rootinject systemd user unit, `jpmsd` and `rootd`, TFR1 and the read-only vfs binds, then SSH (Root) as the first TPK with its development tools, host copy of SSH keys, service start and service check. TV-Store refuses this flow and redirects the user to the CLI. TV-Store can still show the installed state and open the package UIs. Teardown and deep recovery stay with the CLI and the package UIs.

## Executor contract

`tizenforge_setup_plan::execute` takes a `VerifiedPlan`, `ExecuteOptions` and a `Backend` of five traits:

- `DeviceProbe::probe` returns `DeviceInfo`: model, Tizen version, firmware, architecture, Developer Mode, SDB, certificates, free bytes, Home app, installed packages, existing capabilities and probe state.
- `Installer::installed_version`, `fetch` and `install` handle the TPK files. `fetch` returns the location and the SHA-256 of the fetched bytes.
- `DeviceActions` launches apps, verifies packages and services, sets and checks Home, starts services and runs host-only operations.
- `Prompt::confirm_restart` returns the user answer. `Prompt::user_action` returns `Completed` or `Incomplete`.
- `Clock::sleep` implements the `wait` action.

The executor selects the one flow whose Tizen range and architecture include the device. It resolves the selected features to the feature closure and the package dependency closure. It checks `requires`, `requires_any`, `requires_root`, `requires_system`, capabilities, conflicts and package compatibility. A missing capability, a conflict, an unknown feature or an incompatible package stops the run.

The executor checks every fetched package SHA-256 against the package fact before it calls `install`. A mismatch stops the run with `HashMismatch`. An installed package version that is equal or newer skips the fetch and install. The report records `AlreadyInstalled` for it.

Before a step, the executor evaluates its `when` condition with the selected features, the needed packages and the device Tizen version. A false condition records the step as skipped.

A `require-restart` step calls `Prompt::confirm_restart`. A false answer stops with `Stopped` and `RestartDeclined`, and the state does not move past the step. A true answer records the restart step as complete and returns `AwaitingRestart` with `ExecutionState`. The state holds the plan version, flow ID, feature selection, needed packages, next step index, completed steps, skipped steps and the awaiting restart data. The crate has no reboot function. The user restarts the TV. The caller persists the state as JSON and passes it as `resume` on the next run.

On resume, the executor checks the state format version, plan version, flow ID, step position, restart alignment, feature closure and package closure. A mismatch gives `InvalidResumeState`. The executor starts at `next_step` and does not repeat the earlier steps or the restart question. The next plan step checks the root service after the restart.

An incomplete user action stops with `Stopped` and `UserActionIncomplete`. Every executor error stops the run. The executor never continues after an unknown action, an unknown condition, a schema mismatch or a failed check.

## CLI and TV-Store use

The CLI uses the crate to verify and inspect a plan with this command:

```sh
tizenforge setup-plan setup-plan.json
```

The CLI implements the host-only Tizen 3 flow with the plan steps and the TizenForge root backend. The Tizen 4+ flow runs through the existing CLI setup flow. TV-Store implements the same backend traits for its own flow.

TV-Store uses the same verification and the same executor traits. It implements the device actions in the store app and its loopback SDB path. It must not copy PC SSH keys. Pairing steps use the `ssh-pairing` user action so the SSH UI on the TV can pair the device. TV-Store refuses Tizen 3 setup with the `redirect-to-cli` error.

The shipped plan was checked against the local release cache of 2026-12-26. It covers Root 0.2.0, System and System (Root) 0.2.3, Launcher 0.2.0, SSH (Root), SSH (User) and the tools 0.2.0, and Firewall 0.2.0. ATL 0.2.3 and addons 0.2.0 have no cached `SHA256SUMS` in this workspace, so they are not in the shipped plan. Add them after their release checksums are available and sign a new plan.

## Conformance tests

Run the crate tests with:

```sh
cargo test -p tizenforge-setup-plan
```

The shared fixtures are `plan-minimal.payload.json`, `plan-unknown-action.payload.json`, `plan-newer-schema.payload.json`, `plan-missing-capability.payload.json` and `plan-conflict.payload.json`. The conformance test suite covers:

- the shipped plan signature, key ID, package facts, flow order and Tizen 3 host-only steps;
- sign and verify round trip with the test key, a bad signature, a changed payload, an unknown key, an unknown algorithm and a newer envelope version;
- refusal of an unknown action before typed parsing;
- refusal of a newer schema version;
- refusal of Tizen 3 setup in TV-Store with a CLI redirect, and the host-only CLI run;
- preflight failures for Developer Mode and free space, an incompatible architecture, an unknown feature, a missing capability, an incompatible package version and a package conflict;
- the user-confirmed restart, the declined restart, the serialized state, the resume at the root service step and refusal of an invalid resume state;
- refusal of a package with a wrong SHA-256 before install;
- dependency ordering where the `ssh-root` feature installs Root first;
- idempotent re-run with installed packages, and an update when the installed version is older;
- an incomplete user action stop.

TV-Store implementations must pass the same fixture payloads and report the same outcomes.

## Signing and regeneration

Sign the payload with the public TizenForge developer author key:

```sh
cargo run -p tizenforge-setup-plan --bin tizenforge-setup-plan -- sign \
  --payload crates/tizenforge-setup-plan/examples/setup-plan.payload.json \
  --key ../loader/nix/sign/certificates/author.p12 \
  --password developer \
  --out setup-plan.json
```

The sign command validates the payload, signs the canonical bytes, verifies the written envelope with the public key of the signer and prints the key ID and payload SHA-256.

Verify a signed plan with the maintainer tool or with the CLI:

```sh
cargo run -p tizenforge-setup-plan --bin tizenforge-setup-plan -- verify setup-plan.json
tizenforge setup-plan setup-plan.json
```

Print the key ID of a public key in SPKI DER with:

```sh
cargo run -p tizenforge-setup-plan --bin tizenforge-setup-plan -- key-id crates/tizenforge-setup-plan/keys/tizenforge-developer.der
```
