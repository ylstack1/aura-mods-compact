//! Host-layer VFS overlay (spec §4.5): hooks the host's file APIs so title
//! opens (which go through the HLE `files` module to host `kernel32`) and
//! DirectStorage opens are redirected to the mod overlay.
//!
//! Rules: only read opens are redirected; a thread-local guard stops
//! re-entry; every failure falls back to the original path; zero-byte overlay
//! files are skipped; `dlclist.xml` is generated from the game's file plus
//! the add-on packs on first use.
//!
//! `LARP_TRACE_FILES=1` logs every distinct title file request (the Phase 0
//! trace): relative path, API, and the candidate that was chosen.

use std::cell::Cell;
use std::collections::HashSet;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use aura_mods::addons;
use aura_mods::path::{self, OverlayConfig};

use crate::mods::{log, win};

type Handle = *mut c_void;

// Access/creation constants (Win32 / NT).
const OPEN_EXISTING: u32 = 3;
const FILE_OPEN: u32 = 1;
const GENERIC_WRITE: u32 = 0x4000_0000;
const GENERIC_ALL: u32 = 0x1000_0000;
const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
const FILE_WRITE_DATA: u32 = 0x2;
const FILE_APPEND_DATA: u32 = 0x4;
const FILE_WRITE_EA: u32 = 0x10;
const FILE_WRITE_ATTRIBUTES: u32 = 0x100;
const DELETE: u32 = 0x0001_0000;
const WRITE_DAC: u32 = 0x0004_0000;
const WRITE_OWNER: u32 = 0x0008_0000;
const FILE_DELETE_ON_CLOSE: u32 = 0x0000_1000;
/// `FILE_FLAG_DELETE_ON_CLOSE` in the Win32 `dwFlagsAndAttributes` argument.
const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
const WRITE_BITS: u32 = GENERIC_WRITE
    | GENERIC_ALL
    | MAXIMUM_ALLOWED
    | FILE_WRITE_DATA
    | FILE_APPEND_DATA
    | FILE_WRITE_EA
    | FILE_WRITE_ATTRIBUTES
    | DELETE
    | WRITE_DAC
    | WRITE_OWNER;

thread_local! {
    static IN_HOOK: Cell<bool> = const { Cell::new(false) };
}

struct HookGuard;

fn enter_hook() -> Option<HookGuard> {
    IN_HOOK.with(|inside| {
        if inside.get() {
            None
        } else {
            inside.set(true);
            Some(HookGuard)
        }
    })
}

impl Drop for HookGuard {
    fn drop(&mut self) {
        IN_HOOK.with(|inside| inside.set(false));
    }
}

struct VfsState {
    cfg: OverlayConfig,
    trace: bool,
    seen: Mutex<HashSet<String>>,
    gen_lock: Mutex<()>,
    /// The generated `dlclist.xml` was made (or its source could not be read)
    /// during this run; a stale file from an earlier run is never reused.
    generated_done: AtomicBool,
    /// Lower-case folder paths that do not exist; a mods tree that is not
    /// there costs no repeated file checks per open (spec Phase 2).
    missing_dirs: Mutex<HashSet<String>>,
    device_map: Vec<(String, String)>,
}

static STATE: OnceLock<VfsState> = OnceLock::new();

/// Trampolines of the hooked host functions (0 when not installed).
#[derive(Default)]
struct Originals {
    create_file_w: AtomicUsize,
    create_file_a: AtomicUsize,
    create_file2: AtomicUsize,
    nt_create_file: AtomicUsize,
    get_attr_w: AtomicUsize,
    get_attr_a: AtomicUsize,
    get_attr_ex_w: AtomicUsize,
    get_attr_ex_a: AtomicUsize,
    find_first_w: AtomicUsize,
    find_first_ex_w: AtomicUsize,
}

static ORIG: Originals = Originals {
    create_file_w: AtomicUsize::new(0),
    create_file_a: AtomicUsize::new(0),
    create_file2: AtomicUsize::new(0),
    nt_create_file: AtomicUsize::new(0),
    get_attr_w: AtomicUsize::new(0),
    get_attr_a: AtomicUsize::new(0),
    get_attr_ex_w: AtomicUsize::new(0),
    get_attr_ex_a: AtomicUsize::new(0),
    find_first_w: AtomicUsize::new(0),
    find_first_ex_w: AtomicUsize::new(0),
};

