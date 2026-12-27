# AURA Multi-Profile Mod Loader & VFS — Research Notes and Implementation Spec

Status: **plan / spec only, no code written yet.**
Goal: implement the PRD (multi-profile `.rpf` overrides, add-on packs, loose
streaming files, `.asi` / `.luau` plugins) on top of the real AURA codebase,
with no launcher changes, no graphics/shader changes, and no byte patches in
the mapped title image.

---

## 1. Research: how the runners load mods today

### 1.1 This repository (AURA, a fork of larp)

What exists now:

| Piece | Where | What it does |
|---|---|---|
| Mod loader | `apps/larp/src/mods.rs` `load_mods` | Loads every `.dll` / `.asi` in `<root>\mods`, `<exe-dir>\mods`, `%LOCALAPPDATA%\larp\mods` with `LoadLibraryW`, top level only, name order, dedup by file name. `LARP_NO_MODS=1` turns it off. |
| Plugin host rule | `mods.rs` `ASI_HOSTS` | `.asi` files next to a loaded `ViceHook.dll` are left to ViceHook, which loads them itself from `%TEMP%\ViceHook`. |
| Proxy DLLs | `mods.rs` `load_winmm` | Only `winmm.dll` is pre-loaded by full path (delay-loaded in `build.rs`). `xinput1_4.dll` is picked up by Windows because `larp.exe` imports it. |
| Host name alias | `apps/larp/src/host_name.rs` | `LARP_HOST_NAME=<file>` temporarily rewrites the PEB `Ldr` main-module entry (`FullDllName` + `BaseDllName`) while mods load, then restores it. Uses `LdrLockLoaderLock` and leaks the new strings. |
| Title image | `crates/larp-loader/src/prepare.rs` | Title exe is mapped as `larp-image-<hash16>.dll` (e.g. `larp-image-b99f876b74d4a77f.dll`). Real path kept in `larp_hle::runtime::image_path`. Title's `GetModuleFileName(NULL)` (HLE) returns the original `game_scarlett_master.exe` path, not the host exe. |
| Virtual drives | `crates/larp-hle/src/modules/files.rs` | `G:` is mounted to the title folder and `T:` to temp (`run.rs` `mount_at('G', title_dir)`). **Every title file import** (`CreateFileW/A/2`, `GetFileAttributes*`, `FindFirstFile*`, ...) is bound to Rust HLE wrappers. They translate `G:\...` to the host folder and call the **host** `kernel32` function. |
| DirectStorage | `crates/larp-hle/src/modules/dstorage.rs` | Opens the title's files through `files::CreateFileW` → host `kernel32!CreateFileW`, and reopens handles with `ReOpenFile` + `NtReadFile`. |
| Agility SDK | `apps/larp/src/agility.rs`, `build.rs` | `D3D12SDKVersion` / `D3D12SDKPath` are exported from the exe; `d3d12.dll` and `winmm.dll` are delay-loaded. |

Consequences that matter for the PRD:

1. **The host wrapper layer already sees every title file open.** Because the
   HLE `files` module translates title paths and calls host `kernel32`, a hook
   on host `kernel32` / `kernelbase` / `ntdll` catches title opens **and**
   DirectStorage opens, without touching a single byte of the mapped title.
   This is the strongest hook point AURA has.
2. The title never calls host `GetModuleFileNameW(NULL)` itself; external
   plugins in the same process do. So spoofer hooks only change what plugins,
   proxies and trainers see.
3. `std::env::current_exe()` inside the core returns the real stub path
   (`engine\aura.exe` etc.), not the title. `APP_ROOT` = parent of the stub
   folder, `GAME_ROOT` = configured game folder (`game-dir.txt`,
   `options.ini` `game_dir`, `LARP_GAME_DIR`).
4. Today's loader has **no VFS**, **no `.rpf` redirect**, **no loose files**,
   **no add-on DLC**, **no profile**, **no `.luau`**. Plugins load before the
   title is mapped, so pattern scans of `game_scarlett_master.exe` find
   nothing new (the title is not yet in memory).

### 1.2 larp forks and VODKA

