//! Add-on DLC pack discovery (`mods\addons\<pack>\dlc.rpf`) and
//! `dlclist.xml` injection (spec §4.7).

use std::path::{Path, PathBuf};

/// One add-on pack found on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddonPack {
    /// Folder name under `mods\addons\`.
    pub name: String,
    /// The pack folder.
    pub dir: PathBuf,
    /// The pack's `dlc.rpf`.
    pub dlc_rpf: PathBuf,
    /// Size of `dlc.rpf` in bytes (must be non-zero).
    pub size: u64,
}

/// Scans `mods_addons_dir` for immediate subfolders that hold a non-empty
/// `dlc.rpf`. Packs are returned in case-insensitive name order. A missing
/// folder is not an error: it means no packs. A zero-byte `dlc.rpf` is
/// skipped (an incomplete copy, as vicerpf does).
pub fn scan_addons(mods_addons_dir: &Path) -> std::io::Result<Vec<AddonPack>> {
    let entries = match std::fs::read_dir(mods_addons_dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut packs = Vec::new();
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let dlc_rpf = dir.join("dlc.rpf");
        let Ok(meta) = std::fs::metadata(&dlc_rpf) else {
            continue;
        };
        if !meta.is_file() || meta.len() == 0 {
            continue;
        }
        packs.push(AddonPack {
            name,
            dir,
            dlc_rpf,
            size: meta.len(),
        });
    }
    packs.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(packs)
}