#[cfg(windows)]
unsafe fn original<T: Copy>(slot: &AtomicUsize) -> T {
    let addr = slot.load(Ordering::Acquire);
    // SAFETY: the slot holds a trampoline with the original signature.
    unsafe { std::mem::transmute_copy::<usize, T>(&addr) }
}

fn note_once(state: &VfsState, key: String) -> bool {
    let Ok(mut seen) = state.seen.lock() else {
        return false;
    };
    seen.insert(key)
}

fn is_valid_handle(handle: Handle) -> bool {
    !handle.is_null() && handle != (-1isize as Handle)
}

/// Read-only open test for `CreateFileW/A/2` (only `OPEN_EXISTING` with no
/// write/delete bits) and no delete-on-close flag.
fn is_read_only_open(access: u32, disposition: u32, flags: u32) -> bool {
    disposition == OPEN_EXISTING && access & WRITE_BITS == 0 && flags & FILE_FLAG_DELETE_ON_CLOSE == 0
}

/// Long-path form for `std::fs` metadata checks (same threshold as
/// `larp-hle` `files.rs`).
fn host_path(path: &str) -> std::path::PathBuf {
    if path.len() >= 248 && !path.starts_with(r"\\?\") {
        std::path::PathBuf::from(format!(r"\\?\{path}"))
    } else {
        std::path::PathBuf::from(path)
    }
}

/// True when the parent folder of `path` exists. Missing parents are
/// remembered for the rest of the run (spec Phase 2: negative lookup cache),
/// so a game folder with no mods overlay costs one directory check per tree.
fn parent_dir_exists(state: &VfsState, path: &str) -> bool {
    let Some(parent) = path.rsplit_once('\\').map(|(dir, _)| dir) else {
        return true;
    };
    let key = parent.to_ascii_lowercase();
    let Ok(mut missing) = state.missing_dirs.lock() else {
        return true;
    };
    if missing.contains(&key) {
        return false;
    }
    let exists = std::fs::metadata(host_path(parent)).is_ok_and(|m| m.is_dir());
    if !exists {
        missing.insert(key);
    }
    exists
}

fn usable_file(state: &VfsState, path: &str) -> bool {
    parent_dir_exists(state, path)
        && std::fs::metadata(host_path(path)).is_ok_and(|m| m.is_file() && m.len() > 0)
}

fn usable_any(state: &VfsState, path: &str) -> bool {
    if !parent_dir_exists(state, path) {
        return false;
    }
    match std::fs::metadata(host_path(path)) {
        Ok(m) if m.is_dir() => true,
        Ok(m) if m.is_file() => m.len() > 0,
        _ => false,
    }
}

fn usable_dir(state: &VfsState, path: &str) -> bool {
    parent_dir_exists(state, path)
        && std::fs::metadata(host_path(path)).is_ok_and(|m| m.is_dir())
}

/// True when the file's first byte is a NUL: an incomplete copy (spec §4.5
/// step 8). Only read for the candidate that would be chosen.
fn starts_with_nul(path: &str) -> bool {
    use std::io::Read;
    let mut byte = [0u8; 1];
    match std::fs::File::open(host_path(path)).and_then(|mut file| file.read(&mut byte)) {
        Ok(1) => byte[0] == 0,
        Ok(_) => false,
        Err(_) => true,
    }
}

fn write_generated_dlclist(state: &VfsState, relative: &str) {
    let Some(generated) = &state.cfg.dlclist_generated else {
        return;
    };
    if state.cfg.addon_names.is_empty() {
        return;
    }
    if state.generated_done.load(Ordering::Acquire) {
        return;
    }
    let Ok(_guard) = state.gen_lock.try_lock() else {
        return;
    };
    if state.generated_done.load(Ordering::Acquire) {
        return;
    }
    // Mark done in every path: the generated file is made once per run and
    // a failure is logged once, not on every open.
    state.generated_done.store(true, Ordering::Release);
    let source = format!(r"{}\{}", state.cfg.game_root.trim_end_matches(['\\', '/']), relative);
    let original = match std::fs::read_to_string(host_path(&source)) {
        Ok(text) => text,
        Err(e) => {
            log::write(&format!("dlclist: cannot read original {source}: {e}; no generated overlay"));
            return;
        }
    };
    let injected = addons::inject_dlclist(&original, &state.cfg.addon_names);
    let target = host_path(generated);
    if let Some(parent) = target.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let temp = target.with_extension("xml.tmp");
    match std::fs::write(&temp, injected).and_then(|()| std::fs::rename(&temp, &target)) {
        Ok(()) => log::write(&format!(
            "dlclist: generated {generated} from {source} with packs {:?}",
            state.cfg.addon_names
        )),
        Err(e) => {
            let _ = std::fs::remove_file(&temp);
            log::write(&format!("dlclist: cannot write {generated}: {e}"));
        }
    }
}

