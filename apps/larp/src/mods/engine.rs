//! The mod loader's startup sequence and late plugin trigger (Phase 1).
//!
//! Order: capture paths and config, open `aura_mods.log`, create the overlay
//! folders, apply the profile spoof, load MFG / `winmm` / proxies, install
//! the host VFS hooks, then (after the title image is mapped and imports are
//! bound) load `.asi` plugins.

use std::path::PathBuf;
use std::sync::OnceLock;

use aura_mods::config::{self, Profile, Resolved};
use aura_mods::layout::{self, Layout};
use aura_mods::path::OverlayConfig;

use crate::mods::{log, plugins, profile, vfs};

struct EngineInfo {
    resolved: Resolved,
    plugin_dirs: Vec<PathBuf>,
    enable_plugins: bool,
}

static ENGINE: OnceLock<EngineInfo> = OnceLock::new();
static LATE_PLUGINS_DONE: OnceLock<()> = OnceLock::new();

/// Called from `cli_main` before `run::run`. `None`/non-execute only drops
/// the `host_name` guard; nothing is installed. Never panics and never
/// stops the game: every failure goes to the log.
pub fn start(stub: Profile, execute: bool, host: Option<crate::host_name::Guard>) {
    if !execute {
        drop(host);
        return;
    }
    if let Err(reason) = start_engine(stub, host) {
        log::write(&format!("engine: {reason}; mods not active"));
        eprintln!("AURA mods: {reason}; running without mods.");
    }
}

fn start_engine(stub: Profile, mut host: Option<crate::host_name::Guard>) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("current exe path: {e}"))?;
    let layout = Layout::from_exe(&exe)
        .ok_or_else(|| format!("cannot derive APP_ROOT from {}", exe.display()))?;
    log::init(&layout.log_path);

    let larp_cfg = larp_core::Config::load().ok();
    let data_dir = larp_cfg
        .as_ref()
        .map(|c| c.data_dir.clone())
        .unwrap_or_else(|| layout.app_root.join("data"));
    let options_text = std::fs::read_to_string(layout.app_root.join("options.ini")).ok();
    let game_root = layout::find_game_dir(
        &layout.app_root,
        &layout.engine_dir,
        options_text.as_deref(),
        std::env::var("LARP_GAME_DIR").ok().as_deref(),
    );
    let title_id = game_root
        .as_ref()
        .and_then(|root| std::fs::read_to_string(root.join("MicrosoftGame.config")).ok())
        .and_then(|manifest| config::parse_title_id(&manifest));

    let settings_candidates = config::settings_candidates(
        &data_dir,
        title_id.as_deref(),
        &layout.app_root,
        &layout.engine_dir,
    );
    let settings_path = settings_candidates.iter().find(|p| p.is_file()).cloned();
    let (settings, mut warnings) = match settings_path.as_ref().and_then(|p| std::fs::read_to_string(p).ok()) {
        Some(text) => config::parse_mods_ini(&text),
        None => (config::ModsSettings::default(), Vec::new()),
    };
    let no_mods_env = std::env::var("LARP_NO_MODS").is_ok_and(|v| v.trim() == "1");
    let resolved = config::resolve(stub, &settings, no_mods_env, Vec::new());
    warnings.extend(resolved.warnings.iter().cloned());

    let trace = std::env::var("LARP_TRACE_FILES").is_ok_and(|v| v.trim() == "1");
    let d3d12_dir = layout.engine_dir.join("D3D12");
    log::write(&format!(
        "AURA {} mods: stub={} profile={} (stub profile {}) auto={} enable_mods={} enable_plugins={} trace={}",
        env!("CARGO_PKG_VERSION"),
        exe.display(),
        resolved.profile.as_str(),
        resolved.stub_profile.as_str(),
        resolved.auto_profile,
        resolved.enable_mods,
        resolved.enable_plugins,
        trace
    ));
    log::write(&format!(
        "settings file: {} (candidates: {})",
        settings_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "none".to_owned()),
        settings_candidates
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join("; ")
    ));
    log::write(&format!(
        "paths: APP_ROOT={} ENGINE_DIR={} GAME_ROOT={} DATA_DIR={} title_id={}",
        layout.app_root.display(),
        layout.engine_dir.display(),
        game_root
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "(not found)".to_owned()),
        data_dir.display(),
        title_id.as_deref().unwrap_or("(none)")
    ));
    log::write(&format!(
        "D3D12 runtime: folder={} exists={} core={} sdk_version={}",
        d3d12_dir.display(),
        d3d12_dir.is_dir(),
        d3d12_dir.join("D3D12Core.dll").is_file(),
        aura_agility::chosen_version()
    ));
    for warning in &warnings {
        log::write(&format!("config warning: {warning}"));
    }

    // The spoofed profile replaces LARP_HOST_NAME; drop its restore guard
    // before the permanent rename.
    if resolved.profile != Profile::Aura && host.is_some() {
        log::write("LARP_HOST_NAME ignored: the active profile spoof owns the process name");
        drop(host.take());
    }
    for (name, result) in profile::apply(&resolved) {
        log::write(&format!("profile {name}: {result}"));
    }

    // MFG Unlocker and the winmm proxy keep their existing order. They run
    // under the host_name guard for the AURA profile.
    crate::mods::load_mfg();
    crate::mods::load_winmm(host.as_ref().and_then(|g| g.shown_as()));
    if resolved.enable_plugins {
        for (name, result) in plugins::load_proxies(&layout.engine_dir, &layout.app_root) {
            log::write(&format!("proxy {name}: {result}"));
        }
        if std::env::var("LARP_LEGACY_MOD_LOAD").is_ok_and(|v| v.trim() == "1") {
            log::write("legacy mod loading on: loading mods\\*.dll and *.asi before the title");
            crate::mods::load_mods();
        }
    }

    if resolved.enable_mods || resolved.enable_plugins {
        for (dir, error) in layout.ensure_dirs() {
            log::write(&format!("layout: cannot create {}: {error}", dir.display()));
        }
    }

    if resolved.enable_mods {
        match build_overlay(&layout, &game_root, &resolved, &data_dir) {
            Ok(overlay) => {
                log::write(&format!(
                    "overlay: app_root={} game_root={} addons={:?} stream_index={} p2_larp_local={} p4_vodka_local={}",
                    overlay.app_root,
                    overlay.game_root,
                    overlay.addon_names,
                    overlay.stream_index.len(),
                    overlay.include_larp_local,
                    overlay.include_vodka_local
                ));
                for (api, result) in vfs::install(overlay, trace) {
                    log::write(&format!("hook {api}: {result}"));
                }
            }
            Err(reason) => log::write(&format!("overlay: not installed: {reason}")),
        }
    }

    drop(host);
    let enable_plugins = resolved.enable_plugins;
    let _ = ENGINE.set(EngineInfo {
        resolved,
        plugin_dirs: vec![layout.plugins_dir.clone(), layout.engine_plugins_dir.clone()],
        enable_plugins,
    });
    Ok(())
}