| Runner | Mods folder | Plugin entry | Notes |
|---|---|---|---|
| larp (LarpCity / newer) | `<root>\mods`, `<bin>\mods`, `%LOCALAPPDATA%\larp\mods` | Loads `.dll`/`.asi` itself | First folder with `ViceHook.dll` wins for ViceHook-managed plugins. |
| larp-more-better | `mods\` next to its `bin` folder, or `LARP_MODS_DIR` | Native loader, split early (proxy DLLs) and late (after title mapped) | Recognises proxy names (`xinput1_*`, `dxgi`, `dinput8`, `winmm`, `winhttp`, `version`, `d3d12`, ...); skips an XInput forwarder if the native loader will start the host itself. |
| SHADDER | `engine\mods\` | Native loader | Engine executable lives in `engine\`. |
| VODKA (and forks) | `mods\` beside `vodka.exe` or `%LOCALAPPDATA%\VODKA\mods` | Native / loader beside `vodka.exe` | No `bin\` folder. Layout is flat: `vodka.exe`, `game-dir.txt`, `logs\`, `mods\`. |
| ViceHook | — | Hosts `.asi` plugins, loads them from `%TEMP%\ViceHook` copies | Loads neighbours of `ViceHook.dll`; reload key Insert. Plugins load when the game starts, not at DLL load. |

### 1.3 OpenSix `xinput1_4.dll` (GTA VI under larp)

- Proxy DLL beside the runner. Forwards all XInput exports (named + ordinal-only
  exports 100–104, 108) to the system DLL loaded by full path.
- Hooks Win32 file APIs with **MinHook** on `kernelbase` (fallback `kernel32`):
  `CreateFileW/A`, `CreateFile2`, `GetFileAttributesW/A`, `GetFileAttributesExW/A`,
  plus trace hooks on `ReadFile`, `SetFilePointerEx`.
- Redirects only **plain read opens** (`OPEN_EXISTING`, no write access bits) from
  `<game>\<rel>` to `<game>\mods\<rel>`, with a recursion guard for paths under
  `mods\`. Everything else passes through untouched.
- Game folder from `game_dir` in `options.ini`, `game-dir.txt`, or
  `OPENSIX_GAME_DIR` / `LARP_GAME_DIR`.
- `.asi` plugins load **after** the game image exists: a worker thread polls
  module names for `larp-image-*` (up to 60 s) and then calls `LoadLibraryW`
  on each `*.asi` in `<game>\asi`. This matters because GTA VI `.asi` plugins
  byte-pattern scan the mapped game image.
- Add-on vehicles/peds are added at run time by extending the game's in-memory
  packfile tables (entries appended at the end, then registered with the
  title's registration function found by RVA/pattern). Not done by editing
  `dlclist.xml`.

### 1.4 vicerpf-modloader (multi-layer mod loader)

- Hooks the **title's imported** `CreateFileW` / `CreateFile2` after imports are
  bound, and also **Windows' own `kernelbase!CreateFileW`** for layers that map
  the title first (larp-more-better). Without the Windows-level hook,
  DirectStorage opened the original archive at the rebuilt file's offsets and
  the title aborted on a zlib chunk check.
- Hooks `GetFileAttributesW` / `GetFileAttributesExW` so added archives answer
  existence checks.
- Finds functions by **byte patterns** in the title, never fixed addresses;
  features switch off with a log line if a pattern is not found.
- **Never patches the title entry point bytes** (some other loaders scan them);
  hooks the CRT start-up after the entry jump instead.
- **Archive signature check:** a rebuilt `.rpf` usually fails the title's
  signature check. The loader changes one instruction in memory (in-guest) to
  make it pass, and keeps the check on when every file's size is unchanged.
- **Loose files not on disk** (`mods\loose\<mod>\<mount>\<path>`, e.g.
  `common:/data/version.txt`) are served by hooking the title's
  `fiDevice::GetDevice` and returning the title's own `fiDeviceRelative`
  pointed at the mod folder. A pure file-API hook is not enough for paths that
  live inside an RPF.
- **Loose stream files** (`.yft`, `.ytd`, `.ztyp`, `.zmap`, ...) are put into
  the title's streamer by hooking `RegisterStreamingFile` and the start-up
  pack registration; files are matched by type + 32-bit hash or 64-bit key.
  A loose resource is a 16-byte `RSC8` header + uncompressed payload; compressed
  `.ztyp` crashes the title.
- Coroq/DirectStorage details: handles can be reopened (`ReOpenFile`); hooks
  must follow the reopened handle. `NtReadFile` is the lowest read point.
- Known VODKA quirk: VODKA's `CreateFileW` rewrites `G:\` to the game folder;
  a mods folder on a real `G:` drive must be opened by Windows' own
  `CreateFileW` via volume path.

### 1.5 What the research means for the PRD

| PRD item | Reality | Verdict |
|---|---|---|
| 3.1 shared DLL + 3 stubs | Repo is Rust (Cargo), not C++. Current binary is `apps/larp` → `larp.exe`. | Do it in Rust: core as `cdylib`, three small bin stubs. Must keep Agility SDK data exports on the **exe** (stub), see §4.1. |
| 3.2 `GetModuleFileName` + PEB spoof | Existing `host_name.rs` already renames the PEB `Ldr` entry, temporarily. HLE keeps title's own `GetModuleFileName` correct. | Extend: persistent per-profile, add `ProcessParameters->ImagePathName`, hook host `GetModuleFileNameW/A`, window title tag. |
| 3.3 ordered proxy / plugin chain | Existing loader only pre-loads `winmm.dll`; `xinput1_4.dll` works because the exe imports it; `.asi` load too early for pattern scans. | Add ordered proxy list + `.asi`/`.luau` scan, and **split load into before-title and after-title phases**. |
| 3.4 VFS via `NtCreateFile` / `CreateFileW` | Host-level hooks do catch title opens via HLE `files` and DirectStorage. File-level redirects work. Loose files **inside** archives/mounts do not. | Host-layer VFS for whole files + `.rpf` + dirs. Separate, clearly-scoped stage for in-archive loose files / streamer. |
| 3.5 `dlclist.xml` injection + add-ons | GTA V reads `dlclist.xml` from inside `update.rpf`; GTA VI's dlclist/mount behaviour is not confirmed by any public source (OpenSix adds entries to packfile tables instead). | Trace first. Serve a modified `dlclist.xml` only if the title actually opens one. Keep packfile-level add-on support as fallback option. |
| Constraint 3: no guest byte patches | Any in-guest detour (fiDevice, streamer registration, archive signature check) writes bytes into the mapped title. | **Conflict.** Host-layer work respects it. In-archive loose files, streamer registration and archive signature bypass cannot be done host-only. Decide explicitly at the phase 3 gate. |

---

## 2. Scope and non-goals

In scope:
- Build layout: `aura_core.dll` + `aura.exe`, `vodka.exe`, `larp.exe` stubs in `engine\`.
- `[Mods]` parsing from `settings.ini`.
- Profiles `AURA` / `VODKA` / `LARP` with identity spoofing.
- Ordered proxy DLL chain + plugin loading from `plugins\` and `engine\plugins\`.
- Host-layer VFS overlay for `.rpf`, loose files on disk, data files, directory
  attributes and existence checks, plus `dlclist.xml` overlay file.
- Add-on pack discovery under `mods\addons\`.
- `aura_mods.log` diagnostics.
- Automatic creation of the directory layout.

Out of scope (unchanged):
- D3D12 translation, DXR fallback, shader workarounds, pipelines, settings menu.
- `settings.ini` graphics keys and their parser.
- Launcher (`Aura Launcher.exe`), `configure.cmd`, `aura.cmd`.
- Base game file contents.

---

## 3. Decisions that differ from the PRD (and why)

1. **Rust, not C++.** The engine is Rust. The shared core is a Rust `cdylib`
   exporting a C ABI entry point; the stubs are Rust `bin`s. No C++ build system
   is introduced.
2. **Host-layer hooks are the primary VFS.** Because HLE `files` calls host
   `kernel32`, hooking `kernelbase`/`ntdll` is enough for the title and
   DirectStorage, and respects "no guest byte patches". Hook list in §4.5.
3. **Plugin load timing.** Plugin `DllMain` must run after the title image is
   mapped for pattern scans to work (OpenSix and vicerpf both do this). Proxy
   DLLs that must be present before graphics init load early; `.asi`/`.luau`
   plugins load after the title image exists (or after the CRT start-up hook,
   if stage 2 is approved).
4. **`[Mods]` can live in two places.** The launcher writes
   `<data>\<TITLEID>\settings.ini`, not `<APP_ROOT>\settings.ini`. Parse both:
   `data\<TITLEID>\settings.ini` first (launcher's file), then
   `<APP_ROOT>\settings.ini`; same `[Mods]` keys, never rewrite the file.
5. **Profile overlay priority stays exactly as the PRD states.** An optional
   `%LOCALAPPDATA%\VODKA\mods` check is added only for the `VODKA` profile,
   after the three PRD priorities, because that is VODKA's documented folder.
6. **`mods\loose` / `mods\stream` / `mods\data`:** the PRD puts loose files in
   `mods\stream\` and `mods\data\`. Keep that as the AURA layout. Files on disk
   are handled by host hooks. Files that exist only inside an RPF need stage 2.
7. **Archive signature check is an explicit gate, not an assumed feature.** Do
   not silently patch the title. If rebuilt RPFs fail the title's signature
   check, stop and pick a decision at the gate (see §7).

---

## 4. Detailed design

### 4.1 Build and layout

Cargo changes:
- Split `apps/larp` into:
  - `crates/aura-core` (or keep `apps/larp` as the core): `crate-type = ["rlib", "cdylib"]`.
    Recommended: keep the existing code in `apps/larp` and add a `[lib]`
    `crate-type = ["rlib", "cdylib"]` target named `aura_core`, with `main.rs`
    reduced to the CLI/stub entry. Binaries are separate minimal packages so
    `cargo build --release -p aura-core` does not build the CLI twice.
  - `apps/aura-stubs` with three `[[bin]]` targets: `aura`, `vodka`, `larp`.
    Each `main.rs` is ~10 lines: get the stub profile name, call
    `aura_core::run_engine(profile)`; it forwards to the same
    `RunAuraEngine` logic.
- Export from the DLL:
  `#[no_mangle] pub extern "C" fn RunAuraEngine(profile: *const u16) -> i32`
  (`profile` is a NUL-terminated UTF-16 profile name: `AURA`, `VODKA`, `LARP`).
  The stub passes its own compile-time constant. The core also derives the
  stub's exe path with `GetModuleFileNameW(NULL)` before any spoofer hook is
  installed and uses that for `APP_ROOT` / `ENGINE_DIR`.