/// Resolves a request to the first existing overlay file. Logs the redirect
/// once per `(raw, target)` pair.
fn redirect_file(raw: &str, api: &str) -> Option<String> {
    let state = STATE.get()?;
    let candidates = path::candidates(raw, &state.cfg);
    let relative = candidates.as_ref().map(|c| c.relative.clone());
    let Some(candidates) = candidates else {
        if state.trace && note_once(state, format!("trace:{api}:{raw}")) {
            log::write(&format!("trace {api}: {raw} -> pass (not a game path)"));
        }
        return None;
    };
    if relative.as_deref().is_some_and(|r| r.eq_ignore_ascii_case("dlclist.xml") || r.to_ascii_lowercase().ends_with(r"\dlclist.xml")) {
        write_generated_dlclist(state, &candidates.relative);
    }
    for candidate in &candidates.paths {
        if usable_file(state, candidate) {
            if starts_with_nul(candidate) {
                log::write(&format!(
                    "skip overlay {} for {}: file starts with NUL (incomplete copy); using the original",
                    candidate, candidates.relative
                ));
                return None;
            }
            if state.trace && note_once(state, format!("trace:{api}:{raw}")) {
                log::write(&format!(
                    "trace {api}: {} -> {}",
                    candidates.relative, candidate
                ));
            }
            if note_once(state, format!("redirect:{}:{}", candidates.relative.to_ascii_lowercase(), candidate.to_ascii_lowercase())) {
                log::write(&format!("redirect {} -> {}", candidates.relative, candidate));
            }
            return Some(candidate.clone());
        }
    }
    if state.trace && note_once(state, format!("trace:{api}:{raw}")) {
        log::write(&format!("trace {api}: {} -> original", candidates.relative));
    }
    None
}

/// Same as [`redirect_file`] but accepts overlay folders too (attributes and
/// directory checks).
fn redirect_existing(raw: &str, api: &str) -> Option<String> {
    let state = STATE.get()?;
    let candidates = path::candidates(raw, &state.cfg)?;
    if candidates.relative.to_ascii_lowercase().ends_with("dlclist.xml") {
        write_generated_dlclist(state, &candidates.relative);
    }
    for candidate in &candidates.paths {
        if usable_any(state, candidate) {
            if state.trace && note_once(state, format!("trace:{api}:{raw}")) {
                log::write(&format!("trace {api}: {} -> {}", candidates.relative, candidate));
            }
            if note_once(state, format!("redirect:{}:{}", candidates.relative.to_ascii_lowercase(), candidate.to_ascii_lowercase())) {
                log::write(&format!("redirect {} -> {}", candidates.relative, candidate));
            }
            return Some(candidate.clone());
        }
    }
    if state.trace && note_once(state, format!("trace:{api}:{raw}")) {
        log::write(&format!("trace {api}: {} -> original", candidates.relative));
    }
    None
}

