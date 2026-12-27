//! `[Mods]` settings from `settings.ini`: the profile that is active, and
//! whether mods and plugins are enabled (spec §4.2).

use std::path::{Path, PathBuf};

/// The three launcher profiles. The stub file name and the `ModProfile`
/// value both choose one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    Aura,
    Vodka,
    Larp,
}

impl Profile {
    pub const ALL: [Profile; 3] = [Profile::Aura, Profile::Vodka, Profile::Larp];

    /// The name written in the log and in `ModProfile`.
    pub fn as_str(self) -> &'static str {
        match self {
            Profile::Aura => "AURA",
            Profile::Vodka => "VODKA",
            Profile::Larp => "LARP",
        }
    }

    /// The file name the main module is shown under for this profile.
    pub fn exe_name(self) -> &'static str {
        match self {
            Profile::Aura => "aura.exe",
            Profile::Vodka => "vodka.exe",
            Profile::Larp => "larp.exe",
        }
    }

    /// Parses `AUTO` (the default) as `None`; parses `AURA`, `VODKA`, `LARP`
    /// (any case) as `Some`. Unknown values are `None` from [`Profile::parse`]
    /// below, so callers can tell "AUTO" from "bad value".
    pub fn parse(value: &str) -> Option<Profile> {
        match value.trim().to_ascii_uppercase().as_str() {
            "AURA" => Some(Profile::Aura),
            "VODKA" => Some(Profile::Vodka),
            "LARP" => Some(Profile::Larp),
            _ => None,
        }
    }

    /// The profile a stub file name stands for (`aura.exe`, `vodka.exe`,
    /// `larp.exe`; any folder and case). Unknown names are `None`.
    pub fn from_stub_path(path: &str) -> Option<Profile> {
        let name = path
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(path)
            .to_ascii_lowercase();
        match name.as_str() {
            "aura.exe" => Some(Profile::Aura),
            "vodka.exe" => Some(Profile::Vodka),
            "larp.exe" => Some(Profile::Larp),
            _ => None,
        }
    }
}

/// The `ModProfile` setting: `AUTO` follows the stub that was started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProfileChoice {
    #[default]
    Auto,
    Forced(Profile),
}

/// The `[Mods]` section with spec defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModsSettings {
    pub mod_profile: ProfileChoice,
    pub enable_mods: bool,
    pub enable_plugins: bool,
}

impl Default for ModsSettings {
    fn default() -> Self {
        Self {
            mod_profile: ProfileChoice::Auto,
            enable_mods: true,
            enable_plugins: true,
        }
    }
}

/// The settings that drive the loader after the stub profile, the settings
/// file and `LARP_NO_MODS` are combined.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    /// The profile of the stub exe that was started (`aura.exe` -> `Aura`).
    pub stub_profile: Profile,
    /// The profile actually active (stub profile for `AUTO`, else forced).
    pub profile: Profile,
    /// True when `ModProfile=AUTO` was chosen (not when forced).
    pub auto_profile: bool,
    pub enable_mods: bool,
    pub enable_plugins: bool,
    /// True when `LARP_NO_MODS=1` turned everything off.
    pub disabled_by_env: bool,
    /// Non-fatal config problems, to write to `aura_mods.log`.
    pub warnings: Vec<String>,
}

impl Resolved {
    /// `%LOCALAPPDATA%\larp\mods` is in the overlay priority when the active
    /// profile is `LARP` or when `ModProfile=AUTO` (spec §4.5 P2).
    pub fn include_larp_local(&self) -> bool {
        self.auto_profile || self.profile == Profile::Larp
    }

    /// `%LOCALAPPDATA%\VODKA\mods` is in the overlay priority for `VODKA`
    /// only (spec §4.5 P4).
    pub fn include_vodka_local(&self) -> bool {
        self.profile == Profile::Vodka
    }
}

