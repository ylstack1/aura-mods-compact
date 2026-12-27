//! AURA folder layout, creation of the mod folders and lookup of
//! `game-dir.txt` / `options.ini` (spec §4.1).

use std::path::{Path, PathBuf};

/// The layout under `<APP_ROOT>`. The engine lives in `<APP_ROOT>\bin`
/// (where the unmodified launcher starts `bin\aura.exe` and where `D3D12\`
/// already sits); the PRD's `engine\` is the same role under another name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    /// The folder above the stub folder (e.g. `C:\AURA`).
    pub app_root: PathBuf,
    /// The folder with the stubs (`aura.exe`, `vodka.exe`, `larp.exe`),
    /// `aura_core.dll` and `D3D12\`.
    pub engine_dir: PathBuf,
    pub mods_dir: PathBuf,
    pub addons_dir: PathBuf,
    pub stream_dir: PathBuf,
    pub data_dir: PathBuf,
    pub plugins_dir: PathBuf,
    pub engine_plugins_dir: PathBuf,
    pub log_path: PathBuf,
}

impl Layout {
    /// From the running stub's path: `<APP_ROOT>\bin\aura.exe` gives
    /// `app_root = <APP_ROOT>` and `engine_dir = <APP_ROOT>\bin`.
    pub fn from_exe(exe: &Path) -> Option<Layout> {
        let engine_dir = exe.parent()?.to_path_buf();
        let app_root = engine_dir.parent()?.to_path_buf();
        Some(Layout::new(app_root, engine_dir))
    }

    pub fn new(app_root: PathBuf, engine_dir: PathBuf) -> Layout {
        let mods_dir = app_root.join("mods");
        Layout {
            addons_dir: mods_dir.join("addons"),
            stream_dir: mods_dir.join("stream"),
            data_dir: mods_dir.join("data"),
            mods_dir,
            plugins_dir: app_root.join("plugins"),
            engine_plugins_dir: engine_dir.join("plugins"),
            log_path: app_root.join("aura_mods.log"),
            app_root,
            engine_dir,
        }
    }

    /// Creates the mod folders when they are missing. Existing files are
    /// never replaced. Returns the directories it failed to create, with the
    /// reason, so startup can log them and continue.
    pub fn ensure_dirs(&self) -> Vec<(PathBuf, String)> {
        let dirs = [
            &self.mods_dir,
            &self.addons_dir,
            &self.stream_dir,
            &self.data_dir,
            &self.plugins_dir,
            &self.engine_plugins_dir,
        ];
        let mut failed = Vec::new();
        for dir in dirs {
            if let Err(e) = std::fs::create_dir_all(dir) {
                failed.push((dir.clone(), e.to_string()));
            }
        }
        failed
    }
}

/// Reads the game folder, in the order OpenSix uses: `game-dir.txt` in
/// `<APP_ROOT>`, then in `<ENGINE_DIR>`, then `game_dir` in
/// `<APP_ROOT>\options.ini`, then the `LARP_GAME_DIR` environment value.
/// Surrounding spaces, quotes and a UTF-8 BOM are removed. Empty values are
/// skipped.
pub fn find_game_dir(
    app_root: &Path,
    engine_dir: &Path,
    options_ini_text: Option<&str>,
    env_game_dir: Option<&str>,
) -> Option<PathBuf> {
    for dir in [app_root, engine_dir] {
        if let Ok(text) = std::fs::read_to_string(dir.join("game-dir.txt")) {
            let value = clean_value(&text);
            if !value.is_empty() {
                return Some(PathBuf::from(value));
            }
        }
    }
    if let Some(text) = options_ini_text
        && let Some(value) = ini_value(text, "game_dir")
    {
        return Some(PathBuf::from(value));
    }
    env_game_dir
        .map(clean_value)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// One `key = value` from an INI file, with `;`/`#` comments, spaces and
/// matched quotes removed. Keys are case-insensitive; the first match wins.
pub fn ini_value(text: &str, key: &str) -> Option<String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    for line in text.lines() {
        let line = strip_comment(line).trim();
        if line.is_empty() || line.starts_with('[') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        if k.trim().eq_ignore_ascii_case(key) {
            let v = unquote(v.trim()).trim();
            if !v.is_empty() {
                return Some(v.to_owned());
            }
        }
    }
    None
}