fn build_overlay(
    layout: &Layout,
    game_root: &Option<PathBuf>,
    resolved: &Resolved,
    data_dir: &std::path::Path,
) -> Result<OverlayConfig, String> {
    let game_root = game_root
        .clone()
        .ok_or_else(|| "game folder not found (game-dir.txt, options.ini game_dir, or LARP_GAME_DIR)".to_owned())?;
    let app_root_s = layout.app_root.to_string_lossy().into_owned();
    let game_root_s = game_root.to_string_lossy().into_owned();
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let larp_local = local.as_ref().map(|p| p.join("larp").join("mods").to_string_lossy().into_owned());
    let vodka_local = local.as_ref().map(|p| p.join("VODKA").join("mods").to_string_lossy().into_owned());

    let packs = aura_mods::addons::scan_addons(&layout.addons_dir)
        .map_err(|e| format!("cannot scan {}: {e}", layout.addons_dir.display()))?;
    let mut addon_names = Vec::new();
    for pack in &packs {
        log::write(&format!(
            "addon pack: {} ({} bytes, {})",
            pack.name,
            pack.size,
            pack.dlc_rpf.display()
        ));
        addon_names.push(pack.name.clone());
    }

    let mut stream_index = std::collections::BTreeMap::new();
    for entry in walkdir::WalkDir::new(&layout.stream_dir).into_iter().flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if let Ok(rel) = entry.path().strip_prefix(&layout.stream_dir) {
            stream_index
                .entry(name)
                .or_insert_with(|| rel.to_string_lossy().replace('/', "\\"));
        }
    }

    // A generated dlclist from an earlier run can be stale (packs removed or
    // added since). Delete it now; the hook layer regenerates it once per run
    // on the first `dlclist.xml` request when add-on packs exist.
    let generated_dlclist = data_dir
        .join("aura")
        .join("generated")
        .join("dlclist")
        .join("dlclist.xml");
    let has_addons = !addon_names.is_empty();
    if has_addons {
        let _ = std::fs::remove_file(&generated_dlclist);
    }

    Ok(OverlayConfig {
        app_root: app_root_s,
        game_root: game_root_s,
        larp_local_mods: larp_local,
        vodka_local_mods: vodka_local,
        include_larp_local: resolved.include_larp_local(),
        include_vodka_local: resolved.include_vodka_local(),
        addon_names,
        stream_dir: Some(layout.stream_dir.to_string_lossy().into_owned()),
        stream_index,
        dlclist_generated: has_addons.then(|| generated_dlclist.to_string_lossy().into_owned()),
    })
}

/// Late plugin phase: call once after the title image is mapped and its
/// imports are bound (`run.rs`). No-op when mods did not start or plugins
/// are off.
pub fn on_title_mapped() {
    let Some(info) = ENGINE.get() else {
        return;
    };
    if !info.enable_plugins {
        return;
    }
    if LATE_PLUGINS_DONE.set(()).is_err() {
        return;
    }
    let results = plugins::load_late(&info.plugin_dirs);
    for (name, result) in results {
        log::write(&format!("plugin late {name}: {result}"));
    }
    let _ = &info.resolved;
}
