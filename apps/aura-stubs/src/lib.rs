//! Shared launcher for the three stubs: loads `aura_core.dll` from beside
//! the stub exe and calls its exported `RunAuraEngine(profile)` with a
//! NUL-terminated UTF-16 profile name.

/// Loads the engine DLL and runs the CLI with `profile` (`AURA`, `VODKA`,
/// `LARP`). The engine owns the process; this only returns on failure.
pub fn launch(profile: &str) -> ! {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::GetLastError;
        use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(e) => {
                eprintln!("AURA: cannot find the stub exe path: {e}");
                std::process::exit(1);
            }
        };
        let Some(dir) = exe.parent() else {
            eprintln!("AURA: the stub exe has no folder: {}", exe.display());
            std::process::exit(1);
        };
        let dll = dir.join("aura_core.dll");
        let dll_w: Vec<u16> = dll.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        // SAFETY: NUL-terminated UTF-16 path of the engine DLL beside the stub.
        let module = unsafe { LoadLibraryW(dll_w.as_ptr()) };
        if module.is_null() {
            // SAFETY: reading this thread's last error.
            let error = unsafe { GetLastError() };
            eprintln!(
                "AURA: cannot load {} (Windows error {error}). Keep aura_core.dll next to the stub exe.",
                dll.display()
            );
            std::process::exit(1);
        }
        let symbol = c"RunAuraEngine";
        // SAFETY: NUL-terminated export name and a live module handle.
        let Some(proc) = (unsafe { GetProcAddress(module, symbol.as_ptr().cast()) }) else {
            eprintln!("AURA: {} has no RunAuraEngine export", dll.display());
            std::process::exit(1);
        };
        type RunFn = unsafe extern "C" fn(*const u16) -> i32;
        // SAFETY: the export's C signature is `int RunAuraEngine(const wchar_t*)`.
        let run: RunFn = unsafe { std::mem::transmute::<_, RunFn>(proc) };
        let profile_w: Vec<u16> = profile.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: NUL-terminated UTF-16 profile name.
        let code = unsafe { run(profile_w.as_ptr()) };
        std::process::exit(code);
    }
    #[cfg(not(windows))]
    {
        let _ = profile;
        eprintln!("AURA stubs run on Windows only");
        std::process::exit(1);
    }
}
