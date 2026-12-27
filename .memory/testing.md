# Testing

## GitHub Actions

Workflow: `.github/workflows/aura-phase0.yml` (`workflow_dispatch`, and push to
this branch). Jobs:

1. `windows-unit` — `cargo test -p aura-mods -p aura-agility` on
   `windows-latest`. Covers config parser, path normalizer, overlay priority,
   add-on scan, `dlclist.xml` injection, layout, Agility version parsing.
2. `windows-build` — `cargo build --release -p larp -p aura-stubs` on
   `windows-latest`, then checks with `dumpbin /EXPORTS` that `aura.exe`,
   `vodka.exe`, `larp.exe` export `D3D12SDKVersion` and `D3D12SDKPath`, and
   that `aura.exe` is next to `D3D12\D3D12Core.dll` when the folder is copied
   beside it (Agility folder check).

## On the user's Windows PC (game spikes, not possible in CI)

1. Build: `cargo build --release -p larp -p aura-stubs`.
2. Copy `target\release\aura.exe`, `vodka.exe`, `larp.exe`, `aura_core.dll`
   and `D3D12\` into `<APP_ROOT>\bin\` (the launcher's folder).
3. Add `[Mods]` to `data\<TITLEID>\settings.ini` when needed:
   `ModProfile=VODKA`, `EnableMods=1`, `EnablePlugins=1`.
4. Trace the title's file opens: set `LARP_TRACE_FILES=1` (the launcher removes
   `LARP_*` env vars; launch `bin\aura.exe run ...` directly with the same
   arguments, or add `[Mods]` support and check `aura_mods.log` after a run).
   `aura_mods.log` then has one `trace <api>: <relative> -> ...` line per
   distinct open; check whether a `dlclist.xml` line appears.
5. Rebuilt `.rpf`: put a rebuilt `x64\...\*.rpf` in `mods\x64\...\` and see
   whether the title rejects it (signature check). Read `aura_mods.log` for the
   redirect line and the game's own message.
6. `.asi` test plugin: place a DLL that scans `game_scarlett_master.exe` for a
   known byte pattern in `plugins\` and check that it loads and finds it.
