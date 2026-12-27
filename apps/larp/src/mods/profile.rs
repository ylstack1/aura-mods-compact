//! Profile identity spoofing for `VODKA` and `LARP` (spec §4.3):
//!
//! - the PEB `Ldr` main-module entry and `ProcessParameters->ImagePathName`
//!   are permanently renamed to `<real folder>\vodka.exe` / `\larp.exe`;
//! - host `GetModuleFileNameW/A` hooks return that name for `hModule == NULL`
//!   (other modules pass through);
//! - a background poll adds ` [VODKA]` / ` [LARP]` once to the main window
//!   title.
//!
//! The title's own `GetModuleFileName(NULL)` is HLE-bound and stays the
//! title's path; only plugins, proxies and trainers in the host see the
//! spoofed name. `AURA` does nothing here.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use aura_mods::config::{Profile, Resolved};

use crate::mods::hook;

/// Full path (UTF-16, no NUL) the `GetModuleFileNameW` hook returns for
/// `hModule == NULL`.
static SPOOF_W: OnceLock<Vec<u16>> = OnceLock::new();
static SPOOF_A: OnceLock<Vec<u8>> = OnceLock::new();

static ORIG_GET_MODULE_FILE_NAME_W: AtomicUsize = AtomicUsize::new(0);
static ORIG_GET_MODULE_FILE_NAME_A: AtomicUsize = AtomicUsize::new(0);

#[cfg(windows)]
type GetModuleFileNameWFn = unsafe extern "system" fn(*mut std::ffi::c_void, *mut u16, u32) -> u32;
#[cfg(windows)]
type GetModuleFileNameAFn = unsafe extern "system" fn(*mut std::ffi::c_void, *mut u8, u32) -> u32;

#[cfg(windows)]
unsafe extern "system" fn hook_get_module_file_name_w(
    module: *mut std::ffi::c_void,
    filename: *mut u16,
    size: u32,
) -> u32 {
    if module.is_null()
        && let Some(path) = SPOOF_W.get()
    {
        return crate::mods::win::copy_wide_path(path, filename, size);
    }
    let original: GetModuleFileNameWFn =
        unsafe { std::mem::transmute(ORIG_GET_MODULE_FILE_NAME_W.load(Ordering::Acquire)) };
    // SAFETY: same signature as the Windows export.
    unsafe { original(module, filename, size) }
}

#[cfg(windows)]
unsafe extern "system" fn hook_get_module_file_name_a(
    module: *mut std::ffi::c_void,
    filename: *mut u8,
    size: u32,
) -> u32 {
    if module.is_null()
        && let Some(path) = SPOOF_A.get()
    {
        return crate::mods::win::copy_ansi_path(path, filename, size);
    }
    let original: GetModuleFileNameAFn =
        unsafe { std::mem::transmute(ORIG_GET_MODULE_FILE_NAME_A.load(Ordering::Acquire)) };
    // SAFETY: same signature as the Windows export.
    unsafe { original(module, filename, size) }
}

/// Applies the spoof for `resolved`. Returns `(name, result)` lines for the
/// log; every failure is non-fatal.
pub fn apply(resolved: &Resolved) -> Vec<(String, String)> {
    let mut results = Vec::new();
    if resolved.profile == Profile::Aura {
        return results;
    }
    let spoof_name = resolved.profile.exe_name();
    let real = std::env::current_exe().ok();
    let foo = real
        .as_ref()
        .and_then(|p| p.parent())
        .map(|dir| dir.join(spoof_name));
    let Some(spoof_path) = foo else {
        results.push(("profile".to_owned(), "current exe path unknown; spoof skipped".to_owned()));
        return results;
    };
    let spoof_wide: Vec<u16> = spoof_path.to_string_lossy().encode_utf16().collect();
    let _ = SPOOF_W.set(spoof_wide.clone());
    let ascii: Vec<u8> = spoof_path
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii() { c as u8 } else { b'?' })
        .collect();
    let _ = SPOOF_A.set(ascii);

    let rename = crate::host_name::rename_permanently(spoof_name);
    results.push((
        "peb Ldr main module".to_owned(),
        if rename {
            format!("renamed to {spoof_name}")
        } else {
            "loader entry not found".to_owned()
        },
    ));
    let image = crate::host_name::set_image_path(spoof_name);
    results.push((
        "ProcessParameters ImagePathName".to_owned(),
        if image {
            format!("set to {spoof_name}")
        } else {
            "not changed".to_owned()
        },
    ));

    #[cfg(windows)]
    {
        for (label, dll, symbol, replacement, slot) in [
            (
                "GetModuleFileNameW",
                "kernelbase.dll",
                "GetModuleFileNameW",
                hook_get_module_file_name_w as *const () as usize,
                &ORIG_GET_MODULE_FILE_NAME_W,
            ),
            (
                "GetModuleFileNameA",
                "kernelbase.dll",
                "GetModuleFileNameA",
                hook_get_module_file_name_a as *const () as usize,
                &ORIG_GET_MODULE_FILE_NAME_A,
            ),
        ] {
            let result = install_hook(dll, symbol, replacement, slot);
            results.push((label.to_owned(), result));
        }
    }

    spawn_title_tagger(resolved.profile);
    results
}

