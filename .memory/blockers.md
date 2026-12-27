# Blockers

## The game cannot run in this environment (Linux cloud VM)

- There is no Windows, no game files (`game_scarlett_master.exe`, `.rpf`), no
  GPU, and no launcher here. The Phase 0 spikes that need the game running
  cannot be completed here:
  - trace of the title's real file opens during startup (the code exists:
    `LARP_TRACE_FILES=1` writes every request to `aura_mods.log`, but it has
    not been run against the title);
  - whether `dlclist.xml` is opened as a file by this title;
  - whether a rebuilt `.rpf` / `dlc.rpf` passes the title's signature check;
  - window title and `GetModuleFileNameW(NULL)` behavior seen by a real `.asi`.
- A GitHub Actions Windows runner also has no game files or GPU, so it can
  compile and unit-test, but it cannot run these game checks either.
- Workaround: GitHub Actions (`aura-phase0.yml`) compiles the engine and runs
  the pure unit tests on Windows. The game-side checks are listed in
  [testing.md](testing.md) for a run on the user's PC.

## No local Rust toolchain at the start

- `rustc`/`cargo` were not installed in the VM. Rust 1.98.1 was installed with
  rustup under `~/.cargo` to run Linux unit tests locally while editing. This is
  only a local check; the project targets Windows (`x86_64-pc-windows-msvc`).
- The full workspace cannot be checked locally because `apps/larp/build.rs`
  compiles replacement shaders with `dxc` (Windows SDK, not on Linux). Full
  compile checks run on Windows through GitHub Actions.
