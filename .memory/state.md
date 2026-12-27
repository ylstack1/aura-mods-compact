# Continue here

Last update: 2026-12-27

## Current state (commit `9710068`, branch `freebuff/f0c182e64a288bacff5949b8`)
- Windows CI is green: run `52181354576` (latest code commit `9710068`).
  - `cargo test -p aura-mods -p aura-agility`: 40 passed.
  - `cargo check -p larp -p aura-stubs`: passed.
  - `cargo build --release -p larp -p aura-stubs`: passed.
  - `cargo test -p aura-stubs --test agility_exports`: passed
    (`aura.exe`, `vodka.exe`, `larp.exe` export `D3D12SDKVersion` and
    `D3D12SDKPath`).
- Working tree is clean for code; this file is the only pending doc change.

## What exists now
- `crates/aura-mods`: pure mod logic (`config`, `path`, `addons`, `layout`).
- `crates/aura-agility`: Agility exports and version choice.
- `apps/aura-stubs`: `aura.exe`, `vodka.exe`, `larp.exe`. Each loads
  `aura_core.dll` beside itself and calls `RunAuraEngine(profile)`.
- `apps/larp`: engine DLL (`aura_core.dll`) with the unchanged CLI and the
  new mod layer in `src/mods/`:
  - `engine.rs`: startup order and late plugin trigger.
  - `profile.rs`: PEB/Ldr rename, image path, window title tag, module name hooks.
  - `vfs.rs`: host file hooks and `LARP_TRACE_FILES=1` trace.
  - `plugins.rs`: proxies and late `.asi` loading; `.luau` detect-and-log.
  - `hook.rs`: inline x64 detours (`iced-x86`).
  - `win.rs`: Win32 helpers.
- `.github/workflows/aura-phase0.yml`: Windows CI (force-added; `.github/workflows/` is gitignored).
- `docs/aura-mods-vfs-spec.md`: spec; §9 has Phase 0 findings.

## Next steps
1. On a Windows PC with the game, run the steps in [testing.md](testing.md):
   trace file opens, check `dlclist.xml`, check a rebuilt `.rpf`, check window
   title and `.asi` pattern scan.
2. Put the results in `docs/aura-mods-vfs-spec.md` §9 and update
   [todo.md](todo.md) / [blockers.md](blockers.md).
3. Use the results to answer spec §7 open questions before Phase 2/3.

## Fixed things not to break
- Do not edit `distro/AURA/bin/launch-aura.ps1`; `<ENGINE_DIR>` is `bin\`.
- `D3D12\` must stay beside the stub exe. Agility exports must stay on the stubs.
- Do not patch bytes in `game_scarlett_master.exe`; VFS only.
- Old loader (`mods\*.dll|*.asi`) runs only with `LARP_LEGACY_MOD_LOAD=1`.
- `.luau` is detect-and-log only.

## CI tips
- Push triggers `aura-phase0` (path filter: crates/aura-*, apps/larp,
  apps/aura-stubs, Cargo files, workflow).
- Get the run ID from `GITHUB_LIST_WORKFLOW_RUNS_FOR_A_REPOSITORY` with
  `head_sha`, then `GITHUB_LIST_JOBS_FOR_A_WORKFLOW_RUN`.
- Do not use unauthenticated `curl` to `api.github.com`: the shared IP hits the
  60/hour rate limit quickly.
- Logs: build/test errors are in check-run annotations (workflow writes
  `::error` lines).