fn install_hook(dll: &str, symbol: &str, replacement: usize, slot: &AtomicUsize) -> String {
    #[cfg(windows)]
    {
        let Some(target) = crate::mods::win::symbol_in(dll, Some("kernel32.dll"), symbol) else {
            return "symbol not found".to_owned();
        };
        match hook::detour(target, replacement) {
            Ok(detour) => {
                slot.store(detour.trampoline(), Ordering::Release);
                "hook installed".to_owned()
            }
            Err(e) => format!("hook failed: {e}"),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (dll, symbol, replacement, slot);
        "not Windows".to_owned()
    }
}

/// Appends ` [VODKA]` / ` [LARP]` once to the first visible top-level window
/// of this process that has a title, polling in the background for up to
/// 60 seconds. Never touches child or hidden windows.
fn spawn_title_tagger(profile: Profile) {
    #[cfg(windows)]
    {
        let tag = format!(" [{}]", profile.as_str());
        std::thread::Builder::new()
            .name("aura-title-tag".to_owned())
            .spawn(move || {
                let pid = std::process::id();
                for _ in 0..120 {
                    if tag_window(pid, &tag) {
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(500));
                }
            })
            .ok();
    }
    #[cfg(not(windows))]
    let _ = profile;
}

#[cfg(windows)]
fn tag_window(pid: u32, tag: &str) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GW_OWNER, GetWindow, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
        SetWindowTextW,
    };
    use windows_sys::Win32::Foundation::BOOL;

    struct Search<'a> {
        pid: u32,
        tag: &'a str,
        done: bool,
    }

    unsafe extern "system" fn callback(hwnd: *mut std::ffi::c_void, lparam: isize) -> BOOL {
        // SAFETY: `lparam` is the `Search` pointer passed below.
        let search = unsafe { &mut *(lparam as *mut Search<'_>) };
        // SAFETY: window handle from EnumWindows.
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid != search.pid {
            return 1;
        }
        // SAFETY: window handle from EnumWindows.
        if unsafe { IsWindowVisible(hwnd) } == 0 || !unsafe { GetWindow(hwnd, GW_OWNER) }.is_null() {
            return 1;
        }
        // SAFETY: window handle from EnumWindows.
        if unsafe { GetWindowTextLengthW(hwnd) } == 0 {
            return 1;
        }
        let mut buffer = vec![0u16; 512];
        // SAFETY: our buffer and its length.
        let len = unsafe { GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32) };
        if len <= 0 {
            return 1;
        }
        let title = String::from_utf16_lossy(&buffer[..len as usize]);
        if title.ends_with(search.tag) {
            search.done = true;
            return 0;
        }
        let new_title = crate::mods::win::wide(&format!("{title}{}", search.tag));
        // SAFETY: NUL-terminated string and a live window handle.
        unsafe { SetWindowTextW(hwnd, new_title.as_ptr()) };
        search.done = true;
        0
    }

    let mut search = Search { pid, tag, done: false };
    // SAFETY: callback follows EnumWindows' contract and `search` lives for
    // the call.
    unsafe { EnumWindows(Some(callback), &mut search as *mut Search<'_> as isize) };
    search.done
}