/// Parses the `[Mods]` section of a `settings.ini` text. Section and key
/// names are case-insensitive; `;` and `#` start a comment outside quotes;
/// spaces around keys and values are ignored; matched surrounding quotes are
/// removed; CRLF and a UTF-8 BOM are tolerated. Unknown keys and bad values
/// leave the default in place and add a warning. Other sections are ignored,
/// so the graphics keys of the same file are not touched.
pub fn parse_mods_ini(text: &str) -> (ModsSettings, Vec<String>) {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut settings = ModsSettings::default();
    let mut warnings = Vec::new();
    let mut in_mods = false;
    for (index, raw) in text.lines().enumerate() {
        let line_no = index + 1;
        let line = raw.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix('[') {
            let Some((name, _)) = rest.split_once(']') else {
                if in_mods {
                    warnings.push(format!("line {line_no}: malformed section header ignored"));
                }
                continue;
            };
            in_mods = name.trim().eq_ignore_ascii_case("Mods");
            continue;
        }
        if !in_mods {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            warnings.push(format!("line {line_no}: line without `=` ignored"));
            continue;
        };
        let key = strip_comment(key).trim();
        let value = strip_comment(value).trim();
        let value = unquote(value);
        if key.eq_ignore_ascii_case("ModProfile") {
            if value.eq_ignore_ascii_case("AUTO") {
                settings.mod_profile = ProfileChoice::Auto;
            } else if let Some(profile) = Profile::parse(value) {
                settings.mod_profile = ProfileChoice::Forced(profile);
            } else {
                warnings.push(format!(
                    "line {line_no}: unknown ModProfile `{value}`, using AUTO (the stub's profile)"
                ));
                settings.mod_profile = ProfileChoice::Auto;
            }
        } else if key.eq_ignore_ascii_case("EnableMods") {
            match parse_switch(value) {
                Some(on) => settings.enable_mods = on,
                None => warnings.push(format!(
                    "line {line_no}: EnableMods must be 0 or 1, got `{value}`; using 1"
                )),
            }
        } else if key.eq_ignore_ascii_case("EnablePlugins") {
            match parse_switch(value) {
                Some(on) => settings.enable_plugins = on,
                None => warnings.push(format!(
                    "line {line_no}: EnablePlugins must be 0 or 1, got `{value}`; using 1"
                )),
            }
        } else {
            warnings.push(format!("line {line_no}: unknown [Mods] key `{key}` ignored"));
        }
    }
    (settings, warnings)
}

/// `1` is on, `0` is off; anything else is not a switch value.
fn parse_switch(value: &str) -> Option<bool> {
    match value.trim() {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    }
}

/// `;` or `#` outside quotes starts a comment.
fn strip_comment(s: &str) -> &str {
    let mut quote: Option<char> = None;
    for (i, c) in s.char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == ';' || c == '#' => return &s[..i],
            None => {}
        }
    }
    s
}

/// Removes one matched pair of surrounding double or single quotes.
fn unquote(s: &str) -> &str {
    let bytes = s.as_bytes();
    if bytes.len() >= 2 {
        let first = bytes[0];
        let last = bytes[bytes.len() - 1];
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            return &s[1..s.len() - 1];
        }
    }
    s
}

/// Combines the stub profile, parsed settings and `LARP_NO_MODS`. `AUTO`
/// picks the stub profile; `LARP_NO_MODS=1` (the value trimmed exactly as
/// the legacy loader did) turns mods and plugins off, and `ModProfile` is
/// then ignored.
pub fn resolve(stub_profile: Profile, settings: &ModsSettings, no_mods_env: bool, warnings: Vec<String>) -> Resolved {
    let mut warnings = warnings;
    let (profile, auto_profile) = if no_mods_env {
        if !matches!(settings.mod_profile, ProfileChoice::Auto) {
            warnings.push("LARP_NO_MODS=1: ModProfile is ignored".to_owned());
        }
        (stub_profile, true)
    } else {
        match settings.mod_profile {
            ProfileChoice::Auto => (stub_profile, true),
            ProfileChoice::Forced(profile) => (profile, false),
        }
    };
    Resolved {
        stub_profile,
        profile,
        auto_profile,
        enable_mods: !no_mods_env && settings.enable_mods,
        enable_plugins: !no_mods_env && settings.enable_plugins,
        disabled_by_env: no_mods_env,
        warnings,
    }
}

