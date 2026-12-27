# Testing

## GitHub Actions

Workflow: `.github/workflows/aura-phase0.yml` (`workflow_dispatch`, and push to
this branch). Jobs:

1. `windows-unit` — `cargo test -p aura-mods -p aura-agility` on
   `windows-latest`. Covers config parser, path normalizer, overlay priority,
   add-on scan, `dlclist.xml` injection, layout, Agility version parsing.
2. `windows-build` — on `windows-latest`:
   - `cargo check -p larp -p aura-stubs` (full Windows type-check);
   - `cargo build --release -p larp -p aura-stubs` (builds `aura_core.dll`,
     `aura.exe`, `vodka.exe`, `larp.exe`);
   - checks all four files exist;
   - copies `D3D12\` beside `target\release\aura.exe` when present in the
     checkout (release packages already keep `D3D12\` in `bin\`);
   - `cargo test -p aura-stubs --test agility_exports` — parses every stub PE
     image and asserts the export table has `D3D12SDKVersion` and
     `D3D12SDKPath`, and checks the path string is `.\D3D12\`.

On failure the workflow adds `::error` annotations with the compiler lines and
uploads `check.log`, `build.log` and the built exes as the
`aura-phase0-build-logs` artifact.

## Local (Linux) checks used while editing
- `cargo test -p aura-mods -p aura-agility` — pure logic tests.
- `cargo check -p aura-stubs --tests` — compiles the stub launcher and the
  Agility test for Linux (the test itself needs Windows PE files).
- Scratch crate at `/tmp/wincheck` that path-includes
  `apps/larp/src/mods/{hook,win,log,profile,vfs}.rs` and runs
  `cargo check --target x86_64-pc-windows-msvc` — catches Windows-only type
  errors in those modules without the full shader build.

## On the user's Windows PC (game spikes, not possible in CI)

Smoke script: `tools/aura-mods-smoke.ps1` (PowerShell). It runs a short game
start with the mod layer on (intro skipped, stopped after `-Seconds`), adds a
temporary `[Mods]` to the settings file the engine reads (restored at the end),
checks `aura_mods.log` and `logs\play.log`, and compares the game folder before
and after. It writes `aura-mods-report-<date>.zip` in the AURA folder.

```
powershell -ExecutionPolicy Bypass -File tools\aura-mods-smoke.ps1 -AppRoot "C:\AURA"
powershell -ExecutionPolicy Bypass -File tools\aura-mods-smoke.ps1 -AppRoot "C:\AURA" -AllProfiles -Seconds 20
powershell -ExecutionPolicy Bypass -File tools\aura-mods-smoke.ps1 -AppRoot "C:\AURA" -Build -AsiPath C:\path\Test.asi -FullHash
```

The manual steps below are the fallback when the script cannot run.

1. Build: `cargo build --release -p larp -p aura-stubs`.
2. Copy `target\release\aura.exe`, `vodka.exe`, `larp.exe`, `aura_core.dll`
   and `D3D12\` into `<APP_ROOT>\bin\` (the launcher's folder).
3. Add `[Mods]` to `data\<TITLEID>\settings.ini` when needed:
   `ModProfile=VODKA`, `EnableMods=1`, `EnablePlugins=1`.
4. Trace the title's file opens: set `LARP_TRACE_FILES=1` (the launcher removes
   `LARP_*` env vars; launch `bin\aura.exe run ...` directly with the same
   arguments), then check `aura_mods.log` (next to the exe) for
   `trace <api>: <relative> -> ...` lines; check whether a `dlclist.xml` line
   appears.
5. Rebuilt `.rpf`: put a rebuilt `x64\...\*.rpf` in `mods\x64\...\` and see
   whether the title rejects it (signature check). Read `aura_mods.log` for the
   redirect line and the game's own message.
6. `.asi` test plugin: place a DLL that scans `game_scarlett_master.exe` for a
   known byte pattern in `plugins\` and check that it loads and finds it.
7. Window title / module name: place an `.asi` that logs `GetModuleFileNameW(NULL)`
   and enumerates its own window titles, and check `AURA` / `VODKA` / `LARP`.
8. Base game files must stay unchanged (hash the game folder before/after).
