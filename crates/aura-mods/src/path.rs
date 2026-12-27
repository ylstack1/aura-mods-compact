//! Path normalization and overlay candidate ordering (spec §4.5).
//!
//! All paths here are strings with `\` separators, so the logic is the same
//! on every host and easy to unit test. The Windows hook layer turns the
//! chosen candidate into a wide path and checks it with the original file
//! APIs.

use std::collections::BTreeMap;

/// Where the mod overlay folders are. Priority ordinals are the spec's
/// P1–P4 plus the stream name fallback and the generated `dlclist.xml`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OverlayConfig {
    /// `<APP_ROOT>` (the folder above the stub folder, e.g. `C:\AURA`).
    pub app_root: String,
    /// `<GAME_ROOT>` (the folder of `game_scarlett_master.exe`).
    pub game_root: String,
    /// `%LOCALAPPDATA%\larp\mods` (P2).
    pub larp_local_mods: Option<String>,
    /// `%LOCALAPPDATA%\VODKA\mods` (P4).
    pub vodka_local_mods: Option<String>,
    /// P2 is in the list (profile `LARP` or `ModProfile=AUTO`).
    pub include_larp_local: bool,
    /// P4 is in the list (profile `VODKA`).
    pub include_vodka_local: bool,
    /// Names of add-on packs found under `<APP_ROOT>\mods\addons\`.
    pub addon_names: Vec<String>,
    /// `<APP_ROOT>\mods\stream`.
    pub stream_dir: Option<String>,
    /// Lower-case base file name -> path under `mods\stream`, built once by
    /// scanning that folder (so an open never scans the disk).
    pub stream_index: BTreeMap<String, String>,
    /// Generated `dlclist.xml` with the add-on items added (written by the
    /// hook layer on first use). Used only for requests named `dlclist.xml`.
    pub dlclist_generated: Option<String>,
}

impl OverlayConfig {
    /// Folders that are already overlays: a request that resolves inside one
    /// of them must pass through unchanged so a mod cannot redirect itself
    /// in a loop.
    pub fn overlay_roots(&self) -> Vec<String> {
        let mut roots = vec![format!(r"{}\mods", trim_sep(&self.app_root)), format!(r"{}\mods", trim_sep(&self.game_root))];
        if let Some(larp) = &self.larp_local_mods {
            roots.push(trim_sep(larp).to_owned());
        }
        if let Some(vodka) = &self.vodka_local_mods {
            roots.push(trim_sep(vodka).to_owned());
        }
        roots
    }
}

/// The result of resolving one request path: the game-relative form and the
/// overlay candidates in priority order (never empty).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidates {
    /// Normalized path relative to the game root (using `\`).
    pub relative: String,
    /// Candidate overlay paths, highest priority first.
    pub paths: Vec<String>,
}

/// Requests that use the RAGE `dlcpacks:/<pack>/<rest>` form (or the
/// backslash / Windows path form that ends in a `dlcpacks` folder) carry a
/// pack name that is not part of the game folder on disk. Returns the pack
/// name and the normalized rest (`""` for the pack folder itself).
pub fn addon_request(raw: &str) -> Option<(String, String)> {
    let path = strip_verbatim(raw.trim())?;
    let tokens: Vec<&str> = path
        .split(['\\', '/'])
        .filter(|t| !t.is_empty())
        .collect();
    let at = tokens
        .iter()
        .position(|t| t.eq_ignore_ascii_case("dlcpacks:") || t.eq_ignore_ascii_case("dlcpacks"))?;
    // `dlcpacks:` is one token only when a separator follows the colon; a
    // plain `dlcpacks` token is a folder component.
    let pack = *tokens.get(at + 1)?;
    if pack.contains(':') || pack == "." || pack == ".." {
        return None;
    }
    let rest_tokens = &tokens[at + 2..];
    let rest = if rest_tokens.is_empty() {
        String::new()
    } else {
        normalize_parts(&rest_tokens.join("\\"))?
    };
    Some((pack.to_owned(), rest))
}

