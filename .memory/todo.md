# TODO

## Done (Phase 0 + Phase 1 core)
- `crates/aura-mods`: config (`[Mods]`), path/overlay priority, add-on scan,
  `dlclist.xml` injection, folder layout, game-dir discovery — unit tests pass.
- `crates/aura-agility`: Agility SDK data exports (`D3D12SDKVersion`,
  `D3D12SDKPath=.\D3D12\`) moved out of the engine into the stubs.
- `apps/aura-stubs`: `aura.exe`, `vodka.exe`, `larp.exe` load `aura_core.dll`
  beside the stub and call `RunAuraEngine("AURA"|"VODKA"|"LARP")`.
- `apps/larp`: `aura_core.dll` keeps the full CLI (`cli_main(stub)`); host VFS
  hooks (`NtCreateFile`, `CreateFileW/A/2`, `GetFileAttributes*`,
  `FindFirstFile*`), profile spoof (PEB/Ldr, image path, module-file-name
  hooks, window title), ordered proxies, late `.asi` loading, `.luau`
  detect-and-log, `LARP_TRACE_FILES=1` trace, `aura_mods.log`.
- GitHub Actions workflow `aura-phase0.yml`: unit tests + Windows release build
  + Agility export test.

## Remaining (needs the game on Windows)
- Run the game spikes in [testing.md](testing.md): file-open trace, `dlclist.xml`
  open check, rebuilt `.rpf` signature check, window title / `.asi` check.
- Decide spec §7 open questions from the spike results (in-guest hooks vs
  host-only, `dlclist.xml` injection point, `.luau` contract, legacy mods).
- Fill the "Phase 0 findings" section in `docs/aura-mods-vfs-spec.md`.

## Later phases (from the spec, not started)
- Phase 2: real `.rpf` read support inside archives (blocked by no-guest-patch
  constraint; see spec §7).
- Phase 3: loose streaming files and add-on pack mounts inside the title
  (blocked; needs decision).
- Plugin host API for `.luau` (no Lua runtime in AURA yet).