/// The TitleId from a `MicrosoftGame.config` (`<TitleId>7952987A</TitleId>`),
/// trimmed and upper-cased. It names the settings folder
/// (`data\<TITLEID>\settings.ini`, as `run.rs` uses). `None` if there is no
/// TitleId or it is empty or has characters that cannot be a folder name.
pub fn parse_title_id(manifest: &str) -> Option<String> {
    let lower = manifest.to_ascii_lowercase();
    let open = "<titleid>";
    let start = lower.find(open)? + open.len();
    let end = start + lower[start..].find("</titleid>")?;
    let id = manifest.get(start..end)?.trim().to_ascii_uppercase();
    if id.is_empty() || id.len() > 32 {
        return None;
    }
    if !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return None;
    }
    Some(id)
}

/// Settings files to try, in order: the launcher's
/// `data\<TITLEID>\settings.ini` (as `run.rs` uses), then
/// `<APP_ROOT>\settings.ini`, then `<ENGINE_DIR>\settings.ini`. The first one
/// that exists is read; no file is ever written.
pub fn settings_candidates(
    app_data_dir: &Path,
    title_id: Option<&str>,
    app_root: &Path,
    engine_dir: &Path,
) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(id) = title_id.filter(|id| !id.is_empty()) {
        paths.push(app_data_dir.join(id).join("settings.ini"));
    }
    paths.push(app_root.join("settings.ini"));
    let engine_file = engine_dir.join("settings.ini");
    if !paths.iter().any(|p| same_path(p, &engine_file)) {
        paths.push(engine_file);
    }
    paths
}

fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_auto_and_both_enabled() {
        let (settings, warnings) = parse_mods_ini("");
        assert_eq!(settings, ModsSettings::default());
        assert_eq!(settings.mod_profile, ProfileChoice::Auto);
        assert!(settings.enable_mods);
        assert!(settings.enable_plugins);
        assert!(warnings.is_empty());
    }

    #[test]
    fn profile_values_are_case_insensitive_and_auto_is_not_a_force() {
        for (text, want) in [
            ("[Mods]\nModProfile=vodka", ProfileChoice::Forced(Profile::Vodka)),
            ("[mods]\nmodprofile = \"LARP\"", ProfileChoice::Forced(Profile::Larp)),
            ("[MODS]\nModProfile=AUTO", ProfileChoice::Auto),
            ("[Mods]\nModProfile=aura", ProfileChoice::Forced(Profile::Aura)),
        ] {
            let (settings, warnings) = parse_mods_ini(text);
            assert_eq!(settings.mod_profile, want, "{text:?}");
            assert!(warnings.is_empty(), "{warnings:?}");
        }
    }

    #[test]
    fn unknown_profile_warns_and_falls_back_to_auto() {
        let (settings, warnings) = parse_mods_ini("[Mods]\nModProfile=VICE");
        assert_eq!(settings.mod_profile, ProfileChoice::Auto);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("VICE"));
    }

    #[test]
    fn switches_only_accept_zero_and_one() {
        let (settings, warnings) = parse_mods_ini("[Mods]\nEnableMods=0\nEnablePlugins=1");
        assert!(!settings.enable_mods);
        assert!(settings.enable_plugins);
        assert!(warnings.is_empty());

        let (settings, warnings) = parse_mods_ini("[Mods]\nEnableMods=yes\nEnablePlugins=");
        assert!(settings.enable_mods, "bad value keeps the default");
        assert!(settings.enable_plugins);
        assert_eq!(warnings.len(), 2);
    }

    #[test]
    fn graphics_sections_and_keys_are_not_touched() {
        let text = include_str!("../../../distro/AURA/data/7952987A/settings.ini");
        let (settings, warnings) = parse_mods_ini(text);
        assert_eq!(settings, ModsSettings::default());
        assert!(warnings.is_empty());
    }

    #[test]
    fn comments_quotes_bom_crlf_and_spacing_are_handled() {
        let text = "\u{feff}; header\r\n[Untested]\r\nModProfile = LARP\r\n[Mods]\r\n  ModProfile = 'vodka' ; inline\r\nEnableMods = \"0\" # off\r\nEnablePlugins=1\r\n";
        let (settings, warnings) = parse_mods_ini(text);
        assert_eq!(settings.mod_profile, ProfileChoice::Forced(Profile::Vodka));
        assert!(!settings.enable_mods);
        assert!(settings.enable_plugins);
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[test]
    fn later_keys_win_and_unknown_keys_warn() {
        let (settings, warnings) = parse_mods_ini("[Mods]\nEnableMods=0\nEnableMods=1\nColour=blue");
        assert!(settings.enable_mods);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("Colour"));
    }

    #[test]
    fn auto_resolves_to_the_stub_profile() {
        for stub in Profile::ALL {
            let resolved = resolve(stub, &ModsSettings::default(), false, Vec::new());
            assert_eq!(resolved.profile, stub);
            assert!(resolved.auto_profile);
            assert!(resolved.enable_mods);
            assert!(resolved.enable_plugins);
            assert_eq!(resolved.stub_profile, stub);
        }
    }

    #[test]
    fn forced_profile_overrides_the_stub() {
        let settings = ModsSettings {
            mod_profile: ProfileChoice::Forced(Profile::Vodka),
            ..ModsSettings::default()
        };
        let resolved = resolve(Profile::Aura, &settings, false, Vec::new());
        assert_eq!(resolved.profile, Profile::Vodka);
        assert!(!resolved.auto_profile);
        assert!(resolved.include_vodka_local());
        assert!(!resolved.include_larp_local());
    }

    #[test]
    fn larp_local_folder_is_active_for_larp_and_auto() {
        let auto = resolve(Profile::Aura, &ModsSettings::default(), false, Vec::new());
        assert!(auto.include_larp_local());
        let forced_larp = resolve(
            Profile::Aura,
            &ModsSettings {
                mod_profile: ProfileChoice::Forced(Profile::Larp),
                ..ModsSettings::default()
            },
            false,
            Vec::new(),
        );
        assert!(forced_larp.include_larp_local());
        let forced_aura = resolve(
            Profile::Larp,
            &ModsSettings {
                mod_profile: ProfileChoice::Forced(Profile::Aura),
                ..ModsSettings::default()
            },
            false,
            Vec::new(),
        );
        assert!(!forced_aura.include_larp_local());
    }

    #[test]
    fn no_mods_env_is_the_master_off_switch() {
        let settings = ModsSettings {
            mod_profile: ProfileChoice::Forced(Profile::Larp),
            ..ModsSettings::default()
        };
        let resolved = resolve(Profile::Aura, &settings, true, Vec::new());
        assert_eq!(resolved.profile, Profile::Aura);
        assert!(resolved.disabled_by_env);
        assert!(!resolved.enable_mods);
        assert!(!resolved.enable_plugins);
        assert_eq!(resolved.warnings.len(), 1);
    }

    #[test]
    fn stub_names_map_to_profiles() {
        assert_eq!(Profile::from_stub_path(r"C:\AURA\bin\aura.exe"), Some(Profile::Aura));
        assert_eq!(Profile::from_stub_path("VODKA.EXE"), Some(Profile::Vodka));
        assert_eq!(Profile::from_stub_path("/tmp/larp.exe"), Some(Profile::Larp));
        assert_eq!(Profile::from_stub_path("game_scarlett_master.exe"), None);
        assert_eq!(Profile::Aura.exe_name(), "aura.exe");
    }

    #[test]
    fn title_id_is_read_from_the_manifest() {
        let manifest = r#"<Game configVersion="1"><ShellVisuals/><TitleId>7952987A</TitleId><ExecutableList/></Game>"#;
        assert_eq!(parse_title_id(manifest).as_deref(), Some("7952987A"));
        assert_eq!(parse_title_id("<game><titleid> 7952987a </titleid></game>").as_deref(), Some("7952987A"));
        assert_eq!(parse_title_id("<Game></Game>"), None);
        assert_eq!(parse_title_id("<TitleId>../x</TitleId>"), None);
    }

    #[test]
    fn settings_candidates_follow_the_spec_order() {
        let base = Path::new("AURA-root");
        let paths = settings_candidates(
            &base.join("data"),
            Some("7952987A"),
            base,
            &base.join("bin"),
        );
        assert_eq!(paths.len(), 3);
        assert!(paths[0].ends_with(Path::new("7952987A").join("settings.ini")));
        assert_eq!(paths[1], base.join("settings.ini"));
        assert_eq!(paths[2], base.join("bin").join("settings.ini"));
        assert!(paths[0].starts_with(base.join("data")));
        let no_id = settings_candidates(
            Path::new(r"C:\AURA\data"),
            None,
            Path::new(r"C:\AURA"),
            Path::new(r"C:\AURA"),
        );
        assert_eq!(no_id.len(), 1, "engine dir equals app root: one candidate");
    }
}