/// `FindFirstFile*` request: a wildcard in the last component redirects the
/// folder to the first overlay folder that has the directory; an exact name
/// goes through [`redirect_existing`].
fn redirect_find(raw: &str, api: &str) -> Option<String> {
    let trimmed = raw;
    let last_sep = trimmed.rfind(['\\', '/']);
    let pattern = last_sep.map_or(trimmed, |i| &trimmed[i + 1..]);
    if pattern.contains('*') || pattern.contains('?') {
        let state = STATE.get()?;
        let dir_request = match last_sep {
            Some(0) => "",
            Some(i) => &trimmed[..i],
            None => ".",
        };
        if dir_request.is_empty() || dir_request == "." {
            return None;
        }
        let candidates = path::candidates(dir_request, &state.cfg)?;
        for candidate in &candidates.paths {
            if usable_dir(state, candidate) {
                let target = format!(r"{}\{}", candidate.trim_end_matches(['\\', '/']), pattern);
                if state.trace && note_once(state, format!("trace:{api}:{raw}")) {
                    log::write(&format!("trace {api}: {} -> {}", candidates.relative, target));
                }
                if note_once(state, format!("redirect:{}:{}", candidates.relative.to_ascii_lowercase(), candidate.to_ascii_lowercase())) {
                    log::write(&format!("redirect {} -> {}\\{}", candidates.relative, candidate, pattern));
                }
                return Some(target);
            }
        }
        if state.trace && note_once(state, format!("trace:{api}:{raw}")) {
            log::write(&format!("trace {api}: {} -> original", candidates.relative));
        }
        return None;
    }
    redirect_existing(raw, api)
}

/// Converts an NT path (`\??\C:\...` or `\Device\HarddiskVolumeN\...`) to a
/// DOS path. `None` for paths not based on a drive (device, named pipe).
fn nt_to_dos(raw: &str) -> Option<String> {
    if let Some(rest) = raw.strip_prefix(r"\??\") {
        let bytes = rest.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            return Some(rest.to_owned());
        }
        return None;
    }
    let state = STATE.get()?;
    for (device, letter) in &state.device_map {
        if raw.len() >= device.len() && raw[..device.len()].eq_ignore_ascii_case(device) {
            return Some(format!("{letter}{}", &raw[device.len()..]));
        }
    }
    None
}

fn ansi_path(ptr: *const u8) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: the caller passes a NUL-terminated string.
    let bytes = unsafe { std::ffi::CStr::from_ptr(ptr.cast()) }.to_bytes();
    if bytes.is_empty() || !bytes.is_ascii() {
        return None;
    }
    Some(String::from_utf8_lossy(bytes).into_owned())
}

// ---- Hook implementations (Windows) -------------------------------------

#[cfg(windows)]
mod imp {
    use super::*;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct UnicodeString {
        length: u16,
        maximum_length: u16,
        buffer: *mut u16,
    }

    #[repr(C)]
    struct ObjectAttributes {
        length: u32,
        root_directory: *mut c_void,
        object_name: *mut UnicodeString,
        attributes: u32,
        security_descriptor: *mut c_void,
        security_quality_of_service: *mut c_void,
    }

    type CreateFileWFn = unsafe extern "system" fn(*const u16, u32, u32, *const c_void, u32, u32, Handle) -> Handle;
    type CreateFileAFn = unsafe extern "system" fn(*const u8, u32, u32, *const c_void, u32, u32, Handle) -> Handle;
    type CreateFile2Fn = unsafe extern "system" fn(*const u16, u32, u32, u32, *const c_void) -> Handle;
    type NtCreateFileFn = unsafe extern "system" fn(
        *mut Handle,
        u32,
        *mut ObjectAttributes,
        *mut c_void,
        *const i64,
        u32,
        u32,
        u32,
        u32,
        *const c_void,
        u32,
    ) -> i32;
    type GetAttrWFn = unsafe extern "system" fn(*const u16) -> u32;
    type GetAttrAFn = unsafe extern "system" fn(*const u8) -> u32;
    type GetAttrExWFn = unsafe extern "system" fn(*const u16, i32, *mut c_void) -> i32;
    type GetAttrExAFn = unsafe extern "system" fn(*const u8, i32, *mut c_void) -> i32;
    type FindFirstWFn = unsafe extern "system" fn(*const u16, *mut c_void) -> Handle;
    type FindFirstExWFn = unsafe extern "system" fn(*const u16, i32, *mut c_void, i32, *mut c_void, u32) -> Handle;

    unsafe extern "system" fn hook_create_file_w(
        name: *const u16,
        access: u32,
        share: u32,
        security: *const c_void,
        disposition: u32,
        flags: u32,
        template: Handle,
    ) -> Handle {
        let orig: CreateFileWFn = unsafe { original(&ORIG.create_file_w) };
        let Some(_guard) = enter_hook() else {
            return unsafe { orig(name, access, share, security, disposition, flags, template) };
        };
        if is_read_only_open(access, disposition, flags)
            && let Some(raw) = unsafe { win::read_wide(name) }
            && let Some(target) = redirect_file(&raw, "CreateFileW")
        {
            let target_w = win::wide(&target);
            let handle = unsafe { orig(target_w.as_ptr(), access, share, security, disposition, flags, template) };
            if is_valid_handle(handle) {
                return handle;
            }
            log::write(&format!("fallback: CreateFileW {target} failed; using original path"));
        }
        unsafe { orig(name, access, share, security, disposition, flags, template) }
    }