fn clean_value(text: &str) -> &str {
    unquote(text.trim().trim_start_matches('\u{feff}')).trim()
}

fn strip_comment(s: &str) -> &str {
    match s.find([';', '#']) {
        Some(i) => &s[..i],
        None => s,
    }
}

fn unquote(s: &str) -> &str {
    let bytes = s.as_bytes();
    if bytes.len() >= 2
        && ((bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\''))
    {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_from_a_bin_stub_matches_the_package_folders() {
        let root = Path::new("AURA-root");
        let bin = root.join("bin");
        let layout = Layout::from_exe(&bin.join("aura.exe")).unwrap();
        assert_eq!(layout.app_root, root);
        assert_eq!(layout.engine_dir, bin);
        assert_eq!(layout.mods_dir, root.join("mods"));
        assert_eq!(layout.addons_dir, root.join("mods").join("addons"));
        assert_eq!(layout.stream_dir, root.join("mods").join("stream"));
        assert_eq!(layout.data_dir, root.join("mods").join("data"));
        assert_eq!(layout.plugins_dir, root.join("plugins"));
        assert_eq!(layout.engine_plugins_dir, bin.join("plugins"));
        assert_eq!(layout.log_path, root.join("aura_mods.log"));
        assert!(Layout::from_exe(Path::new("aura.exe")).is_none());
    }

    #[test]
    fn ensure_dirs_creates_every_folder_and_is_idempotent() {
        let root = std::env::temp_dir().join(format!(
            "aura-layout-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let layout = Layout::new(root.clone(), root.join("bin"));
        assert!(layout.ensure_dirs().is_empty());
        for dir in [
            &layout.mods_dir,
            &layout.addons_dir,
            &layout.stream_dir,
            &layout.data_dir,
            &layout.plugins_dir,
            &layout.engine_plugins_dir,
        ] {
            assert!(dir.is_dir(), "{} exists", dir.display());
        }
        // A file where a folder should be is reported, not panicked on.
        std::fs::write(layout.mods_dir.join("keep.txt"), b"x").unwrap();
        assert!(layout.ensure_dirs().is_empty());
        assert!(layout.mods_dir.join("keep.txt").is_file());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn options_ini_and_env_are_fallbacks_for_the_game_folder() {
        assert_eq!(
            ini_value("game_dir = \"D:\\Games\\Scarlett\" ; comment", "game_dir").as_deref(),
            Some(r"D:\Games\Scarlett")
        );
        assert_eq!(ini_value("[Game]\r\ngame_dir = E:\\G\r\n", "GAME_DIR").as_deref(), Some(r"E:\G"));
        assert_eq!(ini_value("game_dir =\n", "game_dir"), None);

        assert_eq!(
            find_game_dir(
                Path::new(r"C:\missing-aura-test-root"),
                Path::new(r"C:\missing-aura-test-root\bin"),
                Some("game_dir = D:\\FromIni\n"),
                Some(r"E:\FromEnv"),
            ),
            Some(PathBuf::from(r"D:\FromIni"))
        );
        assert_eq!(
            find_game_dir(
                Path::new(r"C:\missing-aura-test-root"),
                Path::new(r"C:\missing-aura-test-root\bin"),
                None,
                Some("\"E:\\FromEnv\"\r\n"),
            ),
            Some(PathBuf::from(r"E:\FromEnv"))
        );
        assert_eq!(
            find_game_dir(
                Path::new(r"C:\missing-aura-test-root"),
                Path::new(r"C:\missing-aura-test-root\bin"),
                None,
                Some("  "),
            ),
            None
        );
    }
}
