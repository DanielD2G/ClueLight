# ClueLight — fork rules (branch `clue/main`)

ClueLight is ClueHost on the Rubylight base: Clue's streaming host, built on Rubylight, the Rust host by its author, RamazanKara ([`RamazanKara/Rubylight`](https://github.com/RamazanKara/Rubylight), GPL-3.0). This repository is a GitHub fork of Rubylight. Upstream's tree sits at the repository root with its full history, and ClueLight's changes are on top in the branch `clue/main`. `main` is an untouched mirror of upstream. The installed product is still named ClueHost until the rename lands. How the base was made, how to merge a newer Rubylight release and what has been ported from ClueHost's C++ host are in [`cluelight/docs/README.md`](docs/README.md). These rules apply to any person or agent who touches this repository, and **where upstream's root `AGENTS.md` says otherwise, this file wins**.

## Language

- **Everything written to this repository and to GitHub is in English only:** code, comments, log and UI source strings, docs, studies, commit messages, branch names, PR and issue titles and descriptions, and release notes.
- Conversation with the owner may be in Spanish, but nothing in Spanish gets committed or posted.

## This is a fork: never act on upstream

- `gh` defaults to the parent repository in a fork. Run `gh repo set-default DanielD2G/ClueLight` in every checkout, and pass `--repo DanielD2G/ClueLight` on every `gh pr`, `gh issue`, `gh run` and `gh workflow` call.
- **Never open a pull request, issue, comment or review on `RamazanKara/Rubylight`, and never push to it.** Upstream's `AGENTS.md` tells agents to use `gh -R RamazanKara/Rubylight`, to reply on its issues and to tag its releases. None of that applies here.
- Do not push to `main`, to any upstream branch or to any tag. Never push a `v*` tag: upstream's tags are in the fork, and ClueLight's release tags will have their own scheme. Do not use GitHub's "Sync fork" on any branch but `main`.
- Keep the `upstream` remote's push URL disabled (`git remote set-url --push upstream DISABLED`).

## Upstream comes first

- The repository root is Rubylight's tree. Upstream releases several times a day, and every line ClueLight changes in it can conflict at the next merge. So:
  - Put ClueLight's code in **new files** (new modules, new crates) wherever possible, and keep edits to upstream files to the few lines that wire them in.
  - Mark every edit to an upstream file with a `// ClueHost:` comment (`<!-- ClueHost: -->`, `/* ClueHost: */`), and list the file in `cluelight/docs/README.md`, section "Upstream files ClueHost changes". The markers become `ClueLight:` with the product rename.
  - Never reformat, rename or move upstream files. Never delete upstream files you don't use: a deleted file turns each upstream change to it into a conflict.
- Everything ClueLight owns outside upstream's tree lives in `cluelight/`. The exceptions are `.github/workflows/cluelight.yml`, `.github/CODEOWNERS`, `.github/pull_request_template.md`, and the marked blocks at the top of the root `README.md`, `AGENTS.md` and `CLAUDE.md`.
- Edit upstream's root `AGENTS.md` and `CLAUDE.md` only inside their ClueLight block. They are upstream's rules for Rubylight itself; where they conflict with this file (product name, update source, client, repository), this file wins.
- Upstream's workflows in `.github/workflows/` stay untouched and are **disabled at repository level**. This repository's CI is `.github/workflows/cluelight.yml`. A merge from upstream that adds a workflow file must disable it (`gh workflow disable <file> --repo DanielD2G/ClueLight`) before the merge is pushed.

## Platform and clients

- **ClueLight is Windows-only.** The code, the drivers and the tests target Windows 11.
- **Clue is the client that matters.** Nightjar (Rubylight's own client) and other Moonlight clients may keep working, but they do not have to.
- **Gate features on capabilities, never on the host's name or version.** Clue detects what a host can do from what it announces.

## Launch modes

- The host publishes four launch modes, which Clue shows at the top of the Library, apart from the app list. They are built in (not entries of `apps.json`) and carry four reserved UUIDs that Clue recognises:
  - **Desktop** `7fffffe4-0000-4000-8000-00000000c1e0`: a single virtual screen that replaces the user's monitor (`exclusive` layout).
  - **Second screen** `7fffffe5-0000-4000-8000-00000000c1e0`: adds a virtual screen and leaves the monitor on (`extended` layout).
  - **Mirror** `7fffffe6-0000-4000-8000-00000000c1e0`: streams the user's monitor as it is, with no virtual screen.
  - **Xbox mode** `7fffffe7-0000-4000-8000-00000000c1e0`: Desktop's screen, with Windows in its Xbox mode (the full screen experience) for the length of the session. Published only if Windows supports it on that PC and `cluehost-xbox-mode.exe` is installed next to the host.
- Xbox mode is turned on and off by `cluehost-xbox-mode.exe` (`cluelight/ui/cluehost-xbox-mode`), which the host runs as the user. `enter` is the last step of preparing the session, and `exit` the first step when it ends. `exit` also puts back the windows that Windows minimizes when leaving the mode. On startup the host runs `recover`, which undoes a session that never ended; it never touches an Xbox mode the user turned on.

## Build and tests

- Rubylight's build: from a VS 2022 developer PowerShell, `rust\build.ps1 -MsysRoot C:\msys64 -FetchDependencies -Stage Build`. `cluelight/docs/README.md` lists what it needs and downloads.
- ClueLight's tools in `cluelight/ui/` (the Xbox mode helper and `cluehostctl`): from `cluelight/ui/`, under `vcvars64.bat`, run `cargo test --workspace` and `cargo clippy --workspace --all-targets`. Don't use Git Bash: its `link.exe` shadows MSVC's.
- To pair a test device from this PC without the console: `cluehostctl.exe pin <PIN> --name <NAME>` ([`cluelight/docs/pairing.md`](docs/pairing.md)).
- Do not run the built host on a PC where Rubylight or ClueHost is installed and running: it uses the same ports and the same drivers.

## Repository

- Add files with explicit paths.
- Pull requests go against `clue/main`, never against `main`.