    unsafe extern "system" fn hook_create_file_a(
        name: *const u8,
        access: u32,
        share: u32,
        security: *const c_void,
        disposition: u32,
        flags: u32,
        template: Handle,
    ) -> Handle {
        let orig_a: CreateFileAFn = unsafe { original(&ORIG.create_file_a) };
        let Some(_guard) = enter_hook() else {
            return unsafe { orig_a(name, access, share, security, disposition, flags, template) };
        };
        if is_read_only_open(access, disposition, flags)
            && let Some(raw) = ansi_path(name)
            && let Some(target) = redirect_file(&raw, "CreateFileA")
        {
            let orig_w: CreateFileWFn = unsafe { original(&ORIG.create_file_w) };
            let target_w = win::wide(&target);
            let handle = unsafe { orig_w(target_w.as_ptr(), access, share, security, disposition, flags, template) };
            if is_valid_handle(handle) {
                return handle;
            }
            log::write(&format!("fallback: CreateFileA {target} failed; using original path"));
        }
        unsafe { orig_a(name, access, share, security, disposition, flags, template) }
    }

    unsafe extern "system" fn hook_create_file2(
        name: *const u16,
        access: u32,
        share: u32,
        disposition: u32,
        params: *const c_void,
    ) -> Handle {
        let orig: CreateFile2Fn = unsafe { original(&ORIG.create_file2) };
        let Some(_guard) = enter_hook() else {
            return unsafe { orig(name, access, share, disposition, params) };
        };
        let flags = if params.is_null() {
            0
        } else {
            // CREATEFILE2_EXTENDED_PARAMETERS: dwSize, dwFileAttributes,
            // dwFileFlags (FILE_FLAG_*), then the security flags.
            unsafe { *(params as *const u32).add(2) }
        };
        if is_read_only_open(access, disposition, flags)
            && let Some(raw) = unsafe { win::read_wide(name) }
            && let Some(target) = redirect_file(&raw, "CreateFile2")
        {
            let target_w = win::wide(&target);
            let handle = unsafe { orig(target_w.as_ptr(), access, share, disposition, params) };
            if is_valid_handle(handle) {
                return handle;
            }
            log::write(&format!("fallback: CreateFile2 {target} failed; using original path"));
        }
        unsafe { orig(name, access, share, disposition, params) }
    }