/// Returns `original` with `<Item>dlcpacks:/<pack>/</Item>` added for every
/// pack not already listed. The text is inserted before `</Paths>` (the GTA
/// dlclist layout), else before the last closing tag, else at the end.
/// BOM, line endings and existing content are preserved; packs are matched
/// case-insensitively and duplicates are not added.
pub fn inject_dlclist(original: &str, packs: &[String]) -> String {
    let (bom, body) = match original.strip_prefix('\u{feff}') {
        Some(rest) => ("\u{feff}", rest),
        None => ("", original),
    };
    let newline = if body.contains("\r\n") { "\r\n" } else { "\n" };
    let lower = body.to_ascii_lowercase();
    let mut missing: Vec<&str> = Vec::new();
    for pack in packs {
        let trimmed = pack.trim();
        if trimmed.is_empty() {
            continue;
        }
        let key = trimmed.to_ascii_lowercase();
        let listed = lower.contains(&format!("dlcpacks:/{key}/"))
            || lower.contains(&format!("dlcpacks:\\{key}\\"));
        if !listed && !missing.iter().any(|p| p.eq_ignore_ascii_case(trimmed)) {
            missing.push(trimmed);
        }
    }
    if missing.is_empty() {
        return original.to_owned();
    }

    let insert_at = if let Some(at) = lower.find("</paths>") {
        at
    } else if let Some(at) = lower.rfind("</") {
        at
    } else {
        body.len()
    };

    // Line start of the insertion point, and the indentation of that line.
    let line_start = body[..insert_at].rfind('\n').map_or(0, |i| i + 1);
    let indent_segment = &body[line_start..insert_at];
    let indent: String = indent_segment
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t' || *c == '\r')
        .filter(|c| *c != '\r')
        .collect();
    let child = format!("{indent}  ");
    let mut inserted = String::new();
    for pack in missing {
        inserted.push_str(&format!("{child}<Item>dlcpacks:/{pack}/</Item>{newline}"));
    }

    let mut out = String::with_capacity(original.len() + inserted.len());
    out.push_str(bom);
    // Insert at the start of the line that holds the closing tag when that
    // line has only indentation before the tag; otherwise right before it.
    if indent_segment.chars().all(|c| c == ' ' || c == '\t' || c == '\r') {
        out.push_str(&body[..line_start]);
        out.push_str(&inserted);
        out.push_str(&body[line_start..]);
    } else {
        out.push_str(&body[..insert_at]);
        if !body[..insert_at].ends_with('\n') {
            out.push_str(newline);
        }
        out.push_str(&inserted);
        out.push_str(&body[insert_at..]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_finds_only_packs_with_a_non_empty_dlc_rpf() {
        let root = std::env::temp_dir().join(format!(
            "aura-mods-addons-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let addons = root.join("addons");
        std::fs::create_dir_all(addons.join("b_pack")).unwrap();
        std::fs::write(addons.join("b_pack").join("dlc.rpf"), b"pack-b").unwrap();
        std::fs::create_dir_all(addons.join("empty")).unwrap();
        std::fs::write(addons.join("empty").join("dlc.rpf"), b"").unwrap();
        std::fs::create_dir_all(addons.join("no_rpf")).unwrap();
        std::fs::write(addons.join("loose.rpf"), b"not a folder").unwrap();
        std::fs::create_dir_all(addons.join("A_pack")).unwrap();
        std::fs::write(addons.join("A_pack").join("dlc.rpf"), b"pack-a").unwrap();

        let packs = scan_addons(&addons).unwrap();
        let names: Vec<&str> = packs.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["A_pack", "b_pack"]);
        assert_eq!(packs[0].size, 6);
        assert!(packs[0].dlc_rpf.ends_with("dlc.rpf"));
        assert!(packs[0].dir.ends_with("A_pack"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_addons_folder_is_no_packs() {
        let missing = std::env::temp_dir().join("aura-mods-addons-does-not-exist-xyz");
        assert!(scan_addons(&missing).unwrap().is_empty());
    }

    #[test]
    fn injects_before_paths_preserving_line_endings() {
        let original = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n<SMandatoryPacksData>\r\n  <Paths>\r\n    <Item>platform:/dlcPacks/mpChristmas/</Item>\r\n  </Paths>\r\n</SMandatoryPacksData>\r\n";
        let out = inject_dlclist(original, &["vc_pack".to_owned(), "NewPack".to_owned()]);
        let expected = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n<SMandatoryPacksData>\r\n  <Paths>\r\n    <Item>platform:/dlcPacks/mpChristmas/</Item>\r\n    <Item>dlcpacks:/vc_pack/</Item>\r\n    <Item>dlcpacks:/NewPack/</Item>\r\n  </Paths>\r\n</SMandatoryPacksData>\r\n";
        assert_eq!(out, expected);
        assert!(!out.replace("\r\n", "").contains('\n'), "keeps CRLF");
    }

    #[test]
    fn existing_packs_are_skipped_case_insensitively() {
        let original = "<Paths>\n  <Item>dlcpacks:/VC_PACK/</Item>\n</Paths>\n";
        let out = inject_dlclist(original, &["vc_pack".to_owned(), "new".to_owned()]);
        assert_eq!(out.matches("VC_PACK").count(), 1, "existing item is not duplicated");
        assert!(!out.contains("dlcpacks:/vc_pack/"));
        assert!(out.contains("<Item>dlcpacks:/new/</Item>"));
        // Already present only: unchanged.
        let same = inject_dlclist(original, &["vc_pack".to_owned()]);
        assert_eq!(same, original);
    }

    #[test]
    fn bom_and_no_paths_fallbacks_are_handled() {
        let with_bom = "\u{feff}<Paths>\n</Paths>";
        let out = inject_dlclist(with_bom, &["p".to_owned()]);
        assert!(out.starts_with("\u{feff}"));
        assert!(out.contains("  <Item>dlcpacks:/p/</Item>\n</Paths>"));

        let no_paths = "<Root>\n  <Other/>\n</Root>\n";
        let out = inject_dlclist(no_paths, &["p".to_owned()]);
        assert_eq!(
            out,
            "<Root>\n  <Other/>\n  <Item>dlcpacks:/p/</Item>\n</Root>\n"
        );

        let no_tags = "plain text";
        let out = inject_dlclist(no_tags, &["p".to_owned()]);
        assert_eq!(out, "plain text\n  <Item>dlcpacks:/p/</Item>\n");
    }

    #[test]
    fn empty_and_duplicate_pack_names_are_ignored() {
        let original = "<Paths>\n</Paths>\n";
        assert_eq!(
            inject_dlclist(original, &["".to_owned(), "  ".to_owned()]),
            original
        );
        let out = inject_dlclist(original, &["p".to_owned(), "P".to_owned()]);
        assert_eq!(out.matches("<Item>").count(), 1);
    }
}