/// Resolves `raw` to overlay candidates. Returns `None` when the path is not
/// a title path, or is already inside an overlay, or is a RAGE mount name
/// (`common:/...`, `platform:/...`, `update:/...`) that the host file layer
/// never receives.
pub fn candidates(raw: &str, cfg: &OverlayConfig) -> Option<Candidates> {
    if raw.contains('\0') {
        return None;
    }
    if let Some((pack, rest)) = addon_request(raw) {
        let actual = cfg
            .addon_names
            .iter()
            .find(|name| name.eq_ignore_ascii_case(&pack))?;
        let dir = format!(r"{}\mods\addons\{}", trim_sep(&cfg.app_root), actual);
        let path = if rest.is_empty() {
            dir
        } else {
            format!(r"{dir}\{rest}")
        };
        return Some(Candidates {
            relative: format!("dlcpacks:/{actual}/{rest}"),
            paths: vec![path],
        });
    }

    let overlay_roots = cfg.overlay_roots();
    let relative = relative_from_path(raw, &cfg.game_root, &overlay_roots)?;
    let mut paths = Vec::new();

    let base_name = relative.rsplit('\\').next().unwrap_or(&relative).to_ascii_lowercase();
    if base_name == "dlclist.xml"
        && let Some(generated) = &cfg.dlclist_generated
    {
        paths.push(generated.clone());
    }
    // P1: <APP_ROOT>\mods\<rel>
    paths.push(format!(r"{}\mods\{}", trim_sep(&cfg.app_root), relative));
    // P2: %LOCALAPPDATA%\larp\mods\<rel> (LARP or AUTO)
    if cfg.include_larp_local
        && let Some(local) = &cfg.larp_local_mods
    {
        paths.push(format!(r"{}\{}", trim_sep(local), relative));
    }
    // P3: <GAME_ROOT>\mods\<rel>
    paths.push(format!(r"{}\mods\{}", trim_sep(&cfg.game_root), relative));
    // P4: %LOCALAPPDATA%\VODKA\mods\<rel> (VODKA only)
    if cfg.include_vodka_local
        && let Some(local) = &cfg.vodka_local_mods
    {
        paths.push(format!(r"{}\{}", trim_sep(local), relative));
    }
    // Stream name-only fallback, last: exact relative paths always win.
    if let Some(dir) = &cfg.stream_dir
        && let Some(indexed) = cfg.stream_index.get(&base_name)
    {
        paths.push(format!(r"{}\{}", trim_sep(dir), indexed));
    }

    dedupe_ci(&mut paths);
    Some(Candidates { relative, paths })
}

/// Converts a request to a game-relative path. Handles:
/// - `G:\...`, `G:/...`, `G:...` (the title drive mounted to the game root)
/// - `\\?\...` verbatim prefix
/// - absolute host paths under `<GAME_ROOT>` (any drive letter)
/// - relative paths (relative to the game root)
///
/// Rejects paths under an overlay root, paths on `T:`, other absolute paths,
/// UNC paths, device paths, corrupt `..` that escapes the root, and parts
/// that still contain `:`.
pub fn relative_from_path(raw: &str, game_root: &str, overlay_roots: &[String]) -> Option<String> {
    let path = strip_verbatim(raw.trim())?;
    if path.is_empty() || path.contains('\0') {
        return None;
    }
    let game_root = canonical_abs(game_root)?;

    let (drive, rest) = match drive_of(path) {
        Some((drive, rest)) => (Some(drive), rest),
        None => (None, path),
    };

    match drive {
        Some('G') => {
            let rel = normalize_parts(rest)?;
            if first_component_is_mods(&rel) {
                return None;
            }
            Some(rel)
        }
        Some('T') => None,
        Some(letter) => {
            // Absolute host path: only paths under the game folder map.
            let tail = normalize_parts(rest)?;
            let abs = format!(r"{letter}:\{tail}");
            if overlay_roots.iter().any(|root| under_ci(&abs, root)) {
                return None;
            }
            let rel = strip_prefix_ci(&abs, &game_root)?;
            let rel = normalize_parts(&rel)?;
            if first_component_is_mods(&rel) {
                return None;
            }
            Some(rel)
        }
        None => {
            // `\\` UNC, `\\.\` device, or a mount name with a colon in it
            // (`common:/...`) are not host paths of the game folder.
            if path.starts_with("\\\\") || path.contains(':') {
                return None;
            }
            let rel = normalize_parts(path)?;
            if first_component_is_mods(&rel) {
                return None;
            }
            Some(rel)
        }
    }
}