    unsafe extern "system" fn hook_nt_create_file(
        file_handle: *mut Handle,
        desired_access: u32,
        object_attributes: *mut ObjectAttributes,
        io_status_block: *mut c_void,
        allocation_size: *const i64,
        file_attributes: u32,
        share_access: u32,
        create_disposition: u32,
        create_options: u32,
        ea_buffer: *const c_void,
        ea_length: u32,
    ) -> i32 {
        let orig: NtCreateFileFn = unsafe { original(&ORIG.nt_create_file) };
        let Some(_guard) = enter_hook() else {
            return unsafe {
                orig(
                    file_handle,
                    desired_access,
                    object_attributes,
                    io_status_block,
                    allocation_size,
                    file_attributes,
                    share_access,
                    create_disposition,
                    create_options,
                    ea_buffer,
                    ea_length,
                )
            };
        };
        let redirectable = desired_access & WRITE_BITS == 0
            && create_disposition == FILE_OPEN
            && create_options & FILE_DELETE_ON_CLOSE == 0
            && !object_attributes.is_null();
        if redirectable {
            // SAFETY: ObjectAttributes is a valid pointer from the caller.
            let attrs = unsafe { &mut *object_attributes };
            if attrs.root_directory.is_null() && !attrs.object_name.is_null() {
                // SAFETY: the UNICODE_STRING points at the caller's path.
                let name = unsafe { &mut *attrs.object_name };
                if name.buffer.is_null() || name.length % 2 != 0 {
                    return unsafe {
                        orig(
                            file_handle,
                            desired_access,
                            object_attributes,
                            io_status_block,
                            allocation_size,
                            file_attributes,
                            share_access,
                            create_disposition,
                            create_options,
                            ea_buffer,
                            ea_length,
                        )
                    };
                }
                // SAFETY: Length is the byte count of a UTF-16 path.
                let raw_slice = unsafe { std::slice::from_raw_parts(name.buffer, usize::from(name.length / 2)) };
                if let Ok(raw) = String::from_utf16(raw_slice)
                    && let Some(dos) = nt_to_dos(&raw)
                    && let Some(target) = redirect_file(&dos, "NtCreateFile")
                {
                    let nt = format!(r"\??\{target}");
                    let mut buffer: Vec<u16> = nt.encode_utf16().chain(std::iter::once(0)).collect();
                    let saved = *name;
                    let byte_len = (buffer.len().saturating_sub(1) * 2) as u16;
                    name.length = byte_len;
                    name.maximum_length = byte_len + 2;
                    name.buffer = buffer.as_mut_ptr();
                    let status = unsafe {
                        orig(
                            file_handle,
                            desired_access,
                            object_attributes,
                            io_status_block,
                            allocation_size,
                            file_attributes,
                            share_access,
                            create_disposition,
                            create_options,
                            ea_buffer,
                            ea_length,
                        )
                    };
                    // SAFETY: restore the caller's structure before returning.
                    unsafe { *name = saved };
                    if status >= 0 {
                        return status;
                    }
                    log::write(&format!("fallback: NtCreateFile {target} failed (status {status:#x}); using original path"));
                    let _ = buffer;
                    return unsafe {
                        orig(
                            file_handle,
                            desired_access,
                            object_attributes,
                            io_status_block,
                            allocation_size,
                            file_attributes,
                            share_access,
                            create_disposition,
                            create_options,
                            ea_buffer,
                            ea_length,
                        )
                    };
                }
            }
        }
        unsafe {
            orig(
                file_handle,
                desired_access,
                object_attributes,
                io_status_block,
                allocation_size,
                file_attributes,
                share_access,
                create_disposition,
                create_options,
                ea_buffer,
                ea_length,
            )
        }
    }

    unsafe extern "system" fn hook_get_attr_w(name: *const u16) -> u32 {
        let orig: GetAttrWFn = unsafe { original(&ORIG.get_attr_w) };
        let Some(_guard) = enter_hook() else {
            return unsafe { orig(name) };
        };
        if let Some(raw) = unsafe { win::read_wide(name) }
            && let Some(target) = redirect_existing(&raw, "GetFileAttributesW")
        {
            let target_w = win::wide(&target);
            return unsafe { orig(target_w.as_ptr()) };
        }
        unsafe { orig(name) }
    }

    unsafe extern "system" fn hook_get_attr_a(name: *const u8) -> u32 {
        let orig_a: GetAttrAFn = unsafe { original(&ORIG.get_attr_a) };
        let Some(_guard) = enter_hook() else {
            return unsafe { orig_a(name) };
        };
        if let Some(raw) = ansi_path(name)
            && let Some(target) = redirect_existing(&raw, "GetFileAttributesA")
        {
            let orig_w: GetAttrWFn = unsafe { original(&ORIG.get_attr_w) };
            let target_w = win::wide(&target);
            return unsafe { orig_w(target_w.as_ptr()) };
        }
        unsafe { orig_a(name) }
    }

    unsafe extern "system" fn hook_get_attr_ex_w(name: *const u16, level: i32, info: *mut c_void) -> i32 {
        let orig: GetAttrExWFn = unsafe { original(&ORIG.get_attr_ex_w) };
        let Some(_guard) = enter_hook() else {
            return unsafe { orig(name, level, info) };
        };
        if let Some(raw) = unsafe { win::read_wide(name) }
            && let Some(target) = redirect_existing(&raw, "GetFileAttributesExW")
        {
            let target_w = win::wide(&target);
            return unsafe { orig(target_w.as_ptr(), level, info) };
        }
        unsafe { orig(name, level, info) }
    }

