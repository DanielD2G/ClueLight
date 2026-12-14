# ClueLight: Clue's host on the Rubylight base

**Started:** 2026-12-11 (as ClueHost's `rubylight-base` branch). **Status:** the move to this repository is done. Merged and carried over: the launch modes, Xbox mode, the updater source (no updates until there is a release source), local PIN entry, the product's identity (owner safety, driver rule, migration from the C++ ClueHost), the product name, colours and mark, and "no in-app updates" said plainly. Done here: the product rename to ClueLight. Next: port 57989 (section 6.2).

**Why.** The owner decided that Rubylight is the primary host for Clue's next versions. Rubylight is a Rust rewrite of the same lineage as ClueHost (Sunshine → Apollo → Vibepollo → "Butterpollo"), by its author, RamazanKara. The Rubylight/Nightjar study (`docs/clue/rubylight-nightjar-study.md` on ClueHost's `master`) found it ahead of ClueHost's C++ host in several places: phase lock, link-rate control, adaptive FEC and frame-push capture. ClueLight starts from Rubylight's code and carries ClueHost's own improvements on top, the way Clue's `nightjar-base` branch starts from Nightjar (`docs/nightjar-base.md` in the Clue repository). ClueLight is the successor of ClueHost.

**Paths.** `RL/` = this repository's root, which is Rubylight's tree. `CH/` = the root of [`DanielD2G/ClueHost`](https://github.com/DanielD2G/ClueHost) on `master`, ClueHost's C++ host (`origin/master` at `c1b7d1a05` when this was written).

---

## 0. The repository

| | |
|---|---|
| Repository | [`DanielD2G/ClueLight`](https://github.com/DanielD2G/ClueLight), a GitHub fork of [`RamazanKara/Rubylight`](https://github.com/RamazanKara/Rubylight) |
| `clue/main` | ClueLight: upstream's tree at the root plus ClueLight's changes. The default branch; pull requests go against it |
| `main` | An untouched mirror of upstream. Never pushed to by ClueLight. GitHub's "Sync fork" is used on it alone, never on another branch |
| Upstream branches and tags | As forked, never changed. **No `v*` tag is ever pushed:** upstream's release tags are here, and ClueLight's releases will need their own scheme (the release pipeline, item 9) |
| ClueLight's own files | `cluelight/` (rules, docs, the `ui/` tools, `tools/`); `.github/workflows/cluelight.yml`, `.github/CODEOWNERS`, `.github/pull_request_template.md`; marked blocks at the top of the root `README.md`, `AGENTS.md` and `CLAUDE.md`. ClueLight's files inside upstream's tree (`cluelight_*.rs`, `ClueLight*.test.mjs`, `cluehost_migration.rs` and the others in section 5) stay where upstream's layout puts them |
| Remotes in a checkout | `origin` = `DanielD2G/ClueLight`; `upstream` = `RamazanKara/Rubylight` with its push URL set to `DISABLED`, fetching no tags by default. `gh repo set-default DanielD2G/ClueLight`, and `--repo DanielD2G/ClueLight` on every `gh` call: in a fork `gh` defaults to the parent |

### 0.1 How the work moved here from ClueHost

Until 2026-12-11 this work lived in `DanielD2G/ClueHost` on the branch `rubylight-base`. There, Rubylight 7.8.5 was imported under `rubylight/` with `git subtree add --prefix=rubylight` of `v7.8.5`, with full history, and ClueHost's PRs #29 to #40 were merged on top. The owner then moved it to its own fork of Rubylight, named ClueLight.

- **History.** `git subtree split --prefix=rubylight` of `rubylight-base` at **`ff8d232ac71ab7e8b968071e0f4e79f2dab9ba6f`**. Split leaves upstream's own commits unchanged, so `clue/main` descends directly from `v7.8.5` (`026c955357c3b920b8f190b841eea8f32813fa2e`), followed by ClueHost's commits rewritten to the subtree, with authors and dates kept. Merge commits whose other side changed nothing under `rubylight/` were dropped by split, so most PR numbers survive only in the commit subjects of ClueHost's history.
- **Proof.** The split's tip is `cb7baeb4edc8943100c5c23aca5b0439da96e7f1`. Its tree is **`4c491d53ffa39c83d34ebaf582d16a66ff25fa3c`**, which equals `rubylight-base:rubylight` at `ff8d232ac71ab7e8b968071e0f4e79f2dab9ba6f` byte for byte. On `clue/main`, the commit "Move ClueHost's Rubylight base here as ClueLight" adds what lived outside `rubylight/`; its parent is the split's tip. To check: `git rev-parse <move commit>~1^{tree}` gives `4c491d53ffa39c83d34ebaf582d16a66ff25fa3c`, and `git diff --stat <move commit>^ <move commit>` lists only the files below.
- **What lived outside `rubylight/`, and where it is now:**

| In ClueHost's `rubylight-base` | In ClueLight |
|---|---|
| `.github/workflows/rubylight-base.yml` | `.github/workflows/cluelight.yml` (paths without `rubylight/`, branch `clue/main`, section 3) |
| `.github/CODEOWNERS`, `.github/pull_request_template.md` | same paths |
| `AGENTS.md`, `CLAUDE.md` (ClueHost's rules for the branch) | `cluelight/AGENTS.md`, rewritten for the fork. Upstream's root `AGENTS.md` and `CLAUDE.md` gained a marked block that points to it, and say it wins |
| `README.md`, `NOTICE`, `LICENSE` | upstream's at the root. The root `README.md` gained a marked ClueLight block (successor of ClueHost, credit and link to Rubylight, GPL-3.0, not affiliated with or supported by Rubylight's author, modified since 2026-12-11) |
| `.gitmodules` (Rubylight's submodules mapped under `rubylight/`), `.gitignore`, `.gitattributes` | upstream's at the root; `cluelight/.gitignore` for ClueLight's own build output |
| `docs/rubylight-base.md` | this file |
| `docs/cluehost-pairing.md`, `docs/cluehost-branding.md` | [`pairing.md`](pairing.md), [`branding.md`](branding.md) |
| `ui/` (the Xbox mode helper and `cluehostctl`) | `cluelight/ui/` |
| `tools/cluehost/check_package.py` | `cluelight/tools/check_package.py` |
| `tools/clue/photon/` | `cluelight/tools/photon/` |
| `docs/clue/`, `docs/cluehost/` (studies and measurements of the C++ host), `docs/readme/` (ClueHost's logos and icons) | not carried; they stay in [`DanielD2G/ClueHost`](https://github.com/DanielD2G/ClueHost/tree/master/docs) |
| `.claude/settings.local.json` (a local settings file tracked by mistake) | not carried |

`rubylight-base` stays in ClueHost as history, with a last docs commit that points here. Comments inside ClueHost's files in upstream's tree that said "`docs/rubylight-base.md` in the ClueHost repository" were left as they were by the move, to keep the tree equal; the rename to ClueLight pointed them at this file.

---

## 1. What the base is

| | |
|---|---|
| Upstream | [`RamazanKara/Rubylight`](https://github.com/RamazanKara/Rubylight) |
| Release | **Rubylight 7.8.5**, tag `v7.8.5`, commit **`026c955357c3b920b8f190b841eea8f32813fa2e`** (2026-12-10), the newest GitHub release on 2026-12-11 ("Latest"; the newer `v7.8.6-rc.*` tags are pre-releases) |
| Licence | GPL-3.0 (`RL/LICENSE`, checked on GitHub as `gpl-3.0`); Rubylight is written and maintained by RamazanKara, with contributors (`RL/CONTRIBUTORS.md`) |
| How it is based | `clue/main` descends from the `v7.8.5` commit with upstream's full history (section 0.1) |

**Why the whole repository and not only the host.** Rubylight is a monorepo: the host (`RL/rust/`), its tests (`RL/tests/`), tools, docs, a site, and its Android client Nightjar (`RL/client/`). The host builds Nightjar's protocol crates: `RL/Cargo.toml` patches `rusty_enet` to `client/protocol/vendor/rusty_enet`, and the host depends on the shared protocol crates in `RL/client/protocol` by path (`core`, `wire`, `native-api`, `traverse`, `client`, `policy`). Deleting the folders ClueLight doesn't build would turn every upstream change to them into a modify/delete conflict. The unused parts cost disk, not build time: the host build reads only the workspace in `RL/Cargo.toml`, which excludes `client`.

**Why a fork.** Upstream's layout at the root means its scripts, CI paths and docs work as written, and a release merges as an ordinary three-way merge of its tag. Upstream's workflows live in `.github/workflows/` too, so they are disabled at repository level (section 3, "CI").

**Submodules.** Rubylight has three: `third-party/nanors`, `third-party/moonlight-common-c` and Nightjar's `client/protocol/vendor/sdl3-src/SDL`, in upstream's root `.gitmodules`. The host build does not need them. `RL/rust/build.ps1` never initialises them, and the host's Reed-Solomon code is a Rust port that names nanors only in comments. Only a hand-run reference tool (`RL/rust/tests/build-fec-reference.ps1`) uses nanors. Neither upstream's CI nor ClueLight's checks them out.

---

## 2. What ClueHost's C++ host had that ClueLight does not carry

ClueLight replaces ClueHost's C++ host (a fork of Vibepollo, on ClueHost's `master`). Rubylight's code replaces:
- the C++ host itself and everything that only served it: `CH/src/`, `cmake/`, `third-party/` (23 submodules), `src_assets/` (web UI and assets), `packaging/`, `plugins/`, `scripts/`, `tools/` and the release workflows. Rubylight's host, service, setup, web console, drivers and tools take their place;
- ClueHost's **native desktop app** (`CH/ui/cluehost-app`, with its control pipe `\\.\pipe\ClueHost.Control`). Rubylight's tray and web console take its place, and `cluehostctl`'s PIN entry was ported (item 27);
- the **installer `ClueHostSetup`** (`CH/ui/cluehost-setup`). Rubylight's setup is the installer.

Section 6, items 5 and 6, say why. All of it stays on ClueHost's `master` to port from. ClueLight keeps ClueHost's Xbox mode helper and `cluehostctl`, renamed `cluelight-xbox-mode` and `cluelightctl` (`cluelight/ui/`), and the measurement tools (`cluelight/tools/photon`).

---

## 3. Build

The host builds with Rubylight's own script, unchanged: `RL/rust/build.ps1`. It runs in three stages, which CI runs as parallel jobs:
- **Test:** `cargo nextest` over the host workspace, the service and the FFmpeg tests.
- **Lint:** `cargo fmt --check` and `cargo clippy -D warnings`.
- **Build:** the release build of `butterpollo`, `butterpollo-start`, `butterpollo-setup`, the Vulkan layer and the probes. With `-Package`, also the package with the service, the web console and Rubylight's own unsigned drivers.

**What it needs.**
- **Rust 1.98.1 for `x86_64-pc-windows-gnu`** (the host is a GNU build, linked with lld), with rustfmt and clippy. `build.ps1` calls it by name (`+1.98.1-x86_64-pc-windows-gnu`), the channel `RL/rust-toolchain.toml` pins. The drivers also need the MSVC target and the `1.98.1-x86_64-pc-windows-msvc` toolchain.
- **MSYS2 UCRT64** with `gcc`, `clang`, `lld`, `cmake`, `ninja`, `vulkan-headers`, `opus`, `nasm` and `make`.
- **Visual Studio 2022** with the C++ tools; `build.ps1` runs inside a VS developer shell (`Enter-VsDevShell -arch=x64`).
- **Node.js 22 and npm** for the web console (`RL/rust/web`, Vite 7), only for `-Package`.
- **The Windows Driver Kit 10.0.26100** (IddCx stub, `VhfUm.lib`, `stampinf`, `Inf2Cat`) for the drivers, only for `-Package`.
- `cargo-nextest` for the Test stage (without it, `build.ps1` falls back to `cargo test`).

**What `-FetchDependencies` downloads and builds** (into `%LOCALAPPDATA%\ButterpolloRust\sdk`):
- the PyroWave SDK at a pinned commit (`RL/rust/tools/build_pyrowave.sh`, with upstream's patches from `RL/rust/codec-patches/pyrowave`);
- FFmpeg 8.1.3's source release from ffmpeg.org, checked by SHA-256 and built with only the AC3/E-AC3 codecs (LGPL);
- for `-Package`, Vibepollo 2.0.0's setup from its GitHub release, checked by SHA-256, from which it takes only `nefconc.exe` and the Playnite plugin.

Cargo takes its crates from crates.io (`--locked`). The package step also asks GitHub for upstream's previous release to reuse its signed service executable (`RL/rust/release/previous_service.py`). In ClueLight that script has no release source, so the package ships the service it builds.

**Command** (from a VS 2022 developer PowerShell, at the repository root):

```powershell
rust\build.ps1 -MsysRoot C:\msys64 -FetchDependencies -Stage Build
# -Stage Test, -Stage Lint, or -Stage Build -Package for the full package
```

The package lands in `%LOCALAPPDATA%\ButterpolloRust\target\butterpollo-rust-release\` (or under `-TargetDirectory`).

**CI.** `.github/workflows/cluelight.yml` runs on every push to `clue/main`, on pull requests against it and on manual runs. A change to nothing but `docs/`, `cluelight/docs/` or the Markdown files at the top of the repository starts no run. It has four jobs on `windows-2022`:
- `test`;
- `lint`, which also runs the web console's `npm run check` and its node tests;
- `build`: the Build stage with `-Package`, then `cluelight/tools/check_package.py` on the package, uploaded unsigned as the artifact `cluelight-windows-x64`;
- `xbox-mode-helper`: tests, clippy and the release build of `cluelight/ui/` (`cluelight-xbox-mode` and `cluelightctl`), uploaded as artifacts of those names.

It mirrors upstream's `.github/workflows/rust-windows.yml` (same toolchain setup, MSYS2 packages, caches and `build.ps1` calls) without its release, signing and publishing steps. It uses no secret: none exists in this repository, and none is to be added. Only pushes to `clue/main` save caches.

**Upstream's workflows are disabled.** They stay in `.github/workflows/` as upstream wrote them, so merges never conflict on them, but each is disabled at repository level (`gh workflow disable <file> --repo DanielD2G/ClueLight`). A disabled workflow runs for no trigger on any branch. That covers syncs of `main`, pull requests, issue events, tags and manual runs. Editing or deleting the files on `clue/main` would not cover issue events (which run the default branch's file) or syncs of `main` (which run `main`'s files).

| Workflow | Its triggers | Why it must not run here |
|---|---|---|
| `developer-tools` | push to `main`, `wip/**`; any pull request; manual | duplicate work on our pull requests |
| `issue-version-check` | issues opened, edited, labeled (`issues: write`) | it would comment on issues |
| `nightjar-android`, `nightjar-ios`, `nightjar-macos` | push to `main`, `wip/**`; manual | Nightjar builds, on syncs of `main` |
| `nightjar-mirror` | after the Nightjar builds on `main`; push to `main`; manual | it mirrors to upstream's Nightjar repository (needs a secret that does not exist here) |
| `pages` | push to `main` (site, docs, README); manual | it deploys GitHub Pages |
| `rust-windows` | push to `main`, `wip/**`, tags `v*`; any pull request; manual with `publish` | duplicates ours on every pull request, and publishes a release on a tag or `publish` (signing needs secrets that do not exist here) |
| `signing-check` | manual | it tests upstream's signing accounts (secrets that do not exist here) |

`gh workflow list --all --repo DanielD2G/ClueLight` must show `cluelight` as the only active workflow.

**On the owner's PC (2026-12-11).**
- Present: Visual Studio 2022 Build Tools (MSVC 14.44), Windows SDK 10.0.26100, Rust 1.98.1 and 1.100.1 for MSVC, and MSYS2 UCRT64 with `gcc`, `cmake`, `ninja`, `make`, `opus`, `python`, `node` 26 and `npm`.
- **Missing** for a local build: the Rust **1.98.1 GNU toolchain** (with rustfmt and clippy), the MSYS2 packages **`clang`, `lld`, `nasm` and `vulkan-headers`**, and, for `-Package`, the **WDK 10.0.26100**. `cargo-nextest` is optional.
- A local build would also download the sources listed above.
- None of it was installed: ClueLight is built in CI.
- The tools in `cluelight/ui/` build locally (Rust 1.100.1 MSVC, under `vcvars64.bat`).

---

## 4. Merging a later Rubylight release

```bash
git fetch --no-tags upstream tag v7.8.6        # any newer release tag; fetches only that tag
git switch -c merge/rubylight-7.8.6 origin/clue/main
git merge --no-ff v7.8.6 -m "Merge Rubylight 7.8.6"
```

Then:
1. Expect conflicts only in the upstream files ClueLight changes (section 5) and in the marked blocks at the top of the root `README.md`, `AGENTS.md` and `CLAUDE.md`. Keep upstream's version and re-apply ClueLight's lines.
2. Check `rust-toolchain.toml` and `.github/workflows/rust-windows.yml` for a new toolchain channel, new MSYS2 packages or new build steps, and mirror them in `.github/workflows/cluelight.yml`.
3. **A new workflow file from upstream:** disable it before pushing the merge (`gh workflow disable <file> --repo DanielD2G/ClueLight`, after its first appearance makes GitHub list it), and check with `gh workflow list --all --repo DanielD2G/ClueLight`.
4. **Push no tag:** the merged tag stays local (`git tag -d v7.8.6` if it was fetched as a tag), and `git push` names the branch only. Never push a `v*` tag to this repository.
5. Update section 1 of this file (release, commit, date).
6. Push the branch and open a pull request against `clue/main` (`gh pr create --repo DanielD2G/ClueLight --base clue/main`). CI builds and tests it.

Only tags with a GitHub release that is not a pre-release should be merged (`gh release list --repo RamazanKara/Rubylight`, a read). Release tags can be listed without fetching them: `git ls-remote --tags upstream 'v*'`. `main` may be kept in step with upstream with GitHub's "Sync fork" button, on `main` only; nothing is built from it.

---

## 5. Upstream files ClueLight changes

Every edit to a file that upstream also has. ClueLight's new files in upstream's tree are listed with the port that added them (section 6).

| Upstream file | What ClueLight changes | Port | Date |
|---|---|---|---|
| `RL/rust/release/previous_service.py, release/test_release.py` | No default release source, so a package ships the service it builds and never stock Rubylight's; the release test passes a repository and pins ClueLight's record and services | CI; owner safety (item 8) | 2026-12-11 |
| `RL/rust/host/stream/src/lib.rs` | Declares the new modules `cluelight_updates`, `launch_modes` and `cluelight_pairing` | Updater source (item 7), launch modes (items 1, 2), local PIN entry (item 27) | 2026-12-11 |
| `RL/rust/host/stream/src/maintenance.rs` | The release check returns no releases, without contacting GitHub, while `cluelight_updates::release_repository` has no repository (today); the tray's Check for updates then says in-app updates are not available instead of "up to date"; the update tray notices name ClueLight | Updater source; product name (items 7, 8) | 2026-12-11 |
| `RL/rust/host/stream/src/state/auth.rs` | `save_apps` leaves the launch modes out of `apps.json`; `assign_apps` takes a `Vec` (was a slice), withdraws the modes before `catalog::assign` and publishes them after it | Launch modes (items 1, 2) | 2026-12-11 |
| `RL/rust/host/stream/src/state/lifecycle.rs` | The same withdraw and publish around the startup `catalog::assign`; runs the Xbox mode helper's `recover` after the privacy curtain's recovery. A new library starts without the stock "Desktop" app (`launch_modes::new_library`); when the disconnect grace period ends an Xbox mode session, the app is closed too (`launch_modes::end_with_session`) | Launch modes; Xbox mode ends with its session, no seeded Desktop (items 4, 24) | 2026-12-11 |
| `RL/rust/host/stream/src/session_control.rs` | End session closes a running Xbox mode too (`launch_modes::end_with_session`) | Xbox mode ends with its session (item 4) | 2026-12-11 |
| `RL/rust/host/stream/src/nvhttp/launch_steps.rs` | `build_launch` lets a launch mode set `hostDisplay` in the launch options | Launch modes | 2026-12-11 |
| `RL/rust/host/stream/src/steam/tests.rs` | One test counts the saved apps without the launch modes, which live only in memory | Launch modes | 2026-12-11 |
| `RL/rust/host/stream/src/steamgriddb.rs` | `wanted` asks SteamGridDB for no cover for a launch mode | Launch modes | 2026-12-11 |
| `RL/rust/host/stream/src/maintenance/support_bundle.rs` | The support bundle does not redact the launch modes' names as game titles | Launch modes | 2026-12-11 |
| `RL/rust/host/stream/src/steamgriddb/tests.rs` | A library holding the four launch modes, even without covers, makes no SteamGridDB request | Launch modes | 2026-12-11 |
| `RL/rust/host/web/src/web/apps.rs` | The console refuses to change or delete a launch mode, which `apps.json` does not hold | Launch modes | 2026-12-11 |
| `RL/rust/host/src/server.rs` | Starts the local pairing pipe beside the other servers (detached, so a pipe failure never stops the host) | Local PIN entry (item 27) | 2026-12-11 |
| `RL/rust/core/session/src/lib.rs` | Declares `cluelight_identity` | Identity (item 8) | 2026-12-11 |
| `RL/rust/core/session/src/host_service.rs` | The service record key, the service and the side-by-side service come from `cluelight_identity`; its tests name ClueLight's side-by-side service | Identity (item 8) | 2026-12-11 |
| `RL/rust/core/session/src/paths.rs` | The installed and portable profile folders come from `cluelight_identity`; its test expects the portable one. The launcher is "Start ClueLight.exe" | Identity; owner safety (item 8) | 2026-12-11 |
| `RL/rust/core/crypto/src/crypto.rs` | The console certificate is "ClueLight local console" | Identity (item 8) | 2026-12-11 |
| `RL/rust/service/src/main.rs` | The service's copy of the profile folder is `%ProgramData%\ClueLight` | Identity (item 8) | 2026-12-11 |
| `RL/rust/service/src/supervisor.rs` | The service's `NAME` is ClueLight's service name, `ClueLight` | Identity (item 8) | 2026-12-11 |
| `RL/rust/service/Cargo.toml, Cargo.lock, inputs.txt` | Service versions 1.0.11 (the profile folder and service name), 1.0.12 (the version information) and 1.0.13 (the rename to ClueLight) with their recorded input hashes (`rust/release/service_inputs.py`) | Identity; owner safety (item 8) | 2026-12-11 |
| `RL/rust/setup/Cargo.toml` | Adds the `Win32_System_Diagnostics_ToolHelp` feature, which `cluelight_owner` uses to list processes | Owner safety (item 8) | 2026-12-11 |
| `RL/rust/setup/src/main.rs` | Compiles in `cluelight_identity.rs` with `#[path]` (allowing dead code: setup uses only some of its names); declares `cluelight_owner`, `cluelight_drivers` and `cluehost_migration`; the help text names ClueLight's side-by-side service | Identity, owner safety, driver rule, migration (item 8) | 2026-12-11 |
| `RL/rust/setup/src/install.rs` | Service display name and description, profile, firewall rules and Start menu shortcuts come from `cluelight_identity`. Ends no process by Rubylight's file names: `OWN_PROCESSES` is empty and `HOST_PROCESSES` lists only the hosts it replaces; a full install stops its own service and the replaced hosts' services but never stock's, ends its own processes by folder, and deletes only the replaced hosts' services (`cluelight_owner`). The launcher is "Start ClueLight.exe". `remove_hosts` runs the C++ ClueHost's uninstaller in place; a full installation removes its two firewall rules, a side-by-side one none; `refresh_entries` removes them only once it is gone. A full installation removes the C++ ClueHost's `ClueHost.lnk` only when it removed that host itself or the program the shortcut opens is gone (`cluehost_migration::remove_stale_shortcut`) | Identity, owner safety, migration (item 8) | 2026-12-11 |
| `RL/rust/setup/src/install/staging.rs` | The Apps & features entry (key, name, publisher, link) and the earlier staging folder come from `cluelight_identity` | Identity (item 8) | 2026-12-11 |
| `RL/rust/setup/src/install/profile.rs` | The console certificate is "ClueLight local console"; the side-by-side refusal names ClueLight | Identity (item 8) | 2026-12-11 |
| `RL/rust/setup/src/install/side_by_side.rs` | The side-by-side result names ClueLight, and Clue first among clients | Identity (item 8) | 2026-12-11 |
| `RL/rust/setup/src/detect.rs` | Its own Apps & features entry and install folder come from `cluelight_identity`. `OLD_SERVICES` lists `ClueHostService`; `classify_product` takes the C++ ClueHost's Apps entry for a previous host, shown as "ClueHost (previous host)" | Identity, migration (item 8) | 2026-12-11 |
| `RL/rust/setup/src/uninstall.rs` | Removes its own Apps & features entry; ends its own processes by folder instead of by file name; keeps Rubylight's display and gamepad drivers, and with `--remove-drivers` the others, while stock Rubylight is installed (`cluelight_drivers::may_remove`); removes the C++ ClueHost's firewall rules only once it is gone | Identity, owner safety, driver rule, migration (item 8) | 2026-12-11 |
| `RL/rust/setup/src/uninstall/files.rs` | The "earlier folder" it tidies is ClueLight's own default folder, not stock's `ButterpolloRust` | Owner safety (item 8) | 2026-12-11 |
| `RL/rust/setup/src/install/drivers.rs` | `run_drivers` (install and update) asks `cluelight_drivers::may_install` first | Driver rule (item 8) | 2026-12-11 |
| `RL/rust/setup/src/install/driver_repair.rs` | `repair_drivers_in` (the service's daily repair and `--repair-drivers`) asks `cluelight_drivers::may_install` first; the repair's hint names ClueLight's folder | Owner safety, driver rule (item 8) | 2026-12-11 |
| `RL/rust/setup/src/payload.rs, profile_tests.rs` | The package needs "Start ClueLight.exe"; tests follow the empty `OWN_PROCESSES` | Owner safety (item 8) | 2026-12-11 |
| `RL/rust/setup/src/detect/tests.rs, install/tests.rs, install/tests/staging.rs` | Tests expect ClueLight's entry, folder, firewall rule, side-by-side service and product name, staging folder, and the stop list through `cluelight_owner` | Identity, owner safety (item 8) | 2026-12-11 |
| `RL/rust/host/build.rs, windows/io/src/launcher.rs` | The launcher is "Start ClueLight.exe"; the host's description is "ClueLight host" | Owner safety (item 8) | 2026-12-11 |
| `RL/rust/build.ps1, rust/release/sign-artifacts.ps1, RL/.signpath/binaries.xml` | Package and list the launcher as "Start ClueLight.exe" | Owner safety (item 8) | 2026-12-11 |
| `RL/rust/assets/version_info.rs` | ProductName and CompanyName are ClueLight (the copyright stays Rubylight's) | Owner safety (item 8) | 2026-12-11 |
| `RL/rust/service.ps1, release/elevated.ps1, tests/collect_environment.ps1` | The developer scripts read ClueLight's record and services, never `ApolloService` or `RubylightService` | Owner safety (item 8) | 2026-12-11 |
| `RL/rust/windows/display/src/display/virtual_display/driver.rs, virtual_display/tests/sharing.rs` | The console's text for a missing or refusing display driver names ClueLight and its folder, and says Rubylight's uninstall with `--remove-drivers` removes the shared driver | Owner safety (item 8) | 2026-12-11 |
| `RL/rust/host/stream/src/display_session/virtual_dd.rs` | A stream that falls back to the physical display logs why, and its warning names ClueLight's folder | Owner safety (item 8) | 2026-12-11 |
| `RL/rust/windows/display/src/display/rubylight_vdd.rs` | A display driver of another protocol is reported as a shared driver set up by another Rubylight release, in the log once and in the console's driver status | Driver rule (item 8) | 2026-12-11 |
| `RL/rust/windows/io/src/input/gamepad_backend.rs` | The same for the gamepad driver, in the log once | Driver rule (item 8) | 2026-12-11 |
| `RL/rust/core/session/src/log_analysis.rs` | Recognises ClueLight's display-driver message as the "virtual display driver" finding | Driver rule (item 8) | 2026-12-11 |
| `RL/rust/host/src/cli.rs` | The CLI's help names ClueLight | Product name (item 8) | 2026-12-11 |
| `RL/rust/host/stream/src/network.rs` | When the PC's name cannot be read, the host name clients show is ClueLight's, not "Rubylight" | Product name (item 8) | 2026-12-11 |
| `RL/rust/host/stream/src/multiclient.rs` | The guest-join tray notice names ClueLight | Product name (item 8) | 2026-12-11 |
| `RL/rust/setup/src/{detect.rs, finish_qr.rs, install.rs, install/driver_repair.rs, install/drivers.rs, install/profile.rs, install/side_by_side.rs, install/staging.rs, log.rs, main.rs, repair.rs, uninstall.rs, update.rs}` | Setup's user-visible text (dialogs, progress, notes, errors, the log header) names ClueLight; `setup/src/cluelight_branding.rs` guards it | Product name (item 8) | 2026-12-11 |
| `RL/rust/setup/src/{detect/tests.rs, install/tests.rs, install/tests/drivers.rs, install/tests/staging.rs, ui_dump_tests.rs}` | Tests expect the text that names ClueLight | Product name (item 8) | 2026-12-11 |
| `RL/rust/web/index.html` and `RL/rust/web/src/{App.svelte, components/AuthLayout.svelte, components/QuickSwitcher.svelte, components/maintenance/HostPanel.svelte, components/maintenance/host.ts, components/settings/SaveBar.svelte, components/settings/settings-page.ts, guest/GuestJoinCard.svelte, lib/quick-switch.ts, pages/Login.svelte, pages/Settings.svelte, pages/SettingsHome.svelte, pages/Setup.svelte, pages/Troubleshoot.svelte, play/Play.svelte, play/PlayLaunchCurtain.svelte, play/PlayLibrary.svelte, play/PlayPairCard.svelte}` | The console names the product from `web/src/lib/cluelight.ts` where it shows it on every visit; `web/ClueLightBranding.test.mjs` guards it | Product name (item 8) | 2026-12-11 |
| `RL/rust/web/{Help, Play, QuickSwitch, QuickSwitch70, SettingsHome}.test.mjs` | Tests expect the console's text that names ClueLight | Product name (item 8) | 2026-12-11 |
| `RL/rust/windows/io/src/tray.rs, tray/tests.rs` | The tray's menu and tooltip name ClueLight | Product name (item 8) | 2026-12-11 |
| `RL/rust/web/src/{main.ts, guest/main.ts, play/main.ts, design/gallery.ts}` | Load `cluelight-theme.css` after `tokens.css` | Colours and mark (item 8) | 2026-12-11 |
| `RL/rust/web/src/components/BrandMark.svelte`, `RL/rust/host/web/src/web/webrtc_routes.rs` | The brand mark and the favicon are ClueLight's mark | Colours and mark (item 8) | 2026-12-11 |
| `RL/rust/web/RawCssValues.test.mjs` | Exempts `cluelight-theme.css`, which holds the raw colour values | Colours and mark (item 8) | 2026-12-11 |
| `RL/rust/assets/butterpollo.ico` | Redrawn as ClueLight's mark by `assets/make-cluelight-icon.ps1`; `service/inputs.txt` re-records 1.0.12 | Colours and mark (item 8) | 2026-12-11 |
| `RL/rust/windows/io/src/tray/status.rs, tray/status_tests.rs, pairing_popup.rs` | The tray badge and the pairing popup use ClueLight's colours | Colours and mark (item 8) | 2026-12-11 |
| `RL/rust/core/session/src/couch_menu_model/{theme_70.rs, widgets.rs, render.rs, render/tests.rs}` | The couch menu's colours and header badge are ClueLight's; its golden hashes follow | Colours and mark (item 8) | 2026-12-11 |
| `RL/rust/host/stream/src/updater.rs` | `install_supported` (which `/capabilities` reads for `update`) is false without a release source; `status` marks `install_supported` false and adds `updates_unavailable`; `queue` refuses with `cluelight_updates::UNAVAILABLE` | Updater source (item 7) | 2026-12-11 |
| `RL/rust/web/src/components/maintenance/UpdatesPanel.svelte` | Names the product from `lib/cluelight.ts`; shows the host's `updates_unavailable` instead of the release status and Check now | Product name; updater source (items 7, 8) | 2026-12-11 |
| `RL/rust/web/src/lib/api/types-network.ts` | `UpdatesState.updates_unavailable` | Updater source (item 7) | 2026-12-11 |
| `RL/tests/host/tests/nvhttp_parity/native_tests/power.rs` | The update test expects ClueLight's refusal ("In-app updates are not available in this ClueLight build.") while there is no release source | Updater source (item 7) | 2026-12-11 |

New files, all 2026-12-11:

- `RL/rust/host/stream/src/cluelight_updates.rs` (updater source).
- `RL/rust/host/stream/src/launch_modes.rs`; the covers `RL/rust/assets/package/cluehost-second-screen.png`, `cluehost-mirror.png` and `cluehost-xbox-mode.png`, in the style of Rubylight's `desktop.png` (launch modes).
- `RL/rust/host/stream/src/cluelight_pairing.rs`, which serves `\\.\pipe\ClueLight.Pairing` (local PIN entry; how agents use it: [`pairing.md`](pairing.md)).
- `RL/rust/core/session/src/cluelight_identity.rs` (identity, section 6.3).
- `RL/rust/setup/src/cluelight_branding.rs`, `RL/rust/web/src/lib/cluelight.ts`, `RL/rust/web/ClueLightBranding.test.mjs`, `RL/rust/web/src/styles/cluelight-theme.css`, `RL/rust/web/ClueLightTheme.test.mjs`, `RL/rust/assets/make-cluelight-icon.ps1` (product name, colours and mark: [`branding.md`](branding.md)).
- `RL/rust/web/ClueLightUpdates.test.mjs` (no in-app updates, section 6.4).
- `RL/rust/setup/src/cluelight_owner.rs`, `cluelight_drivers.rs`, `cluehost_migration.rs` (owner safety, driver rule, migration), and `cluelight/tools/check_package.py`, which CI runs on the package.

---

## 6. Porting inventory

Every ClueHost improvement on `master` (its PRs #1–#29, `release_notes/0.1.0.md`, `docs/clue/`, `docs/cluehost/`), compared with Rubylight 7.8.5. Read on 2026-12-11 in `CH/` (`origin/master` `c1b7d1a05`) and `RL/` (paths below are under `RL/rust/` unless they start with `RL/`).

**Verdict**: **in Rubylight** (it already does this, or something better: nothing to port), **port** (worth porting), **no** (not worth porting), **measure first** (a streaming change that `master`'s rule says needs a measurement on this base before it lands). **Status** is where the port stands on this branch.

### 6.1 Inventory

| # | ClueHost improvement (`master`) | Rubylight 7.8.5 | Verdict | Why | Status |
|---|---|---|---|---|---|
| 1 | **Launch modes** Desktop, Second screen, Mirror, published as built-in apps with fixed IDs, which Clue shows apart from the apps (`CH/src/launch_modes.h`, `CH/src/process.cpp`) | **Partial.** A client can choose the PC's displays per launch (`hostDisplay`: `physical` or a layout; `core/media-policy/src/display_policy/arrangement.rs:258`, `host/stream/src/display_session/policy.rs:488`), and an app can carry `virtual-display-layout` / `virtual-display-mode`. No built-in entries: on this PC the four modes are hand-added to `apps.json` with the reserved UUIDs Clue PR #33 recognises | **port** | Clue's Library is built on them, and today they exist only as a hand edit. A new module adds them with the reserved UUIDs and ClueHost's fixed IDs, and makes the mode decide the PC's displays | Merged (#30) |
| 2 | **Xbox mode**: Desktop's screen with Windows in its Xbox mode (full screen experience), `cluehost-xbox-mode.exe` `enter`/`exit` as the user, `recover` at host start, offered only when Windows supports it (`CH/ui/cluehost-xbox-mode`, `CH/src/platform/windows/xbox_mode.cpp`) | **Missing.** Nothing about the full screen experience in `RL/` | **port** | Only ClueHost has it; Clue already shows the tile. The helper is kept on this branch unchanged | Merged (#30), with item 1 |
| 3 | Apps from the list always replace the monitor (`exclusive`), whatever the client asks (`CH/src/process.cpp`) | **Different, richer.** Layout precedence: the client's `hostDisplay`, then the device's own layout, then the app's, then the host's (default `exclusive`) (`display_session/policy.rs:313`) | **no** | Rubylight's per-device and per-app layouts are a superset; Clue sends no `hostDisplay` for apps, so apps follow the host's default, `exclusive` | — |
| 4 | **End an abandoned session**: a game left with no stream for 10 minutes is closed and the monitor comes back (`CH/src/clue_idle_session.h`, `dd_paused_virtual_display_timeout_secs` = 600) | **Partial, on purpose.** After the disconnect grace the host does "End session": the display is released, the game keeps running (`state/lifecycle.rs:333`, `RL/docs/configuration.md`, "Session actions") | **no** for the general rule; **port** the narrow case of item 2 | Keeping the game is Rubylight's documented design and Quick Suspend builds on it. But Xbox mode must not outlive its session: when an Xbox mode session ends (End session or grace expiry), run `exit` too | Merged (#33): End session and the end of the grace period close a running Xbox mode, so its `exit` runs once, as the app's preparation undo |
| 5 | **Native desktop app** (Rust/GPUI): pairing PIN, apps, settings, logs, maintenance, tray, over `\\.\pipe\ClueHost.Control`; `cluehostctl pin` (`CH/ui/cluehost-app`, `cluehost-client`, `cluehost-proto`) | **Partial.** A web console (pairing, apps, settings, logs), a tray, an opt-in full-screen PIN prompt on the PC (`pairing_pin_popup`), approval of a new device from a paired one (`host/stream/src/pairing_approvals.rs`), QR pairing with Nightjar | **no** | The app is written against the C++ host's pipe protocol; porting it means re-implementing that protocol on Rubylight, for features its console and pairing already cover. Revisit if the owner wants a native app over Rubylight's native API | Removed from this branch (on `master`) |
| 6 | **Installer** `ClueHostSetup` in Clue's look: service, app, drivers, firewall (Private), keep settings on uninstall, beside Vibepollo (`CH/ui/cluehost-setup`) | **In Rubylight, larger.** `setup/`: install, update, repair, uninstall, driver install and clean-up, migration from Vibepollo/Apollo/Sunshine, `--side-by-side` with its own service and ports | **no** (the installer itself); see item 8 | Rubylight's setup does more and is maintained upstream; ClueHost's naming goes into it instead (item 8) | Removed from this branch (on `master`) |
| 7 | **Updater** reads `DanielD2G/ClueHost` releases (`ClueHostSetup-<version>.exe`) | **In Rubylight, hard-wired to upstream.** `host/stream/src/updater/release.rs:10` checks `RamazanKara/Rubylight` for `rubylight-setup-<version>.exe`; `updates` defaults to `tell_me` | **port** | As imported, a build of this branch would offer upstream Rubylight's installer, which would replace ClueHost with stock Rubylight. Small: point it at this repository (or default it off until there are releases) | Merged (#31): the check is off and contacts nobody until ClueLight publishes its own releases; then `cluelight_updates::release_repository` names the repository and the updater reads it (items 8, 9) |
| 8 | **ClueHost naming and coexistence**: product name, `ClueHostService`, `C:\ClueHost`, own port (57989), firewall rule, registry and task names, mDNS name, icons (PRs #3, #5) | **Not applicable as is.** Rubylight names itself Rubylight (internal names Butterpollo/ApolloService, by upstream's rule), in about 40 files (`core/session/src/paths.rs`, `host_service.rs`, `setup/src/install.rs`, `detect.rs`, tray, updater). Two Rubylight-family hosts cannot be installed side by side: same service record, profile folder, process list and driver identities | **port**, after a decision | Needs the owner's call first: does ClueHost-on-Rubylight **replace** the installed Rubylight (then only user-facing names and the updater change, few files) or **install beside it** (then service, folders, registry, ports, process list and driver identities all change: many upstream files, a cost at every merge) | Decided 2026-12-11: **replace** the C++ ClueHost, never touch stock Rubylight. Merged in four PRs: the identity module (#34, section 6.3), the setup's safety by owner (#35), the driver rule (#36), the migration from the C++ ClueHost (#37); the product name in user-facing text (#39); the rename to ClueLight in `DanielD2G/ClueLight`. Still to do: port 57989 by default |
| 9 | **Release pipeline**: own versioning, CI-built installer, draft releases, optional SignPath (PR #11) | **In Rubylight, more complete.** `RL/.github/workflows/rust-windows.yml`: tag checks, SignPath and Certum signing, SHA256SUMS, release notes from fragments; it also auto-publishes a pre-release on every green push to `main` | **port** (adapted), after item 8 | ClueHost needs its own releases; the upstream workflow is the base, minus the auto-publish, publishing drafts only, signing only when this repository's own SignPath settings exist. No secret is read or added by this work | Later |
| 10 | **Virtual display driver** handling: Vibepollo's IddCx driver (`Root\SunshineVirtualDisplay`), its Vulkan HDR layer, the repair script (`CH/packaging/windows/virtual_display_driver`) | **In Rubylight, its own driver** (`drivers/rubylight-vdisplay`, `Root\RubylightVDisplay`), which the host talks to exclusively. Its setup removes `Root\SunshineVirtualDisplay` on every install or update (`setup/src/libvirtualdisplay.rs`, `install/drivers.rs`), which deleted `master`'s driver on this PC on 2026-12-10 | **no** on this branch; the conflict belongs to `master` and item 8 | On this branch the host uses Rubylight's driver, so there is nothing to fight over with an installed Rubylight. A ClueHost-on-Rubylight installed **beside** Rubylight would share that driver: the setup must then not remove or downgrade a driver it did not install (item 8). For `master`, the fix is its own driver identity (`cluehost-vdisplay-after-rubylight.md` in the notes) | — |
| 11 | **Virtual gamepad** (VHF) signed with ClueHost's own certificate, keyboard and mouse through it (PRs #6, #15, #16) | **In Rubylight, broader**: `drivers/rubylight-vgamepad` (Xbox, DS4, DualSense, Switch Pro, Steam Controller, VHF keyboard/mouse/touchpad) plus ViGEm | **no** | Rubylight's covers more controllers; its catalog is signed on the user's PC or by SignPath in a release | — |
| 12 | **Software-rendering check**: warns when the virtual display driver falls back to WARP (`CH/src/platform/windows/clue_vdd_health.cpp`) | **Partial.** Its driver pins its render GPU (`drivers/rubylight-vdisplay/driver/src/adapter.rs:132`) and capture skips the Basic Render adapter; no warning to the client | **no** for now | The fallback came from a handle leak in Vibepollo's driver, which this base does not use. Re-check if a stream on this base shows the symptom (capture stuck near 50 fps, `WUDFHost` at 100 %) | — |
| 13 | **NVENC minimum QP on by default** (HEVC 23): the frame after a still scene went from 2.5 MB to 710 kB and queue→present p99 from ~120 ms to ~23 ms on the tablet (`docs/clue/measurements/2026-12-02-peaks.md`) | **Removed on purpose.** The switch and then the per-codec minimum QPs were retired (`core/config/src/config/retired_gen.rs:107,138`); the encoder path still supports one (`windows/graphics/src/nvenc/rate_control.rs:156`), nothing sets it | **measure first** | A real gain on `master`, but Rubylight has its own rate control and link-rate controller and retired the setting deliberately. Port only if the same scene shows the burst stall on this base | Needs a stream test |
| 14 | **Dedicated high-priority input thread** (`CH/src/input.cpp`) | **Partial.** Input runs on the control thread, raised to MMCSS "Games" (`host/stream/src/stream/control/event_loop.rs:349`), and analog input can arrive over direct UDP | **no** | `master` measured no idle gain from its own thread; Rubylight's path is already prioritised | — |
| 15 | **FEC kept on large frames** (lower percentage to fit 4 blocks) | **In Rubylight, better**: same rule plus loss-driven FEC and GF(2^16) blocks (`core/media-policy/src/packet.rs:209`) | **no** | Already there | — |
| 16 | **HDR10 end to end and the Vulkan HDR layer for 64- and 32-bit games** | **Partial.** HDR10 (plus HDR10+ and Dolby Vision); the Vulkan layer is built for x86_64 only (`vulkan-layer/`) | **no** for now | 32-bit Vulkan HDR games are rare; `master` got its 32-bit layer from Vibepollo's driver package. Revisit on a concrete game | — |
| 17 | **Capture timing** (`x-ss-video.captureTiming`, clock sync `0x5510/0x5511`) | **In Rubylight** (`core/media-policy/src/rtsp.rs:145`, `clock_sync.rs`), plus its own clock sync `0x5537` and phase lock | **no** | Already there | — |
| 18 | **Power actions** (`/power-actions/v1`) | **In Rubylight**, plus restart and shutdown (`host/stream/src/power_action.rs`) | **no** | Already there | — |
| 19 | **`ClueHostVersion` in `/serverinfo`** | **In Rubylight** as `RustHostVersion` plus a capability list in its native API | **no** | Clue detects features by capability; a version field is part of item 8 if wanted | — |
| 20 | **New pairings get full permissions** (`ca3045e62`) | **Different, safer.** The first device gets everything but file transfer; later ones get view-only unless the console chooses at pairing (`core/session/src/state.rs:36`) | **no** | Rubylight's default is safer and the console lets the owner pick | — |
| 21 | **Game library groundwork** (`apps.sync` with `library-key`, Playnite study, `cluehost-optimize revert-pending`) | **In Rubylight, much larger**: its own Rust library sync for Steam, Epic, EA, Ubisoft, GOG, Microsoft, Battle.net, ROMs, Playnite, with SteamGridDB art (`core/session/src/library/`) | **no** | It is already the "own Rust integration" the owner wants; `cluehost-optimize` was never written | — |
| 22 | **Settings clean-up** (130 → 97 in the app; encoder fixed to automatic, PyroWave off; idle-session default repaired) (PR #12) | **Not applicable**: Rubylight has its own settings catalog, presets and retired keys | **no** | It was a clean-up of the C++ host's settings and of the removed app | — |
| 23 | **One tray icon, start with Windows** (PR #5) | **In Rubylight**: one tray icon, the service starts with Windows | **no** | Already the case | — |
| 24 | **Seeded "Desktop" app**: `master`'s migration v3 removed the stock Desktop entry, which the Desktop mode replaces | **Rubylight seeds Vibepollo's "Desktop"** in a new `apps.json` (`state/lifecycle.rs:530`) | **port** (small) | With item 1, a new install would show a Desktop mode and a "Desktop" app. Stop seeding it for new installs; leave existing libraries alone | Merged (#33): a new library starts without it; an existing one keeps its own. Rubylight's test fixture keeps the stock library, because its tests launch that first app |
| 25 | **Measurement tools** (`tools/clue/photon`: photon test, full-screen noise at a fixed rate) | — | kept | Host-independent; kept as they are | Kept (`cluelight/tools/photon`) |
| 26 | **Studies and measurements** (`docs/clue/`, `docs/cluehost/`) | — | kept | Written against the C++ host; kept as history and as the baseline for "measure first" items | Kept in `DanielD2G/ClueHost` (`docs/clue/`, `docs/cluehost/`), not carried here |
| 27 | **Local PIN entry**: `cluehostctl.exe pin <PIN> --name <NAME>` pairs a device from this PC without the console, over `\\.\pipe\ClueHost.Control` (`CH/ui/cluehost-client/src/bin/cluehostctl.rs`, `CH/src/control/control_commands.cpp`, `pairing.submit_pin`) | **Missing.** The console's `/api/pin` and the native API's approval need a console login or a paired device; the PIN popup on the PC needs a person at it | **port** | Agents pair the test tablet with it, so every device test depends on it. A new pipe of its own, `\\.\pipe\ClueHost.Pairing`, local only, default access "Play games"; the CLI lives in `ui/cluehostctl` | Merged (#32), since renamed `cluelightctl` with the pipe `\\.\pipe\ClueLight.Pairing`; how to use it: [`pairing.md`](pairing.md) |

**Where Rubylight is ahead** (nothing to port; for the record): phase lock with the client, the host link-rate controller and its link notice, loss-driven FEC, frame-push capture from its own display driver, direct UDP input, a larger controller set, its library sync, QR pairing, signed-release tooling, CI with tests and clippy as gates.

### 6.2 Porting order

Merged in ClueHost and carried here: launch modes and Xbox mode (#30), the updater source (#31), local PIN entry (#32), Xbox mode ending with its session and no seeded Desktop app (#33), ClueHost's identity (#34 to #37), the product name, colours and mark (#39), and no in-app updates (#40). Done in `DanielD2G/ClueLight`: the product rename to ClueLight (item 8), every name a user sees or installs (service, registry, folders, firewall rule, tools); the C++ ClueHost's names stay only as the migration source. Next:

1. **Port 57989 by default** (item 8): the identity module's base port, checked against the console port, mDNS and the firewall rule.
2. **The release pipeline** (item 9): ClueLight's releases in `DanielD2G/ClueLight`, with their own tag scheme.
3. **Minimum QP** (item 13), only if a stream on this base shows the burst stall, measured first.

### 6.3 ClueLight's identity

The owner decided on 2026-12-11 that a build of this base replaces an installed C++ ClueHost, and that it never takes, changes or removes anything of an installed stock Rubylight. Running both hosts at once is not required: the ports stay Rubylight's and the drivers are shared, unchanged. The same day the product was renamed ClueLight. No build was ever installed under the names it had before (`ClueHost`, `ClueHostBeside`, `HKLM\SOFTWARE\Clue\ClueHost`, `Uninstall\ClueHost2`, `ClueHost Streaming`, "Start ClueHost.exe", "ClueHost local console"), so nothing migrates from them, and `cluelight/tools/check_package.py` fails if the setup still names one.

Every name that decides what is "ours" lives in one file, `RL/rust/core/session/src/cluelight_identity.rs`. The setup compiles it in; the service repeats only the profile folder and its own name, and tests keep the copies equal:

| What | ClueLight | Stock Rubylight | C++ ClueHost |
|---|---|---|---|
| Service | `ClueLight` (`ClueLightBeside` side by side) | `ApolloService` (`RubylightService`) | `ClueHostService` |
| Service record | `HKLM\SOFTWARE\Clue\ClueLight` | `HKLM\SOFTWARE\Rubylight` | `HKLM\SOFTWARE\ClueHost` |
| Apps & features | `Uninstall\ClueLight`, shown as "ClueLight", publisher ClueLight | `Uninstall\Butterpollo` | `Uninstall\ClueHost` |
| Profile | `%ProgramData%\ClueLight` | `%ProgramData%\Butterpollo` | `C:\ClueHost\config` |
| Portable profile | `%LocalAppData%\ClueLightPortable` | `%LocalAppData%\ButterpolloRust` | — |
| Install folder | `Program Files\ClueLight` | `Program Files\Rubylight` | `C:\ClueHost` |
| Firewall rule | `ClueLight` | `Rubylight` | `ClueHost`, `ClueHost WGC helper` |
| Start menu | `ClueLight.lnk` | `Rubylight.lnk` | `ClueHost.lnk` (see the migration below) |
| Launcher | `Start ClueLight.exe` | `Start Rubylight.exe` | — |
| Console certificate | `ClueLight local console` | `Rubylight local console` | — |
| Local tools | `cluelightctl.exe` (pipe `\\.\pipe\ClueLight.Pairing`), `cluelight-xbox-mode.exe` | — | `cluehostctl.exe` (pipe `\\.\pipe\ClueHost.Control`), `cluehost-xbox-mode.exe` |
| Host name when the PC's cannot be read | `ClueLight` | `Rubylight` | — |

None of ClueLight's names is one the C++ ClueHost or its uninstaller touches. As of `master` c1b7d1a054, they address everything by exact name: the service `ClueHostService`, `SOFTWARE\ClueHost` (deleted whole), `Uninstall\ClueHost`, and the firewall rules `ClueHost` and `ClueHost WGC helper`. They end only processes under `C:\ClueHost`, and remove their certificates by thumbprint. So uninstalling the old host after the new one is safe. The shared drivers keep their own state under `HKLM\SOFTWARE\Rubylight\VirtualDisplay` and `\VirtualGamepad`; that stays as it is, because the drivers are shared unchanged.

**What is ClueLight's.** ClueLight keeps Rubylight's executable names (`butterpollo.exe`, `butterpollo-service.exe`); only the launcher is renamed, to "Start ClueLight.exe", because people see it in the install folder and the Start menu. So the setup never decides by file name (`RL/rust/setup/src/cluelight_owner.rs`):

- A service is ClueLight's by its name (`ClueLight`, `ClueLightBeside`). Any other service that runs `butterpollo-service.exe` is stock Rubylight's (`ApolloService`, `RubylightService`), and the setup never stops, deletes or re-points it. Apollo's and Vibepollo's `ApolloService`, which runs `sunshinesvc.exe`, is still taken over.
- ClueLight's own processes are ended by their program's folder (the install folder and the folder of the installed ClueLight), never by name. Only the hosts a full install replaces (Sunshine, Apollo, Vibepollo) are still ended by their own executable names.
- The uninstall ends processes only in ClueLight's folder and tidies only ClueLight's own default folder.
- A package never ships a previous release's service from stock Rubylight's releases (`release/previous_service.py`). The developer scripts read ClueLight's record and services.
- Every program's version information names ClueLight as product and company.
- CI checks the package (`cluelight/tools/check_package.py`): the launcher's name, the version information, and that the setup names none of stock's services, keys or files, none of the names retired by the rename, and carries ClueLight's.

**What stock Rubylight's setup does to ClueLight.** Stock's setup reads services only by its fixed names (`OLD_SERVICES` and `RubylightService`, in `setup/src/detect.rs` and `uninstall.rs` `service_steps`), so it never stops, deletes or re-points the `ClueLight` service. But its install, update and uninstall end `butterpollo.exe` and `butterpollo-service.exe` by name, wherever they run (`install.rs` `install` and `uninstall.rs` `uninstall`, through `system::kill`). ClueLight's service then restarts by its failure actions (after 5 s, 5 s, then 30 s; the count resets daily) and starts its host again, so a stream running on ClueLight at that moment drops. Stock removes the shared drivers only when uninstalled with `--remove-drivers`. ClueLight then has no virtual display: a stream uses the physical display, and the host logs that the virtual display driver is unavailable and why (`display_session/virtual_dd.rs`), as the console's driver status does (`virtual_display/driver.rs` `problem_text`). ClueLight's service sets the driver up again a minute after it finds it missing, unless a stream is running and at most once a day per driver (`service/src/driver_watch.rs`); running ClueLight's setup, or `butterpollo-setup.exe --repair-drivers --now` from its folder, does it at once.

**The driver rule** (`RL/rust/setup/src/cluelight_drivers.rs`). ClueLight ships Rubylight's display, gamepad and USB audio drivers unchanged. Windows keeps one copy of each, the last setup to install one wins, and a host drives only a driver that speaks exactly its protocol. So while stock Rubylight is installed (its Apps entry `Uninstall\Butterpollo`, or an `ApolloService` that runs `butterpollo-service.exe`):

- ClueLight's setup, update and repair (including the service's daily repair) install the drivers only when ClueLight is built on the same Rubylight release as the installed one, whose drivers are then the same. Otherwise they leave the drivers as stock installed them, and the setup's notes and log say why. They never downgrade stock's drivers or replace them with another release's.
- ClueLight's uninstall never removes the drivers, with or without `--remove-drivers`, and says so.
- If ClueLight meets a driver that speaks another protocol, its log (once) and its console's driver status say that the driver is shared with Rubylight and that another release has probably set it up, and what to do.

The consequence: a ClueLight built on an older Rubylight release than the installed stock one runs against stock's drivers. If their protocol changed, ClueLight's virtual display or gamepad does not work until a ClueLight on the same release is installed, or stock Rubylight is uninstalled and ClueLight's setup run again. Stock Rubylight itself is never broken by ClueLight.

**The migration from the C++ ClueHost** (`RL/rust/setup/src/cluehost_migration.rs`). A full installation replaces the C++ ClueHost as Rubylight's setup replaces Vibepollo:

1. The scan takes its Apps entry (`Uninstall\ClueHost`, shown as "ClueHost") for a previous host and calls it "ClueHost (previous host)". Its service `ClueHostService` is one of the previous hosts' services. Its test installations (`ClueHost-<id>`) are left alone.
2. Setup stops `ClueHostService` and imports the settings, paired devices and apps from its `config\` folder (`butterpollo.exe --import-config`, as for Vibepollo, of which it is a fork). The import keeps `sunshine.conf`'s values, so the C++ ClueHost's port, 57989 by default, comes along, and an installed stock Rubylight keeps 47989 (read from `core/session/src/migration.rs`, not observed).
3. It runs the C++ ClueHost's `uninstall.exe --silent --relocated --dir <its folder>` and waits. Without `--relocated`, that uninstaller copies itself to `%TEMP%`, starts the copy and exits at once, and setup would go on while the copy still runs. It removes the service, its record, its Apps entry, its firewall rules and its `ClueHost.lnk`. It keeps `config\`, so `C:\ClueHost` stays with the settings in it until the user deletes it. It keeps the drivers when an `ApolloService` exists (stock Rubylight's), and otherwise removes Vibepollo's display driver and its own gamepad driver, which ClueLight does not use.
4. Setup removes the firewall rules "ClueHost" and "ClueHost WGC helper" in case the uninstaller left them, and any `ClueHostService` still there.
5. Setup removes the C++ ClueHost's shortcut `ClueHost.lnk` (Start menu and public desktop) in case the uninstaller left it, by `cluehost_migration::remove_stale_shortcut`: only in a full installation, and only when this run removed the C++ ClueHost itself or the program the shortcut opens no longer exists. Never while the C++ ClueHost is installed, and never side by side. Upstream's own clean-up of an earlier shortcut (`cluelight_identity::LEGACY_START_MENU_LINK`, removed on every install, update and uninstall, side by side included) cannot carry that rule, so it names a file nothing creates, `ClueLight console.lnk`.

Side by side, the C++ ClueHost stays as it is, and so do its firewall rules and its shortcut. ClueLight's update and uninstall remove those rules only once the C++ ClueHost is gone.

### 6.4 Updates, and what still contacts upstream's releases

**No in-app updates yet** (`RL/rust/host/stream/src/cluelight_updates.rs`). Rubylight's updater installs Rubylight's own releases, which would replace ClueLight with stock Rubylight, so a ClueLight build has no release source until ClueLight publishes its own (`release_repository()` is `None`). Until then:

- the release check contacts nobody, and nothing can be queued, downloaded or run;
- the native API leaves `update` out of `/capabilities`, so a client that follows Nightjar's rule (`update` listed and Host control) shows no update button;
- `GET /api/native/v1/update` still answers, with `install_supported: false`. The field means "this host can install updates itself", which without a release source it cannot, even as the installed service. `latest_version` is null and `phase` is `idle`;
- `POST /api/native/v1/update/install` and the console's install routes are refused with "In-app updates are not available in this ClueLight build." (409 `update_unavailable` on the native API);
- the console's Updates panel shows that sentence (`updates_unavailable` in `GET /api/updates`) instead of the release status and Check now, and the tray's Check for updates says it instead of "ClueLight is up to date".

What turning updates on takes is part of the release pipeline (item 9):

- `release_repository()` names `DanielD2G/ClueLight` (this repository's releases, never `DanielD2G/ClueHost`'s), and the check and the installer's URL check read it instead of `updater::REPOSITORIES`;
- the installer asset is `cluelight-setup-<version>.exe` (a new entry in `INSTALLERS`), checked against GitHub's SHA-256 digest as today;
- a version scheme that stays newer than the running host's version across upstream merges;
- a check that setup's `--update` (`setup/src/update.rs`) stops and replaces only ClueLight's own files and service, by the owner rule and the driver rule;
- a real update from one ClueLight release to the next.

**The NVIDIA component still comes from Rubylight's releases** (`RL/rust/host/stream/src/nvidia_component.rs`, which reads `updater::REPOSITORIES`). This is the one remaining contact with upstream's repository:

- It runs only when the user downloads the component from the console, or after an update when an earlier version's component is installed.
- It reads the release tagged `v<the host's version>` from `RamazanKara/Rubylight` and downloads that release's component archive.
- The archive is checked against GitHub's SHA-256 digest, and NVIDIA's files in it against the digests compiled into the host. It installs nothing else and replaces nothing of ClueLight's.
- When Rubylight has no release with that tag, the download fails with "Rubylight <version> has no published release to download the NVIDIA components from". When the release lacks the archive, it fails with "this version's release has no <name> yet; try again once it is published". Either way, the console shows the error and nothing is installed.
- After an update, the background fetch keeps the earlier component and retries, from 5 minutes up to an hour apart, until it succeeds or the component is removed.
- So it works while ClueLight carries the version of a published Rubylight release. Once ClueLight's versions move away from Rubylight's, it needs ClueLight's releases to carry the archive too (the release pipeline).

---

## 7. What a client sees

The Clue threads rely on this section. No field a client reads names the product, and the rename to ClueLight changes none of them, except the host-name fallback below.

| Surface | What a ClueLight host announces |
|---|---|
| `/serverinfo` `hostname`, mDNS `_nvstream._tcp` instance | The PC's name (or the `sunshine_name` setting), as stock. Only the fallback, used when the PC's name cannot be read, is the product's name instead of "Rubylight" |
| `/serverinfo` `appversion`, `GfeVersion`, pairing certificate (CN `Sunshine`) | As stock |
| `/serverinfo` `RustHost*` fields, native API `/capabilities` `host` (`version` = Rubylight's version) | As stock: they mark a Rubylight-family host |
| Native API `features` | As stock, except that `update` is never listed (section 6.4) |
| Library (`/applist`, native `/library`) | The four launch modes with their reserved UUIDs (`7fffffe4` to `7fffffe7-0000-4000-8000-00000000c1e0`, `cluelight/AGENTS.md`) |
| Console TLS certificate (clients see only its hash) | Its own root, named after the product |

**For clients:**
- A ClueLight host is told from stock Rubylight only by the launch modes' reserved UUIDs in its library and by `update` never being listed.
- Clients treat it as a Rubylight-protocol host and gate every feature on what the host announces (capabilities, features, the library), **never on a product name, host name or version**.

---

## 8. Xbox mode on a stock Rubylight

ClueLight publishes Xbox mode itself (section 7). A PC that runs **stock Rubylight** instead can get the same mode from `cluelight-xbox-mode.exe` alone, without ClueHost or ClueLight. CI's `xbox-mode-helper` job builds it and uploads it as the `cluelight-xbox-mode` artifact.

The program has no console window of its own, so PowerShell would return at once. Pipe it so that PowerShell waits, shows its output and sets the exit code:

```powershell
& .\cluelight-xbox-mode.exe install-rubylight | Out-Host; "exit code $LASTEXITCODE"
& .\cluelight-xbox-mode.exe uninstall-rubylight | Out-Host; "exit code $LASTEXITCODE"
```

Each command first checks, as the user who runs it, everything that needs no rights. A refusal or "nothing to do" ends there without an administrator prompt. Only a real change asks for an administrator (a UAC prompt) and prints what the elevated run did. Neither command stops or restarts Rubylight: the host reads `apps.json` again at the next app list or launch.

**`install-rubylight` changes:**
- Copies the program to `%ProgramFiles%\Clue Xbox Mode\clue-xbox-mode.exe`. No installer or uninstaller of Rubylight, ClueLight or the C++ ClueHost owns that folder, so removing one of them cannot leave the entry pointing at a missing file. That is what happened when the ClueLight install removed `C:\ClueHost\cluehost-xbox-mode.exe` on 2026-12-12.
- Finds the library the way the host does: the profile `%ProgramData%\Butterpollo\config`, then the `file_apps` setting of its `sunshine.conf` (UTF-16, UTF-8 or Windows-1252, as the host reads it; absolute, or relative to the profile), else `apps.json`.
- Copies the library to `backups\apps.json.before-clue-xbox-mode-<time>` beside it, then adds the "Xbox mode" entry with Clue's reserved UUID `7fffffe7-0000-4000-8000-00000000c1e0`:
  - Desktop's virtual screen (`virtual-display-layout: exclusive`);
  - the preparation command `"…\clue-xbox-mode.exe" enter` / `exit`, not elevated;
  - `terminate-on-pause: true`.
- Every other entry and field stays. The file is written as the host writes it, flushed to disk and replaced in one step. If the host saves the library in the meantime, the edit is made again on the saved file.
- An existing entry with that UUID whose one preparation command runs an Xbox mode helper (`*xbox-mode.exe enter` / `exit`, any folder) is pointed at the new copy, and gets `terminate-on-pause` if it has none. A value already set stays.
- An entry with that UUID that runs anything else is someone's own setup: the command stops and changes nothing.
- It refuses, changing nothing, in these cases:
  - Windows has no Xbox mode for the user (`status`).
  - Stock Rubylight is not installed. That is decided by its Apps & features entry (`Uninstall\Butterpollo` and the `butterpollo.exe` in its folder), not by the profile folder, which Rubylight's uninstall keeps.
  - Rubylight has not created its profile yet.
  - The library cannot be read as one.
- When ClueLight is the only host, it says that ClueLight publishes Xbox mode itself and does nothing.
- Run again, it changes nothing and asks for nothing.

**`uninstall-rubylight`:**
- Refuses while a stream is in Xbox mode: the helper has saved a desktop and Windows is still in the mode. That session's `exit` needs the program.
- Otherwise removes only the entry that runs its own copy, however the path is written (it compares files, not spellings), and backs the library up first.
- Then removes the copy and its folder, unless an app still in the library runs the copy. An entry that runs another helper, such as ClueLight's, stays, and so does an entry it does not recognise as its own.
- Run from the installed copy itself, it deletes the copy a few seconds after it exits. Nothing is queued for the next restart.

**What happens on disconnect:**
- With `terminate-on-pause`, Rubylight closes Xbox mode as soon as its last streaming device leaves: Quit, closing the client, or a dropped connection. The `exit` then takes Windows out of Xbox mode and puts the windows back. Without it, stock Rubylight keeps the app running after a disconnect and Windows stays in Xbox mode until someone quits the app. ClueLight's own Xbox mode instead ends with its session (`launch_modes::end_with_session`).
- A client that reconnects after a dropped connection starts Xbox mode again rather than resuming it.

Stock Rubylight does not run the helper's `recover` at start. After a host crash in the middle of a session, run `clue-xbox-mode.exe recover` (or `exit`) by hand. The helper keeps its saved desktop in `%LOCALAPPDATA%\ClueLight\xbox-mode.json` either way.