- Command line, current directory and environment are process-wide and need no
  forwarding. `settings.ini` path is resolved in the core (§4.2).
- **Agility SDK:** Windows reads `D3D12SDKVersion` / `D3D12SDKPath` from the
  **main exe**, not from a DLL. Keep the `#[unsafe(no_mangle)] #[used]`
  statics and `/EXPORT:...,DATA` link args **in each stub bin** (and in any
  future core bin), and keep `/DELAYLOAD:d3d12.dll` + `delayimp.lib` on the
  core. `agility::choose()` must write the stub exe's exported
  `D3D12SDKVersion`, not a private copy, or pass the chosen version back to
  the stub before the first D3D12 use. Simplest: keep `agility` and its static
  in a small shared rlib compiled into each stub, and have the stub call
  `agility::choose()` before entering the core.
- `D3D12\` folder is loaded relative to the exe. Stubs live in `engine\`, so
  the folder is `engine\D3D12\` (or the launcher's existing location — verify
  against the actual AURA package layout before moving). Add a startup log
  line with the resolved path and chosen SDK version.
- Target output mapping (release build script or `cargo` target dir copy):
  `engine\aura.exe`, `engine\vodka.exe`, `engine\larp.exe`,
  `engine\aura_core.dll`.

Directory layout (created at startup if missing, never overwrite existing
files):
```
<APP_ROOT>\
  settings.ini                 (optional [Mods] only; launcher's file elsewhere)
  mods\
    addons\<pack>\dlc.rpf
    stream\                    (loose .yft .ytd .meta ...)
    data\
  plugins\                     (*.asi)
  engine\
    aura.exe vodka.exe larp.exe
    aura_core.dll
    plugins\                   (*.asi, engine-local)
```
`APP_ROOT` = parent of the directory holding the running stub.
`GAME_ROOT` = `game-dir.txt` in `APP_ROOT` or `ENGINE_DIR`, else `options.ini`
`game_dir` in `APP_ROOT`, else `LARP_GAME_DIR` (same order OpenSix uses).

### 4.2 `[Mods]` configuration

New module `aura_core::mods::config` (pure Rust, unit-testable, no Windows API):
- INI parser: case-insensitive keys and section name, `;` and `#` comments,
  trim spaces, strip matched surrounding quotes, tolerate CRLF, UTF-8 BOM.
- Search order for the settings file:
  1. `data\<TITLEID>\settings.ini` under `APP_DATA_ROOT` (`LARP_DATA_DIR` or
     `%LOCALAPPDATA%\larp\data`), with `TITLEID` parsed from
     `<GAME_ROOT>\MicrosoftGame.config` (`Game/TitleId`) and verified.
     This is the file `run.rs` already uses.
  2. `<APP_ROOT>\settings.ini`.
  3. `<ENGINE_DIR>\settings.ini`.
  First existing file wins; log the path used.
- Keys and defaults:
  | Key | Values | Default |
  |---|---|---|
  | `ModProfile` | `AUTO`, `AURA`, `VODKA`, `LARP` | `AUTO` (the stub's profile) |
  | `EnableMods` | `0` / `1` | `1` |
  | `EnablePlugins` | `0` / `1` | `1` |
- Rules:
  - `ModProfile=AUTO` → active profile = stub profile.
  - `ModProfile=VODKA|LARP` → forces the active profile even when launched via
    `aura.exe` (launcher path).
  - Unknown values → warn and fall back to the stub profile.
  - `EnableMods=0` → no VFS redirects, no add-on scan; proxy/plugin loading
    still follows `EnablePlugins`.
  - `EnablePlugins=0` → no plugin scan. Proxy DLLs still load if "ordered
    proxy chain" is considered part of mods? **Decision:** proxies load only
    when `EnablePlugins=1`; `winmm`/MFG stays as today and independent.
  - `LARP_NO_MODS=1` remains supported as a master off-switch (backward compat).
  - Reload: config is read once at startup. No live reload needed. (Optional
    later: re-read on next launch only.)

### 4.3 Profile identity spoofing

Profiles: `AURA`, `VODKA`, `LARP`. Active profile from §4.2.

- Capture first, before installing any hook: real stub path, `APP_ROOT`,
  `ENGINE_DIR`, `GAME_ROOT`, `LOCALAPPDATA`.
- For `VODKA` / `LARP`:
  1. **PEB/LDR:** rename the main module's `Ldr` `FullDllName` and `BaseDllName`
     to the same folder with `vodka.exe` / `larp.exe`, permanently (not
     restored). Reuse `host_name.rs` code, keep its loader-lock logic, keep
     old buffers alive (leak) so readers never see freed memory.
  2. **PEB `ProcessParameters->ImagePathName`:** replace with the same path.
     x64 offsets: `PEB->ProcessParameters` at `+0x20`;
     `RTL_USER_PROCESS_PARAMETERS.ImagePathName` at `+0x60` (UNICODE_STRING).
     Verify offsets on Windows 10/11 x64 with a test. Do not touch
     `CommandLine` (the title's args) — log a note.
  3. **`GetModuleFileNameW` / `GetModuleFileNameA` hooks** (on `kernelbase`,
     fallback `kernel32`):
     - Only when `hModule == NULL`.
     - Return `<real folder>\vodka.exe` or `\larp.exe`, same buffer/NUL/truncation
       contract as Windows (return `size`, set `ERROR_INSUFFICIENT_BUFFER` when
       truncated).
     - Recursion guard: the hook computes the real name with the original
       function, never through itself.
     - Other modules (`hModule != NULL`) pass through, so the core's own
       `current_exe()` (which uses the module handle) still sees the real stub.
     - For `AURA`: return the real stub path (`aura.exe`), no rewrite.
  4. **Window title:** append ` [VODKA]` or ` [LARP]` once to the main D3D12
     window title. Implement after the window exists: hook `SetWindowTextW` on
     `user32` (host) and tag when the call targets the main title window, or
     tag the window returned by the host's `CreateWindowExW` used by the GPU
     layer (`larp-gpu/src/host.rs` creates the window). Avoid double tags;
     never tag child windows or the hidden message window. Accept a small
     startup poll (`GetWindowThreadProcessId` + visible top-level window with a
     non-empty title) as fallback, once.
  5. `host_name.rs` `LARP_HOST_NAME` continues to work for the `AURA` profile;
     when a `VODKA`/`LARP` profile is active, the profile name wins and
     `LARP_HOST_NAME` is ignored with a log line.
- `AURA` profile: no rewriting; hooks not installed.

### 4.4 Proxy DLL and plugin chain

Load order at startup (after config, before title mapping unless noted):
1. Configure DLL search paths: `SetDefaultDllDirectories` must keep system32
   first; use `AddDllDirectory` for `ENGINE_DIR` and `APP_ROOT` (and keep
   `SetDllDirectoryW` behavior compatible; call `SetDllDirectoryW("")` only if
   needed to keep safe search order). Never put `APP_ROOT` ahead of system32
   for system DLL names. Log the directories.
2. **Ordered proxy chain**, only if file exists; load by full path with
   `LoadLibraryW`:
   1. `xinput1_4.dll`
   2. `winhttp.dll`
   3. `dinput8.dll`
   Look in `ENGINE_DIR` first, then `APP_ROOT`. Skip a proxy if a module with
   that base name is already loaded (e.g. `xinput1_4.dll` may already be
   loaded through the exe's import table): log "already loaded" and do not
   call `LoadLibraryW` again.
   `winmm.dll` + MFG Unlocker keep their current path and order
   (`mods::load_mfg`, `load_winmm`), before this chain.
3. **Early plugin phase** (before title mapping): only modules that must be
   present before the title starts — none by default for `.asi`; keep existing
   `.dll` mods behavior for the `AURA` profile? **Decision:** to avoid breaking
   existing mods, keep the legacy `mods\` `.dll`/`.asi` pass at the old point
   **only if** a legacy marker is present (`LARP_LEGACY_MOD_LOAD=1`) or no
   new layout is used; by default use the new phased loader below. Log this
   clearly. (This is the one backward-compatibility risk; call it out in
   release notes.)
4. **Title mapping** (unchanged `run::run`; hooks must be installed before the
   first title file open; title image module name `larp-image-<hash>.dll`).
5. **Late plugin phase** (after title image is mapped and imports bound, before
   title entry runs if possible):
   - Trigger: a `LdrRegisterDllNotification` callback on `larp-image-*` or an
     existing `runtime::main_image()` check (larp maps the image itself, so a
     direct callback from `run.rs` after `larp::loader::load` is simplest and
     has no polling delay). Do **not** load plugins from `DllMain`.
   - Scan `APP_ROOT\plugins\*.asi` and `ENGINE_DIR\plugins\*.asi` (top level,
     name order, dedup by lower-case file name, `APP_ROOT` first). Keep the
     `ASI_HOSTS` rule (`ViceHook.dll`): if a folder contains a host that loaded
     successfully, leave its `.asi` to it.
   - `.asi` = `LoadLibraryW` of the full path. A `.asi` is a normal x64 DLL.
     Log success (module base) or `GetLastError`.
   - `.luau`: PRD mentions `.luau` plugins. There is no Lua runtime in this
     repo. **Spec:** scan `*.luau` and log "found, no Lua host loaded" unless
     a host provides a `luau_register` export (not present today). Do not
     invent a scripting engine in this project. If a Lua host DLL is present in
     `plugins\`, load it before `.luau` files and let it register them
     (same delegation model as `ASI_HOSTS`). Add `luau` host to `ASI_HOSTS`
     logic only when a real host contract is known.
   - Keep loaded module handles for the process lifetime.
6. Unload/restore: none; modules stay loaded until process exit.

### 4.5 Host-layer VFS overlay

Hook library: add a pinned, MIT/BSD-licensed x64 hooking crate that builds from
source (MinHook bindings crate or equivalent); no checked-in binaries. Used only
on Windows. All hooks are installed once and can be disabled per feature.

**Hook table** (all on host system DLLs; resolve `kernelbase` first, fallback
`kernel32`, except where noted):

| API | Purpose | Notes |
|---|---|---|
| `NtCreateFile` (ntdll) | Primary file open redirect | Lowest layer; catches Win32 and native opens. Rewrites `OBJECT_ATTRIBUTES->ObjectName` only for plain read opens (`DesiredAccess` has no write/delete bits, `CreateDisposition == FILE_OPEN` / `FILE_OPEN_IF` only for existence checks? keep read-only rule). Handle `RootDirectory != NULL` by skipping (CreateFileW hook covers those). |
| `CreateFileW`, `CreateFileA` (kernelbase) | Title (via HLE) + DirectStorage + plugins | Covers what `NtCreateFile` hook might miss and what the title's HLE wrappers call. Reentrancy guard makes double hooking harmless. |
| `CreateFile2` | Title (Bink) / UWP-style opens | Same redirect. |
| `GetFileAttributesW/A` | Existence/attribute checks | Mod file attributes, or mod directory if overlay is a folder. |
| `GetFileAttributesExW/A` | Size/attributes checks | Must report the **mod file's size** so `.rpf` size checks pass. |
| `FindFirstFileW`, `FindFirstFileExW` | Directory listings | Merge: if the queried directory is under `GAME_ROOT` and an overlay directory exists, redirect the directory to the overlay; for merged listings, only handle exact file query first (stage 1: redirect directory if overlay dir exists; stage 2: merge entries, see §7). |
| `ReOpenFile` (optional) | Keep handle mapping for logs | Reopen of a redirected handle is already on the mod file; no redirect needed. |
| `GetFinalPathNameByHandleW` (optional) | Logging/tools | Do not rewrite (OpenSix/vicerpf don't; rewriting may break DirectStorage). |
| `GetModuleFileNameW/A` | Spoofing | §4.3. |

Reentrancy and safety rules (all hooks):
- Thread-local recursion guard (`thread_local! Cell<bool>`); if already inside a
  hook, call the original directly.
- Hooks must never panic: wrap bodies in `catch_unwind` or write them with no
  panicking operations. Any error → call original with original arguments.
- No `LoadLibrary`, no first-time lazy init that loads DLLs, no blocking on
  locks that another hooked thread may hold. Hook installation happens on the
  main thread before title code runs; the VFS state is built once and then
  read-only (`OnceLock` + `RwLock` for reloadable add-on list; lookups take a
  read lock, never call Win32 while holding it except the final existence
  check via the **original** `GetFileAttributesW` pointer).
- Do not log inside hooks with allocations on every call: log only redirects
  (deduplicated per relative path) and errors. Pre-allocate and guard log lock
  with `try_lock` or a dedicated std mutex that never calls hooked APIs.
- Only **read** opens are redirected. Any write/create/delete/truncate
  disposition or write access bit passes through unchanged.
- Never redirect a path that already resolves inside any overlay folder
  (prevents loops when the game or a plugin opens `mods\...`).
- Handle buffer lifetime: for `NtCreateFile`, the rewritten `UNICODE_STRING`
  buffer lives in a thread-local `Vec<u16>` that is valid until the original
  call returns. Reset `ObjectName` after the call? No: the kernel copies the
  name during the call; keep it valid through the call and restore the pointer
  afterwards to avoid dangling-pointer use by the caller.
- `NtCreateFile` NT path forms: normalize `\??\C:\...`, `\??\UNC\...`,
  `\Device\HarddiskV olumeN\...` (resolve volume device → drive letter once at
  startup with `QueryDosDeviceW`), and relative paths with `RootDirectory`
  (skip). Convert DOS overlay path back to NT form `\??\<abs>` for the rewrite.
  Paths that are not under `GAME_ROOT` or a virtual console volume pass
  through.
- Case-insensitivity: compare volume/game-root prefixes with `eq_ignore_ascii_case`.
- Long paths: use `\\?\` prefix for overlay targets ≥ 248 chars (same rule as
  `files.rs`).

**Path normalization algorithm:**
1. Reject null/empty; reject if reentrancy guard set.
2. Convert to an absolute DOS path:
   - `\\?\X:\...` strip `\\?\` unless long-path target needed.
   - `X:\...` where `X` is `G` (title drive) or `D` (console update volume, per
     PRD) → relative = path after `X:\`.
   - `X:` bare or `X:foo` → relative `foo` (same as `files.rs`).
   - Absolute path under `GAME_ROOT` or under `APP_ROOT\mods` → relative after
     `GAME_ROOT`.
   - Any path under an overlay folder → return "no redirect".
   - Relative path without drive → resolve against `GAME_ROOT` only if it
     resolves to an existing game file? Keep strict: treat relative paths as
     relative to `GAME_ROOT` (vicerpf does this); this catches titles that open
     `data\...` without a drive.
   - `common:/...`, `platform:/...`, `update:/...` RAGE mount syntax: translate
     to relative path only if the host file layer receives such a path (log
     first; likely it does not — see stage 2).
3. Normalize separators to `\`, collapse `.` and empty components, resolve
   `..` without escaping root (if it escapes → no redirect).
4. Reject any component that would escape or contains `:` after the drive.
5. Build candidate list in priority order (skip missing/deleted):
   - P1 `<APP_ROOT>\mods\<rel>`
   - P2 `%LOCALAPPDATA%\larp\mods\<rel>` when active profile is `LARP` or
     `AUTO` (the PRD's wording; for `AUTO`, the stub profile is `AURA` or the
     forced profile; treat `LARP` profile and `AUTO`-with-LARP as active, and
     for `AUTO`-with-AURA include it too as the PRD says "or AUTO")
   - P3 `<GAME_ROOT>\mods\<rel>`
   - P4 (VODKA only, optional): `%LOCALAPPDATA%\VODKA\mods\<rel>`
   - Special: `dlcpacks:/<pack>/<rest>` → `<APP_ROOT>\mods\addons\<pack>\<rest>`;
     also check `<pack>\dlc.rpf` mappings (see §4.7).
6. Existence check must use the **original** `GetFileAttributesW`/`GetFileAttributesExW`
   function pointers (not hooked), and must require a regular file (not a
   directory) for file opens. If the request is for a directory or a wildcard
   pattern, use the directory rule.
7. First existing candidate wins. Log once per `(relative, overlay)` pair:
   `redirect <rel> -> <overlay path>`.
8. `.rpf`: same as any file. Because the handle points at the real overlay file,
   `GetFileSizeEx`, `GetFileInformationByHandle`, reads and `ReOpenFile` all
   see the overlay file's true size — no packfile size mismatch. Refuse overlay
   files that are zero bytes or start with `\0` (incomplete copies) and fall
   back to the original with a warning (same as vicerpf).
9. If the chosen overlay fails to open (`INVALID_HANDLE_VALUE`), fall back to
   the original path and log once with the error (uninstall/race safety).

**RPF signature check** (open item): if the title rejects an overridden
`.rpf` because its signature no longer matches, host-layer hooks cannot fix
that without changing what the title reads in memory. Options are listed in
§7; no fixed-address patch and no entry-point patch is allowed.

### 4.6 Loose streaming and data files

Two distinct cases, keep them apart:

A. **Whole files on disk** (e.g. `G:\data\...`, `update\update.rpf`,
   `.rpf` archives, loose `.meta`/`.xml`/`.txt`/`.ytd` files that the title
   opens by path): covered by §4.5 host hooks. `mods\stream\*.yft/.ytd/.meta`
   and `mods\data\...` are found only if the title opens those files by path
   under `GAME_ROOT`. `stream\` files named with their relative path
   (e.g. `mods\stream\x64\levels\...\foo.ytd`) match the PRD's
   `<relative_path>` rule; if mods put flat names in `mods\stream\`, add a
   name-only fallback search within `mods\stream\` for files the title asks
   for only by base name after a full-path miss (log it; keep `stream\` last
   priority after P1–P4 so exact paths always win). This fallback must be
   index-based (scan `mods\stream` once, map lower-case base name → path) to
   avoid scanning disk per open.
B. **Files inside RPF archives / RAGE mounts** (`common:/data/...`, streamed
   `.yft`/`.ztyp` that live in `packs.rpf`, models replaced by hash):
   host file hooks do not see these as file opens. True support needs one of:
   - `fiDevice::GetDevice` hook (loose files under mounts), and
   - raw streamer registration hook (loose streamed resources), and
   - packfile-level entry additions (add-on peds/vehicles/weapons).
   These are in-guest hooks and conflict with constraint 3. They are **stage
   3**, behind an explicit decision gate (§7). Do not fake them in stage 1.

### 4.7 Add-on DLC packs and `dlclist.xml`

On startup (if `EnableMods=1`):
1. Scan `<APP_ROOT>\mods\addons\*` for immediate subdirectories that contain
   `dlc.rpf`. Record `(pack_name, dir, dlc.rpf size/mtime)`. Log each pack and
   skip empty/zero `dlc.rpf`.
2. Map `dlcpacks:/<pack_name>/<rest>` requests to
   `<APP_ROOT>\mods\addons\<pack_name>\<rest>` in the VFS resolver (case-
   insensitive pack name match against the discovered list). Also map any
   path ending `\dlcpacks\<pack_name>\<rest>` that the title builds from
   `GAME_ROOT` / `update` to the same addon folder.
3. `dlclist.xml` injection:
   - Resolve any request whose file name is `dlclist.xml` (case-insensitive)
     through the VFS to a **generated overlay file**
     `<APP_DATA_ROOT>\aura\generated\dlclist\<id>.xml`:
     read the original file (via original APIs, from the game folder or from
     an extracted path the title provides), insert
     `<Item>dlcpacks:/<pack>/</Item>` for each discovered pack that is not
     already present (before `</Paths>` or before the closing root tag,
     preserve encoding/line endings), then redirect the open to the generated
     file. Regenerate when the original mtime/size, pack list, or generated
     file is missing/older changes. Lock around generation; never generate from
     inside the hook under the loader lock (pre-generate at startup if the
     source file is known; otherwise lazily with a reentrancy-safe temp file +
     atomic rename).
   - If the title never opens `dlclist.xml` as a file (likely if it is read
     from inside `update.rpf`), the overlay is never used. In that case the
     add-on packs are still mapped by path in the VFS, and stage 3 needs a
     packfile-level approach instead. Log whether a `dlclist.xml` open was
     ever seen so this is measurable from `aura_mods.log`.
   - Never modify `update.rpf` or any base file.
4. Add-on content inside `mods\addons\<pack>\` is served as whole files from
   the addon folder by the VFS. Whether the title accepts `dlc.rpf` without a
   matching signature is the same open question as §4.5/§7.

### 4.8 Logging

- File: `<APP_ROOT>\aura_mods.log` (append; rotate at 4 MiB to
  `aura_mods.log.1` at startup). Write with original APIs or before hooks are
  installed; flush on each line for crash diagnosis. UTF-8.
- Header lines: AURA version/commit, stub path, active profile, stub profile,
  config file used, `APP_ROOT`, `ENGINE_DIR`, `GAME_ROOT`, enabled flags,
  add-on packs found, proxies loaded (or already-loaded), plugins loaded, hook
  results (each API: OK / failed + reason), `[Mods]` values.
- Redirect lines: one per unique `(relative, target)`; failures/fallbacks
  always logged; repeats counted in a summary at exit if available.
- Never log full user paths of saves/keys; game-relative paths only are fine.
- `aura_mods.log` must not be treated as game data (it is outside `data\`).

### 4.9 Failure policy

Every new feature fails open: if a hook cannot be installed, a config value is
bad, a log file cannot be opened, or an overlay path is unreadable, the game
runs with the original behavior and the reason goes to the log and stderr.
No new panic paths in startup. No change to the existing graphics code path.

---

## 5. Phased implementation plan

### Phase 0 — Spikes and measurements (no user-visible change)
1. Build a tiny throwaway harness (not committed, or a `#[cfg(test)]` Windows
   test) that traces every open of the title during startup and logs relative
   paths: which `.rpf` files, whether `dlclist.xml` is ever opened as a file,
   whether `CreateFileW` host hook sees every game file open, and whether
   DirectStorage opens bypass HLE. Use existing `tracing` or temporary logging
   in host `CreateFileW` hook.
2. Check whether a rebuilt `dlc.rpf` / overridden `.rpf` passes the title's
   signature check without any guest patch.
3. Confirm Agility SDK exports work from stub exes in `engine\` and where
   `D3D12\` must live.
4. Confirm the Windows x64 `ProcessParameters->ImagePathName` offset and
   `GetModuleFileNameW(NULL)` behavior for plugins under AURA.
5. Confirm module name/timing of `larp-image-<hash>.dll` and the best in-core
   point to trigger late plugin loading.
Deliverable: short findings appended to this document. **Gate:** do not start
Phase 2/3 until results are known.

### Phase 1 — Build split, config, profiles, plugin chain, host VFS (host-layer only)
Order of work:
1. Cargo split: `aura_core.dll` (rlib + cdylib) + three stubs; preserve Agility
   exports; target copy to `engine\`; verify `cargo build --release` on Windows
   and that the launcher still starts `engine\aura.exe` unchanged.
2. `mods::config` parser + unit tests (profiles, defaults, both settings file
   locations, bad values, BOM/CRLF/comments).
3. `mods::profile`: PEB `Ldr` persistent rename, `ProcessParameters`
   `ImagePathName`, `GetModuleFileNameW/A` hooks, window title tag.
4. `mods::vfs`:
   - path normalizer (pure function, unit tests for `G:\`, `\\?\`, forward
     slashes, `..`, case, long paths, overlay recursion).
   - overlay resolver with priority P1–P4, addon mapping, name-only stream
     fallback, generated `dlclist.xml`.
   - hook installation and redirect for `NtCreateFile`, `CreateFileW/A`,
     `CreateFile2`, `GetFileAttributesW/A`, `GetFileAttributesExW/A`,
     `FindFirstFileW/ExW`. Reentrancy guard, read-only rule, fail-open.
5. `mods::plugins`: DLL search paths, ordered proxy chain, early/late phases,
   `plugins\` + `engine\plugins\` `.asi` scan, host delegation, `.luau` log.
   Wire late phase after title image mapping in `main.rs` / `run.rs` at the
   confirmed point; keep graphics/init order unchanged.
6. Layout creation and `aura_mods.log`.
7. Release build check and Windows verification.

Acceptance for Phase 1:
- `engine\aura.exe` starts the same as before; `engine\vodka.exe` and
  `engine\larp.exe` start and report the profile in the log; launching
  `aura.exe` with `ModProfile=VODKA` behaves as VODKA.
- A test file placed in `mods\x64\levels\...\.rpf` is read instead of the
  game's copy; removing it restores the original immediately.
- A `.asi` plugin that pattern-scans `game_scarlett_master.exe` loads and
  finds the expected bytes (proves no guest byte patch and late timing).
- `aura_core.dll` hooks never break startup when every overlay dir is missing,
  when a hook fails, or when a plugin crashes during `DllMain` (plugin failure
  is logged and skipped; process continues).
- Existing D3D12 startup, shader cache, settings keys and launcher flow are
  byte-for-byte unchanged in behavior.

### Phase 2 — Close gaps found in Phase 0 (still host-layer)
- Handle any path forms Phase 0 found (e.g. relative opens, `RootDirectory`
  use, volume GUIDs, directories via `FindFirstFile` merge).
- `dlclist.xml` generation if Phase 0 shows it is opened; otherwise record the
  finding and move the add-on approach to the Phase 3 list.
- `mods\stream` name-only index and any loose data file forms the trace shows.
- Performance: cache negative lookups per directory (e.g. "no overlay dir for
  `x64\...`") so per-open cost stays near one attribute check. Must not add
  noticeable startup time on a large mods folder.

### Phase 3 — In-archive features (explicit gate, requires relaxing constraint 3)
Only if the user approves in-guest hooks, and only after Phase 0 shows it is
needed:
1. `fiDevice::GetDevice` detour for loose files under RAGE mounts
   (`common:/`, `platform:/`, `update:/`), using the title's own
   `fiDeviceRelative` (pattern-found, build-gated like existing hooks in
   `apps/larp/src/hooks.rs`; missing pattern → feature off, log).
2. Streamer registration detour for loose streamed resources (RSC8 header
   check, uncompressed, match by type + hash/key, registration after start-up
   packs).
3. Add-on peds/vehicles/weapons via packfile table extension / `dlclist`
   mount hook if `dlclist.xml` does not work.
4. Archive signature handling if Phase 0 shows rebuilt `.rpf` fails: choose
   between in-place same-size RPF edits only, a build-gated signature-check
   hook (which writes title bytes), or an explicit "unsupported" message.
All detours must use existing `larp_loader::detour`/build-gated pattern hooks,
never fixed raw addresses, never patch the entry point, and must restore or
avoid touching bytes that ASI pattern scans target. This phase must be a
separate, clearly flagged change set.

---

## 6. Verification plan

Automatic (Linux side where possible):
- Unit tests for config parser, path normalizer, overlay priority, addon pack
  scanning, dlclist insertion, name dedup. Pure functions only; no Windows APIs
  in tests that run on Linux.
- `cargo check --workspace` and `cargo build --release` on Windows (MSVC x64)
  for the new targets.
- Existing tests that must keep passing: `host_name` tests, `mods` loader tests
  (if legacy kept), `blobs.rs` test, workspace checks from CONTRIBUTING.

Manual Windows checks (cannot be done here):
- Launcher starts `engine\aura.exe` with unchanged behavior.
- Profile stubs and `ModProfile` override; window title tag; `GetModuleFileNameW`
  output seen by a test `.asi`; `ProcessParameters->ImagePathName` via a small
  test tool.
- VFS: override `.rpf`, addon `dlc.rpf`, loose `mods\stream` file, `mods\data`
  file; verify reads via log and in game; verify removing overlay restores
  original; verify no writes to base game files (hash the game folder before
  and after).
- Signature check behavior with a rebuilt `.rpf`.
- `.asi` plugin pattern scan success after title mapping; `.asi` in both
  `plugins\` and `engine\plugins\`; proxy order; `ViceHook` delegation.
- Stress: open/close loops, multiple threads, game load/save, no deadlocks in
  loader lock or hook reentrancy.

---

## 7. Open questions and decision gates

1. **Guest byte patches (constraint 3 vs PRD 3.4 loose streaming / 3.5).**
   Host-layer VFS cannot serve files inside RPFs, add streamed resources, or
   bypass archive signature checks. Decide before Phase 3: (a) host-layer and
   file-path overrides only, (b) allow build-gated in-guest hooks with all
   constraints from §5 Phase 3, or (c) use external loader mods (OpenSix /
   vicerpf style) where they exist.
2. **Archive signature check.** Phase 0 must show whether overridden `.rpf`
   files are rejected. If rejected, no host-only workaround exists that
   preserves guest bytes; this becomes decision 1.
3. **`dlclist.xml` on GTA VI.** Phase 0 must show whether the title opens a
   `dlclist.xml` file at all. If not, the PRD's injection point is invalid for
   this title and add-ons need packfile/mount support instead.
4. **`.luau` plugins.** No Lua runtime exists in AURA. Spec only detects and
   logs `.luau`; a host DLL contract is needed before loading them.
5. **Legacy mods behavior.** Should `mods\*.dll/.asi` still load at the old
   point (before title mapping) for the `AURA` profile, or move to the new late
   phase? Recommendation: late phase for `.asi`, early for proxy-named DLLs;
   legacy escape hatch via env var during migration.
6. **`D3D12\` runtime folder location** after moving exes into `engine\`
   (launcher package layout must be checked).
7. **Profile priority edge case:** PRD says `%LOCALAPPDATA%\larp\mods` is
   active when profile is `LARP` or `AUTO`; for the default `AURA` stub profile
   this makes the larp overlay active too. Confirm that is intended (it matches
   the current larp-style folder) or limit it to the `LARP` profile.
8. **VODKA conventional folder** (`%LOCALAPPDATA%\VODKA\mods`) is not in the
   PRD. Included as P4 for the VODKA profile only; confirm.

---

## 8. Files to add or change (Phase 1)

New:
- `crates/aura-mods/` (or modules under `apps/larp/src/mods/`):
  `config.rs`, `profile.rs`, `vfs.rs`, `plugins.rs`, `addons.rs`, `layout.rs`,
  `log.rs`.
- `apps/aura-stubs/` with `aura`, `vodka`, `larp` bins.
- `docs/aura-mods-vfs-spec.md` (this file).

Changed:
- `Cargo.toml`: workspace members, new deps (hooking crate, none else new).
- `apps/larp/Cargo.toml`: `crate-type`, dependencies.
- `apps/larp/src/main.rs`: profile resolution, startup order; keep CLI and
  graphics calls unchanged.
- `apps/larp/src/run.rs`: single late-plugin trigger after title image mapping
  (no other change).
- `apps/larp/src/mods.rs` / `host_name.rs`: split or reuse; keep existing tests.
- `apps/larp/build.rs`: stub export link args if it moves; no shader changes.

---

## 9. Phase 0 findings (working notes)

Filled as spikes complete. Game-dependent spikes are still open; see
`.memory/testing.md` for the exact steps on Windows.

### Done and confirmed

- **Agility exports on the stub exes.** `D3D12SDKVersion` and
  `D3D12SDKPath` (`.\D3D12\`) live in `crates/aura-agility` and are linked into
  `aura.exe`, `vodka.exe`, `larp.exe`. The CI test `agility_exports` checks the
  PE export table of each stub.
- **Engine/stub split.** `aura_core.dll` carries the engine and CLI
  (`RunAuraEngine`); the three stubs only choose the Agility version and load
  the DLL beside themselves. The existing CLI (`run`, `nv-profile`, `config`,
  `zip-logs`) is unchanged.
- **Launcher layout deviation.** The real launcher runs `bin\aura.exe`, not
  `engine\aura.exe`; `<ENGINE_DIR>` is `<APP_ROOT>\bin` and `D3D12\` stays
  beside the exe. The launcher is not modified.
- **Pure mod logic tested on Windows CI and Linux.** 40 unit tests
  (`aura-mods` + `aura-agility`): `[Mods]` parsing and resolution, overlay
  priority and path normalization, add-on scanning, `dlclist.xml` injection,
  layout, Agility version parsing.
- **Trace harness.** `LARP_TRACE_FILES=1` logs every distinct title file request
  through the hooked APIs to `aura_mods.log`; this is the harness for the open
  spikes below.

### Still blocked (no game/GPU/launcher in the VM or CI)

- Title file-open trace during startup and whether `dlclist.xml` is opened.
- Rebuilt `.rpf` signature-check result.
- `GetModuleFileNameW(NULL)` / window title / `.asi` pattern-scan seen by a real
  plugin.
- In-game overlay behavior, stability and no-write check on base game files.