    unsafe extern "system" fn hook_get_attr_ex_a(name: *const u8, level: i32, info: *mut c_void) -> i32 {
        let orig_a: GetAttrExAFn = unsafe { original(&ORIG.get_attr_ex_a) };
        let Some(_guard) = enter_hook() else {
            return unsafe { orig_a(name, level, info) };
        };
        if let Some(raw) = ansi_path(name)
            && let Some(target) = redirect_existing(&raw, "GetFileAttributesExA")
        {
            let orig_w: GetAttrExWFn = unsafe { original(&ORIG.get_attr_ex_w) };
            let target_w = win::wide(&target);
            return unsafe { orig_w(target_w.as_ptr(), level, info) };
        }
        unsafe { orig_a(name, level, info) }
    }

    unsafe extern "system" fn hook_find_first_w(name: *const u16, data: *mut c_void) -> Handle {
        let orig: FindFirstWFn = unsafe { original(&ORIG.find_first_w) };
        let Some(_guard) = enter_hook() else {
            return unsafe { orig(name, data) };
        };
        if let Some(raw) = unsafe { win::read_wide(name) }
            && let Some(target) = redirect_find(&raw, "FindFirstFileW")
        {
            let target_w = win::wide(&target);
            return unsafe { orig(target_w.as_ptr(), data) };
        }
        unsafe { orig(name, data) }
    }

    unsafe extern "system" fn hook_find_first_ex_w(
        name: *const u16,
        level: i32,
        data: *mut c_void,
        search: i32,
        filter: *mut c_void,
        flags: u32,
    ) -> Handle {
        let orig: FindFirstExWFn = unsafe { original(&ORIG.find_first_ex_w) };
        let Some(_guard) = enter_hook() else {
            return unsafe { orig(name, level, data, search, filter, flags) };
        };
        if let Some(raw) = unsafe { win::read_wide(name) }
            && let Some(target) = redirect_find(&raw, "FindFirstFileExW")
        {
            let target_w = win::wide(&target);
            return unsafe { orig(target_w.as_ptr(), level, data, search, filter, flags) };
        }
        unsafe { orig(name, level, data, search, filter, flags) }
    }

    /// Installs all host hooks. Returns one `(api, result)` line each.
    pub fn install_hooks() -> Vec<(String, String)> {
        let mut results = Vec::new();
        let mut install = |api: &str,
                           dll: &str,
                           symbol: &str,
                           replacement: usize,
                           slot: &AtomicUsize,
                           results: &mut Vec<(String, String)>| {
            let Some(target) = win::symbol_in(dll, Some("kernel32.dll"), symbol) else {
                results.push((api.to_owned(), "symbol not found".to_owned()));
                return;
            };
            match crate::mods::hook::detour(target, replacement) {
                Ok(detour) => {
                    slot.store(detour.trampoline(), Ordering::Release);
                    results.push((api.to_owned(), "hook installed".to_owned()));
                }
                Err(e) => results.push((api.to_owned(), format!("hook failed: {e}"))),
            }
        };

        install(
            "CreateFileW",
            "kernelbase.dll",
            "CreateFileW",
            hook_create_file_w as usize,
            &ORIG.create_file_w,
            &mut results,
        );
        install(
            "CreateFileA",
            "kernelbase.dll",
            "CreateFileA",
            hook_create_file_a as usize,
            &ORIG.create_file_a,
            &mut results,
        );
        install(
            "CreateFile2",
            "kernelbase.dll",
            "CreateFile2",
            hook_create_file2 as usize,
            &ORIG.create_file2,
            &mut results,
        );
        // NtCreateFile is in ntdll, not kernelbase.
        install(
            "NtCreateFile",
            "ntdll.dll",
            "NtCreateFile",
            hook_nt_create_file as usize,
            &ORIG.nt_create_file,
            &mut results,
        );
        install(
            "GetFileAttributesW",
            "kernelbase.dll",
            "GetFileAttributesW",
            hook_get_attr_w as usize,
            &ORIG.get_attr_w,
            &mut results,
        );
        install(
            "GetFileAttributesA",
            "kernelbase.dll",
            "GetFileAttributesA",
            hook_get_attr_a as usize,
            &ORIG.get_attr_a,
            &mut results,
        );
        install(
            "GetFileAttributesExW",
            "kernelbase.dll",
            "GetFileAttributesExW",
            hook_get_attr_ex_w as usize,
            &ORIG.get_attr_ex_w,
            &mut results,
        );
        install(
            "GetFileAttributesExA",
            "kernelbase.dll",
            "GetFileAttributesExA",
            hook_get_attr_ex_a as usize,
            &ORIG.get_attr_ex_a,
            &mut results,
        );
        install(
            "FindFirstFileW",
            "kernelbase.dll",
            "FindFirstFileW",
            hook_find_first_w as usize,
            &ORIG.find_first_w,
            &mut results,
        );
        install(
            "FindFirstFileExW",
            "kernelbase.dll",
            "FindFirstFileExW",
            hook_find_first_ex_w as usize,
            &ORIG.find_first_ex_w,
            &mut results,
        );
        results
    }
}

