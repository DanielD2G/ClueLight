# What ClueLight calls itself

ClueLight's host is Rubylight's, so its text says "Rubylight" wherever upstream wrote it. Renaming every one would touch about 100 upstream files and 500 lines, each a possible conflict at every upstream release. So ClueLight renames only what a user sees often, guards those places with tests, and leaves the rest as upstream wrote it. This file says which is which and why.

## Where the product is ClueLight

| Where | What says ClueLight | Guarded by |
|---|---|---|
| Setup (`rust/setup`) | Every dialog, progress line, note, error and the log header | `setup/src/cluelight_branding.rs` `setup_names_the_product_cluelight`: fails on any string that names the product Rubylight, or ClueHost outside what means the C++ ClueHost (`cluehost_migration.rs` and the lines in `LEGACY`) |
| Tray (`windows/io/src/tray`) | The menu (Open, Restart, Quit ClueLight) and the tooltip | `windows/io/src/tray/tests.rs` |
| Tray notices (`host/stream/src/maintenance.rs`, `multiclient.rs`) | "ClueLight update" and "ClueLight is up to date" (shown once ClueLight has a release source; until then "ClueLight updates" says in-app updates are not available, `cluelight/docs/README.md` 6.4), the guest-join notice | `cluelight_branding.rs` `the_hosts_tray_notices_name_cluelight` |
| Command line (`host/src/cli.rs`) | `--help` and the sign-in message | — |
| Host name (`host/stream/src/network.rs` `host_name`) | The name clients show when neither `sunshine_name` nor the PC's name can be read | — |
| Web console | The page title, the header, sign-in, first-run setup, the guest join card, browser play (`/play`), Troubleshoot's host panel, and the restart, quit, save and update prompts | `web/ClueLightBranding.test.mjs`: each covered file takes the name from `web/src/lib/cluelight.ts` (`PRODUCT`) and has no other "Rubylight" in its code |

Setup uses the literal "ClueLight" in its strings rather than formatting in `cluelight_identity::PRODUCT`: that would have turned about 40 plain literals and 6 `&str` constants into `format!` calls. The guard test is stricter than the constant, and it asserts that `PRODUCT` is "ClueLight". The console has no translation layer, so it gets one constant, `PRODUCT`, used only in the covered files.

## ClueLight's colours and mark

Every surface uses ClueLight's colours and mark, not Rubylight's crimson and its "R":

- `web/src/styles/cluelight-theme.css` sets only colour tokens over Rubylight's `tokens.css`, which stays as upstream wrote it. Each entry loads it right after `tokens.css`. The dark theme is ClueLight's Graphite palette (`docs/cluehost/mockups/cluehost-steam/identity.md` in `DanielD2G/ClueHost`: `#0A0B0D` background, `#121417` panels, `#1A9FFF` accent). The light theme keeps Rubylight's neutrals with ClueLight's blue, darkened to keep 4.5:1.
- The brand mark (`web/src/components/BrandMark.svelte`) and the favicon (`host/web/src/web/webrtc_routes.rs`) are ClueLight's mark, the app icon ClueLight had (`docs/readme/icons/app.svg` in `DanielD2G/ClueHost`): a window glyph in `#1A9FFF` on a navy square.
- `web/ClueLightTheme.test.mjs` checks the merged tokens with upstream's contrast pairs. It also fails if `tokens.css` gains an accent or brand token that ClueLight's theme does not set, or if ClueLight's theme sets a token `tokens.css` no longer has. `RawCssValues.test.mjs` allows raw colours in `cluelight-theme.css` as it does in `tokens.css`.
- **The app icon** `rust/assets/butterpollo.ico` (the programs, setup's windows and dialogs, the tray) is drawn by `rust/assets/make-cluelight-icon.ps1` with the same mark. Upstream's `make-icon.ps1` still draws the "R", so after an upstream merge that changes the icon, run ClueLight's script again (and re-record the service's inputs: the icon is one).
- **The tray** (`windows/io/src/tray/status.rs`): the brand and status badge colours are ClueLight's; `status_tests.rs` reads them from `cluelight-theme.css` over `tokens.css`.
- **The pairing popup** (`windows/io/src/pairing_popup.rs`): Graphite surfaces, and ClueLight's blue for the focused button and its border.
- **The couch menu** (`core/session/src/couch_menu_model/theme_70.rs`, `widgets.rs` `badge`): Graphite colours, the blue focused row with dark text, and ClueLight's mark in the header. Its test reads the tokens from `cluelight-theme.css` over `tokens.css`, and its golden hashes are ClueLight's.

Left as upstream drew them: the covers made for games without artwork (`web/src/components/library/cover-generator.ts`) pick from several hues, one of them a ruby; they tell games apart and are not the brand.

## What still says "Rubylight", and why

- **Where it means stock Rubylight.** The driver rule and the owner checks (`setup/src/cluelight_drivers.rs`, `cluelight_owner.rs`) speak of the other host on purpose.
- **The shared drivers.** Their device names ("Rubylight display", "Rubylight virtual gamepad") and hardware IDs (`Root\RubylightVDisplay`, …) belong to the drivers, which ClueLight ships unchanged and shares with stock Rubylight.
- **Upstream releases.** "Rubylight 2.6.x" and the like name a release of the upstream project.
- **The installer's file name.** `rubylight-setup.exe` in setup's usage text; the release pipeline decides it.
- **The rest of the console.** Panel descriptions, hints, settings help (`web/src/lib/schema/*.gen.ts`, generated upstream), errors, banners and empty states in pages a user opens now and then. About 140 occurrences in about 55 files, comments included.
- **The rest of the host.** Console warnings, error texts and log lines in `host/`, `windows/`, `core/` and `service/`: about 370 strings, mostly read in a log or a support bundle.
- **Protocol names.** The `X-Rubylight-Poll` and `X-Rubylight-Signature` headers are part of the host's API and webhooks.
- **Credits and licence texts.** They name the upstream project and its author, and stay as they are.
- **Code comments and module docs.**

To rename one of these later, move it to the covered list above with its guard, so an upstream merge cannot bring it back.

## State shared with stock Rubylight

Four names are not branding: they identify state on the PC that stock Rubylight uses too. They stay "Rubylight", as the drivers do: ClueLight shares with stock Rubylight and never fights it.

| Name | Where | What a rename would cost |
|---|---|---|
| NVIDIA driver profile `Rubylight` | `windows/graphics/src/nvidia_profile.rs` `PROFILE_NAME` | A second NVIDIA profile for the same `butterpollo.exe`; NVIDIA applies one profile per executable, so the two hosts would fight over it |
| Neural Rendering marker `by: "Rubylight"` | `core/session/src/neural/manifest.rs` `PLACED_BY` | Files already placed in game folders by either host carry this marker, and removal trusts no other. Renamed, each host would leave the other's files in the game folders |
| Nucleus Co-op profile title `Rubylight` | `core/session/src/nucleus/profile.rs` `TITLE` | Nucleus numbers profiles by position; a second title adds a second profile to each game instead of reusing the one already there |
| Transfers folder `Downloads\Rubylight` | `windows/io/src/user_folder.rs` `DEFAULT_SUBFOLDER` | A second folder in the user's Downloads, with no migration of the files already in the first. A user can already pick another folder in the settings |
