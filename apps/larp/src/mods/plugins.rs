//! Ordered proxy DLL chain and plugin loading (spec §4.4).
//!
//! Early (before the title starts): proxy DLLs by full path, in the fixed
//! order `xinput1_4.dll`, `winhttp.dll`, `dinput8.dll`, from `<ENGINE_DIR>`
//! then `<APP_ROOT>`, skipping any module already in the process.
//!
//! Late (after the title image `larp-image-<hash>.dll` is mapped and its
//! imports are bound): `.asi` files from `<APP_ROOT>\plugins` and
//! `<ENGINE_DIR>\plugins`, so pattern scans of the title code see the
//! mapped image. The `ViceHook.dll` delegation rule of the old loader still
//! applies. `.luau` files are only reported: AURA has no Lua runtime.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::mods::{ModEvent, load_folders, log, win};

/// Proxy names in load order (spec §4.4).
pub const PROXIES: [&str; 3] = ["xinput1_4.dll", "winhttp.dll", "dinput8.dll"];

/// Loads the ordered proxy chain. Returns `(name, result)` lines.
pub fn load_proxies(engine_dir: &Path, app_root: &Path) -> Vec<(String, String)> {
    let mut results = Vec::new();
    for name in PROXIES {
        if win::module_loaded(name) {
            results.push((name.to_owned(), "already loaded".to_owned()));
            continue;
        }
        let mut found = None;
        for dir in [engine_dir, app_root] {
            let path = dir.join(name);
            if path.is_file() {
                found = Some(path);
                break;
            }
        }
        let Some(path) = found else {
            results.push((name.to_owned(), "not present".to_owned()));
            continue;
        };
        match win::load_library(&path) {
            Ok(base) => results.push((name.to_owned(), format!("loaded from {} at {base:#x}", path.display()))),
            Err(code) => results.push((name.to_owned(), format!("failed from {} (Windows error {code})", path.display()))),
        }
    }
    results
}

/// Lists `.asi` + host `.dll` files in one plugin folder (top level only).
fn plugin_folder(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .filter(|p| {
            let ext = p.extension().and_then(|e| e.to_str()).unwrap_or_default();
            if ext.eq_ignore_ascii_case("asi") {
                return true;
            }
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            ext.eq_ignore_ascii_case("dll") && super::ASI_HOSTS.contains(&name.as_str())
        })
        .collect()
}

/// Reports `.luau` files in the plugin folders (top level, deduplicated by
/// lower-case name). AURA has no Lua runtime, so they are only logged.
fn report_luau(plugin_dirs: &[PathBuf]) -> Vec<(String, String)> {
    let mut results = Vec::new();
    let mut seen = HashSet::new();
    for dir in plugin_dirs {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if !path.is_file()
                || !path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("luau"))
            {
                continue;
            }
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if !seen.insert(name.to_ascii_lowercase()) {
                continue;
            }
            log::write(&format!("plugin {name}: .luau found in {}; no Lua host loaded", dir.display()));
            results.push((name, "found, no Lua host loaded (detect only)".to_owned()));
        }
    }
    results
}

/// Loads `.asi` plugins from the plugin folders, in order, deduplicated by
/// lower-case file name. Returns `(name, result)` lines.
pub fn load_late(plugin_dirs: &[PathBuf]) -> Vec<(String, String)> {
    let mut results = report_luau(plugin_dirs);
    let folders: Vec<Vec<PathBuf>> = plugin_dirs.iter().map(|dir| plugin_folder(dir)).collect();
    load_folders(folders, |path| win::load_library(path).map(|_| ()), |event| match event {
        ModEvent::Loaded(path) => {
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            log::write(&format!("plugin {name}: loaded ({})", path.display()));
            results.push((name, format!("loaded from {}", path.display())));
        }
        ModEvent::Failed(path, code) => {
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            log::write(&format!(
                "plugin {name}: did not load ({}) Windows error {code}",
                path.display()
            ));
            results.push((name, format!("did not load (Windows error {code})")));
        }
        ModEvent::LeftToHost { asi, host } => {
            let name = asi.file_name().unwrap_or_default().to_string_lossy().into_owned();
            log::write(&format!(
                "plugin {name}: left to {}",
                host.file_name().unwrap_or_default().to_string_lossy()
            ));
            results.push((name, "left to its plugin host".to_owned()));
        }
    });
    results
}