#[cfg(not(windows))]
fn device_map() -> Vec<(String, String)> {
    Vec::new()
}

#[cfg(windows)]
fn device_map() -> Vec<(String, String)> {
    use windows_sys::Win32::Storage::FileSystem::QueryDosDeviceW;
    let mut map = Vec::new();
    for letter in b'A'..=b'Z' {
        let drive = format!("{}:", letter as char);
        let drive_w = win::wide(&drive);
        let mut buffer = vec![0u16; 1024];
        // SAFETY: our buffer and its length.
        let len = unsafe { QueryDosDeviceW(drive_w.as_ptr(), buffer.as_mut_ptr(), buffer.len() as u32) };
        if len == 0 {
            continue;
        }
        let device = String::from_utf16_lossy(&buffer[..len as usize]);
        if device.starts_with(r"\Device\") {
            map.push((device, drive));
        }
    }
    map
}

/// Installs the VFS overlay hooks for `cfg`. `trace` enables the Phase 0
/// request trace. Returns `(api, result)` log lines; never fails startup.
pub fn install(cfg: OverlayConfig, trace: bool) -> Vec<(String, String)> {
    #[cfg(windows)]
    {
        let state = VfsState {
            cfg,
            trace,
            seen: Mutex::new(HashSet::new()),
            gen_lock: Mutex::new(()),
            generated_done: AtomicBool::new(false),
            missing_dirs: Mutex::new(HashSet::new()),
            device_map: device_map(),
        };
        let _ = STATE.set(state);
        imp::install_hooks()
    }
    #[cfg(not(windows))]
    {
        let _ = (cfg, trace);
        vec![("vfs".to_owned(), "not Windows".to_owned())]
    }
}

/// Test helpers for the pure pieces of this module (unit tests on Windows
/// and Linux).
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_open_existing_without_write_bits_is_redirected() {
        assert!(is_read_only_open(0x8000_0000, OPEN_EXISTING, 0));
        assert!(is_read_only_open(0, OPEN_EXISTING, 0));
        assert!(!is_read_only_open(0x4000_0000, OPEN_EXISTING, 0));
        assert!(!is_read_only_open(0x2, OPEN_EXISTING, 0));
        assert!(!is_read_only_open(0x1_0000, OPEN_EXISTING, 0));
        assert!(!is_read_only_open(0x8000_0000, 2, 0), "CREATE_ALWAYS");
        assert!(!is_read_only_open(0x8000_0000, OPEN_EXISTING, FILE_FLAG_DELETE_ON_CLOSE));
    }

    #[test]
    fn nt_prefix_and_unknown_device_are_handled() {
        assert_eq!(nt_to_dos(r"\??\C:\AURA\mods\x.rpf").as_deref(), Some(r"C:\AURA\mods\x.rpf"));
        assert_eq!(nt_to_dos(r"\??\G:\data\x.rpf").as_deref(), Some(r"G:\data\x.rpf"));
        assert_eq!(nt_to_dos(r"\SystemRoot\x"), None);
        assert_eq!(nt_to_dos(r"\Device\HarddiskVolume999\x"), None);
    }

    #[test]
    fn host_path_adds_long_prefix_only_when_needed() {
        assert_eq!(host_path(r"C:\short\x"), std::path::PathBuf::from(r"C:\short\x"));
        let long = format!(r"C:\{}", "a".repeat(300));
        assert!(host_path(&long).to_string_lossy().starts_with(r"\\?\"));
        assert_eq!(host_path(r"\\?\C:\already").to_string_lossy(), r"\\?\C:\already");
    }
}