/// Normalizes a relative path: separators to `\`, drops empty and `.`
/// parts, resolves `..` (an escape past the start is `None`), rejects
/// parts that contain `:` or are otherwise not usable as a file part, and
/// returns `None` for an empty result.
pub fn normalize_parts(path: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split(['\\', '/']) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => {
                if part.contains(':')
                    || part.chars().any(|c| matches!(c, '\0' | '<' | '>' | '"' | '|' | '?' | '*'))
                {
                    return None;
                }
                parts.push(part);
            }
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\\"))
    }
}

/// Canonical form of an absolute host path for prefix comparison:
/// `X:\a\b` (drive upper-case, no trailing separator, `.`/`..` resolved).
fn canonical_abs(path: &str) -> Option<String> {
    let path = strip_verbatim(path.trim())?;
    let (drive, rest) = drive_of(path)?;
    match normalize_parts(rest) {
        Some(tail) => Some(format!(r"{drive}:\{tail}")),
        None => Some(format!(r"{drive}:")),
    }
}

/// `X:` or `X:\...`: returns the upper-case drive letter and the part after
/// the colon. A one-letter prefix is a drive; `common:` is not.
fn drive_of(path: &str) -> Option<(char, &str)> {
    let bytes = path.as_bytes();
    if bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
    {
        Some((bytes[0].to_ascii_uppercase() as char, &path[2..]))
    } else {
        None
    }
}

/// Removes a `\\?\` verbatim prefix; rejects `\\.\` device paths and
/// `\\?\UNC\...` (not a game path).
fn strip_verbatim(path: &str) -> Option<&str> {
    if let Some(rest) = path.strip_prefix(r"\\?\") {
        if rest.len() >= 4 && rest[..4].eq_ignore_ascii_case("UNC\\") {
            return None;
        }
        return Some(rest);
    }
    if path.starts_with(r"\\.\") {
        return None;
    }
    Some(path)
}

fn trim_sep(path: &str) -> &str {
    path.trim_end_matches(['\\', '/'])
}

fn under_ci(path: &str, root: &str) -> bool {
    let root = trim_sep(root);
    if root.is_empty() {
        return false;
    }
    if path.len() < root.len() || !path[..root.len()].eq_ignore_ascii_case(root) {
        return false;
    }
    path.len() == root.len() || path.as_bytes()[root.len()] == b'\\'
}

/// `path` relative to `root` when `path` is `root` or inside it (any case).
/// The returned text has no leading separator; equal paths give `""`.
fn strip_prefix_ci(path: &str, root: &str) -> Option<String> {
    let root = trim_sep(root);
    if !under_ci(path, root) {
        return None;
    }
    let rest = &path[root.len()..];
    Some(rest.trim_start_matches('\\').to_owned())
}

fn first_component_is_mods(rel: &str) -> bool {
    rel.split('\\').next().is_some_and(|c| c.eq_ignore_ascii_case("mods"))
}

