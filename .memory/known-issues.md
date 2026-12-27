# Known issues and differences from the PRD/spec

## Launcher layout is `bin\`, not `engine\`

- The PRD/spec says the unmodified launcher starts `engine\aura.exe` and
  `D3D12\` moves under `engine\`.
- The real launcher in this repo (`distro/AURA/bin/launch-aura.ps1`) starts
  `<APP_ROOT>\bin\aura.exe run "<title>" --execute ...` and also calls
  `bin\aura.exe nv-profile` at start. `bin\D3D12\` is already the Agility SDK
  folder beside the exe.
- Implementation therefore treats `<ENGINE_DIR>` as `<APP_ROOT>\bin` (the stub
  folder), which keeps the launcher unchanged. `engine\plugins` in the spec is
  `<ENGINE_DIR>\plugins` = `<APP_ROOT>\bin\plugins`.

## The launcher runs the CLI, not a title-only entry

- The stub exe must answer `run ...`, `nv-profile`, `config`, `zip-logs`, etc.
  `aura_core::cli_main(stub_profile)` keeps the whole existing CLI.
- Stubs do not link the engine statically: each stub loads `aura_core.dll`
  from its own folder with `LoadLibraryW` and calls the exported
  `RunAuraEngine(const wchar_t*)` (C ABI, profile name `AURA`/`VODKA`/`LARP`).
  This keeps one shared engine DLL and puts the Agility exports on the stub
  exe, as Windows requires.

## Agility exports moved to the stubs

- `D3D12SDKVersion` and `D3D12SDKPath` (`.\\D3D12\\`) are now in
  `crates/aura-agility` and linked into the stub exes. The stub `build.rs`
  uses `/EXPORT:D3D12SDKVersion,DATA` and `/EXPORT:D3D12SDKPath,DATA`; the CI
  test `agility_exports` checks the PE export tables.

## `D` drive is not treated as a title drive

- `files.rs` only mounts `G:` (title folder) and `T:` (temp). `D:` is a host
  drive on many PCs, so only `G:` is mapped by drive alone; `D:\...` is mapped
  only when the absolute path is under `GAME_ROOT`.

## `GetModuleFileNameW(NULL)` for the title

- The title's own `GetModuleFileName(NULL)` is HLE-bound in `kernel32.rs` and
  returns the original title path. The spoof hook changes only what plugins,
  proxies and trainers in the host see.

## Plugin timing

- `.asi` plugins load after the title image is mapped and imports are bound
  (`run.rs`, just after `image.bind_imports`), not before mapping as the old
  `mods::load_mods` did.
- The old loader (`mods\*.dll|*.asi`) still exists and runs only with
  `LARP_LEGACY_MOD_LOAD=1`.

## Directory listing is not merged

- `FindFirstFileW` / `FindFirstFileExW` with a wildcard redirects the whole
  folder to the first overlay folder that exists, so base entries in that
  folder are not listed. A merged listing needs handle-level `FindNextFileW`
  / `FindClose` hooks; this waits for the trace (spec Phase 2).

## DLL search directories are not changed

- Spec §4.4 step 1 (`AddDllDirectory` for `ENGINE_DIR` and `APP_ROOT`) is not
  done. Proxies and plugins load by full path. Changing the default search
  order could change how graphics DLLs are found, so it is left as it is.

## `dlclist.xml` generation

- The generated overlay is made once per run on the first `dlclist.xml`
  request, and a stale file from an earlier run is deleted at startup. If the
  game's original `dlclist.xml` cannot be read as a file, the generation is
  skipped (logged once) and the original is served.
- Negative lookup cache: missing overlay parent folders are remembered for the
  rest of the run. A mod folder created while the game runs is not seen until
  the next start; a removed overlay file restores the original immediately.

## Open decisions from the spec

- Phase 3 in-guest detours (fiDevice, streamer, packfile tables, RPF signature
  bypass) conflict with the no-guest-byte-patch constraint and are not built.
- `.luau` is detect-and-log only (no Lua host exists).
- `%LOCALAPPDATA%\larp\mods` is active for `LARP` and `ModProfile=AUTO`;
  `%LOCALAPPDATA%\VODKA\mods` is active for `VODKA` only.