fn dedupe_ci(paths: &mut Vec<String>) {
    let mut seen: Vec<String> = Vec::new();
    paths.retain(|path| {
        let key = path.to_ascii_lowercase();
        if seen.contains(&key) {
            false
        } else {
            seen.push(key);
            true
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> OverlayConfig {
        OverlayConfig {
            app_root: r"C:\AURA".to_owned(),
            game_root: r"D:\Games\Scarlett".to_owned(),
            larp_local_mods: Some(r"C:\Users\me\AppData\Local\larp\mods".to_owned()),
            vodka_local_mods: Some(r"C:\Users\me\AppData\Local\VODKA\mods".to_owned()),
            include_larp_local: true,
            include_vodka_local: false,
            addon_names: vec!["vc_pack".to_owned(), "NewPack".to_owned()],
            stream_dir: Some(r"C:\AURA\mods\stream".to_owned()),
            stream_index: BTreeMap::from([("foo.ytd".to_owned(), r"x64\foo.ytd".to_owned())]),
            dlclist_generated: Some(r"C:\AURA\data\aura\generated\dlclist\dlclist.xml".to_owned()),
        }
    }

    #[test]
    fn normalizer_resolves_dots_and_rejects_escapes() {
        assert_eq!(normalize_parts(r"a\b\..\c").as_deref(), Some(r"a\c"));
        assert_eq!(normalize_parts("a/b/./c").as_deref(), Some(r"a\b\c"));
        assert_eq!(normalize_parts(r"..\a"), None);
        assert_eq!(normalize_parts(r"a\..\..\b"), None);
        assert_eq!(normalize_parts(""), None);
        assert_eq!(normalize_parts(r"a\b:c"), None);
        assert_eq!(normalize_parts("a\\b"), Some(r"a\b".to_owned()));
    }

    #[test]
    fn title_drive_paths_map_to_the_game_root() {
        let roots = config().overlay_roots();
        assert_eq!(
            relative_from_path(r"G:\data\levels.rpf", &config().game_root, &roots).as_deref(),
            Some(r"data\levels.rpf")
        );
        assert_eq!(
            relative_from_path("g:/x64/update.rpf", &config().game_root, &roots).as_deref(),
            Some(r"x64\update.rpf")
        );
        assert_eq!(
            relative_from_path(r"\\?\G:\data\a.meta", &config().game_root, &roots).as_deref(),
            Some(r"data\a.meta")
        );
        assert_eq!(
            relative_from_path(r"G:data\a.meta", &config().game_root, &roots).as_deref(),
            Some(r"data\a.meta")
        );
    }

    #[test]
    fn temp_and_other_drives_pass_through() {
        let roots = config().overlay_roots();
        let gr = &config().game_root;
        assert_eq!(relative_from_path(r"T:\tmp\x", gr, &roots), None);
        assert_eq!(relative_from_path(r"C:\Windows\x.dll", gr, &roots), None);
        assert_eq!(relative_from_path(r"\\server\share\g\file", gr, &roots), None);
        assert_eq!(relative_from_path(r"\\.\PhysicalDrive0", gr, &roots), None);
        assert_eq!(relative_from_path(r"\\?\UNC\server\x", gr, &roots), None);
        assert_eq!(relative_from_path(r"common:/data/version.txt", gr, &roots), None);
        assert_eq!(relative_from_path(r"platform:/data/x", gr, &roots), None);
    }

    #[test]
    fn absolute_paths_under_the_game_root_map_and_overlays_are_excluded() {
        let roots = config().overlay_roots();
        let gr = &config().game_root;
        assert_eq!(
            relative_from_path(r"d:\games\scarlett\data\x.rpf", gr, &roots).as_deref(),
            Some(r"data\x.rpf")
        );
        assert_eq!(
            relative_from_path(r"D:\Games\Scarlett2\data\x.rpf", gr, &roots),
            None,
            "prefix must end at a separator"
        );
        assert_eq!(
            relative_from_path(r"D:\Games\Scarlett\mods\data\x.rpf", gr, &roots),
            None,
            "path already inside the game's mods overlay"
        );
        assert_eq!(
            relative_from_path(r"C:\AURA\mods\data\x.rpf", gr, &roots),
            None,
            "path already inside the app's mods overlay"
        );
        assert_eq!(
            relative_from_path(r"C:\Users\me\AppData\Local\larp\mods\x.rpf", gr, &roots),
            None
        );
    }

    #[test]
    fn relative_paths_are_relative_to_the_game_root() {
        let roots = config().overlay_roots();
        let gr = &config().game_root;
        assert_eq!(
            relative_from_path(r"data\foo.rpf", gr, &roots).as_deref(),
            Some(r"data\foo.rpf")
        );
        assert_eq!(
            relative_from_path(r"\data\foo.rpf", gr, &roots).as_deref(),
            Some(r"data\foo.rpf")
        );
        assert_eq!(relative_from_path(r"mods\foo.rpf", gr, &roots), None);
        assert_eq!(relative_from_path(r"../game/x", gr, &roots), None);
        assert_eq!(relative_from_path("", gr, &roots), None);
    }

    #[test]
    fn candidates_follow_p1_to_p4_order() {
        let cfg = config();
        let got = candidates(r"G:\data\x.rpf", &cfg).expect("title path");
        assert_eq!(got.relative, r"data\x.rpf");
        assert_eq!(
            got.paths,
            vec![
                r"C:\AURA\mods\data\x.rpf",
                r"C:\Users\me\AppData\Local\larp\mods\data\x.rpf",
                r"D:\Games\Scarlett\mods\data\x.rpf",
            ]
        );
    }

    #[test]
    fn vodka_profile_adds_p4_and_drops_p2_when_not_auto() {
        let mut cfg = config();
        cfg.include_larp_local = false;
        cfg.include_vodka_local = true;
        let got = candidates(r"G:\data\x.rpf", &cfg).expect("title path");
        assert_eq!(
            got.paths,
            vec![
                r"C:\AURA\mods\data\x.rpf",
                r"D:\Games\Scarlett\mods\data\x.rpf",
                r"C:\Users\me\AppData\Local\VODKA\mods\data\x.rpf",
            ]
        );
    }

    #[test]
    fn stream_fallback_is_last_and_keyed_by_base_name() {
        let cfg = config();
        let got = candidates(r"G:\x64\levels\foo.ytd", &cfg).expect("title path");
        assert_eq!(
            got.paths.last().map(String::as_str),
            Some(r"C:\AURA\mods\stream\x64\foo.ytd")
        );
        let no_match = candidates(r"G:\x64\bar.ytd", &cfg).expect("title path");
        assert_eq!(no_match.paths.len(), 3);
    }

    #[test]
    fn dlclist_requests_prefer_the_generated_file() {
        let cfg = config();
        let got = candidates(r"G:\data\dlclist.xml", &cfg).expect("title path");
        assert_eq!(
            got.paths[0],
            r"C:\AURA\data\aura\generated\dlclist\dlclist.xml"
        );
        let other = candidates(r"G:\data\other.xml", &cfg).expect("title path");
        assert_eq!(other.paths[0], r"C:\AURA\mods\data\other.xml");
    }

    #[test]
    fn addon_requests_map_to_mods_addons_case_insensitively() {
        let cfg = config();
        let got = candidates("dlcpacks:/VC_PACK/dlc.rpf", &cfg).expect("addon");
        assert_eq!(got.paths, vec![r"C:\AURA\mods\addons\vc_pack\dlc.rpf"]);
        assert_eq!(got.relative, "dlcpacks:/vc_pack/dlc.rpf");

        let folder = candidates("dlcpacks:/newpack/", &cfg).expect("addon folder");
        assert_eq!(folder.paths, vec![r"C:\AURA\mods\addons\NewPack"]);

        let backslash = candidates(r"update:\dlcpacks\newpack\data\a.meta", &cfg)
            .or_else(|| candidates(r"G:\update\dlcpacks\newpack\data\a.meta", &cfg))
            .or_else(|| candidates(r"G:\x64\dlcpacks\newpack\data\a.meta", &cfg))
            .expect("dlcpacks folder form");
        assert_eq!(
            backslash.paths,
            vec![r"C:\AURA\mods\addons\NewPack\data\a.meta"]
        );

        assert_eq!(candidates("dlcpacks:/missing/dlc.rpf", &cfg), None);
    }

    #[test]
    fn addon_request_shapes() {
        assert_eq!(
            addon_request("dlcpacks:/pack/x"),
            Some(("pack".to_owned(), "x".to_owned()))
        );
        assert_eq!(
            addon_request(r"G:\x64\dlcpacks\pack\sub\y"),
            Some(("pack".to_owned(), r"sub\y".to_owned()))
        );
        assert_eq!(
            addon_request("update:/dlcpacks/pack/"),
            Some(("pack".to_owned(), String::new()))
        );
        assert_eq!(addon_request(r"G:\data\x.rpf"), None);
        assert_eq!(addon_request("dlcpacks:/"), None);
    }

    #[test]
    fn duplicate_candidates_from_equal_roots_are_removed() {
        let mut cfg = config();
        cfg.include_larp_local = false;
        cfg.game_root = r"D:\Games\Scarlett".to_owned();
        cfg.app_root = r"C:\AURA".to_owned();
        cfg.stream_dir = None;
        cfg.dlclist_generated = None;
        // An app root equal to game root would make P1 and P3 the same path.
        cfg.game_root = r"C:\AURA".to_owned();
        let got = candidates(r"G:\data\x.rpf", &cfg).expect("title path");
        assert_eq!(got.paths, vec![r"C:\AURA\mods\data\x.rpf"]);
    }
}
