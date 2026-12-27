//! Small Windows helpers shared by the mod loader's hook modules.

use std::ffi::c_void;

/// NUL-terminated UTF-16 form of `s`.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// NUL-terminated UTF-16 form of a path.
pub fn wide_path(path: &std::path::Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
}

/// Reads a NUL-terminated wide string from `ptr`; `None` if null or invalid.
///
/// # Safety
/// `ptr` must be null or point at a NUL-terminated UTF-16 string that stays
/// valid for the duration of the call.
pub unsafe fn read_wide(ptr: *const u16) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: the caller guarantees a NUL-terminated string.
    let slice = unsafe {
        let len = (0..).take_while(|&i| *ptr.add(i) != 0).count();
        std::slice::from_raw_parts(ptr, len)
    };
    String::from_utf16(slice).ok()
}

/// Copies a NUL-terminated wide string into `buffer` (as Windows does for
/// `GetModuleFileNameW`): returns the characters copied without the NUL, or
/// `size` when the path did not fit (buffer then holds a truncated string).
pub fn copy_wide_path(path: &[u16], buffer: *mut u16, size: u32) -> u32 {
    if buffer.is_null() || size == 0 {
        return 0;
    }
    let size = size as usize;
    let take = path.len().min(size - 1);
    // SAFETY: caller gives a buffer of `size` UTF-16 units.
    unsafe {
        std::ptr::copy_nonoverlapping(path.as_ptr(), buffer, take);
        *buffer.add(take) = 0;
    }
    if path.len() >= size {
        #[cfg(windows)]
        // SAFETY: setting the thread's last error.
        unsafe {
            windows_sys::Win32::Foundation::SetLastError(windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER)
        };
        size as u32
    } else {
        take as u32
    }
}

/// The ANSI twin of [`copy_wide_path`], for `GetModuleFileNameA`.
pub fn copy_ansi_path(path: &[u8], buffer: *mut u8, size: u32) -> u32 {
    if buffer.is_null() || size == 0 {
        return 0;
    }
    let size = size as usize;
    let take = path.len().min(size - 1);
    // SAFETY: caller gives a buffer of `size` bytes.
    unsafe {
        std::ptr::copy_nonoverlapping(path.as_ptr(), buffer, take);
        *buffer.add(take) = 0;
    }
    if path.len() >= size {
        #[cfg(windows)]
        // SAFETY: setting the thread's last error.
        unsafe {
            windows_sys::Win32::Foundation::SetLastError(windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER)
        };
        size as u32
    } else {
        take as u32
    }
}

/// Resolves `symbol` in `dll` (e.g. `kernelbase.dll`), falling back to
/// `fallback` (e.g. `kernel32.dll`).
#[cfg(windows)]
pub fn symbol_in(dll: &str, fallback: Option<&str>, symbol: &str) -> Option<usize> {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
    let find = |name: &str| -> Option<usize> {
        let module_name = wide(name);
        // SAFETY: a NUL-terminated module name.
        let mut module = unsafe { GetModuleHandleW(module_name.as_ptr()) };
        if module.is_null() {
            // SAFETY: loading a system DLL by name; fine before hooks run.
            module = unsafe { LoadLibraryW(module_name.as_ptr()) };
        }
        if module.is_null() {
            return None;
        }
        let ok = std::ffi::CString::new(symbol).ok()?;
        // SAFETY: a NUL-terminated export name and a live module handle.
        let addr = unsafe { GetProcAddress(module, ok.as_ptr().cast()) };
        let addr = addr?;
        // Function pointer as usize for the detour table.
        Some(addr as usize)
    };
    find(dll).or_else(|| fallback.and_then(find))
}

/// The base address of `dll` if it is loaded (used to check whether a proxy
/// DLL is already in the process).
#[cfg(windows)]
pub fn module_loaded(dll: &str) -> bool {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    let name = wide(dll);
    // SAFETY: a NUL-terminated module name.
    !unsafe { GetModuleHandleW(name.as_ptr()) }.is_null()
}

/// Loads a DLL by full path. Returns the base or the Windows error.
#[cfg(windows)]
pub fn load_library(path: &std::path::Path) -> Result<usize, u32> {
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::System::LibraryLoader::LoadLibraryW;
    let name = wide_path(path);
    // SAFETY: NUL-terminated UTF-16 path.
    let handle = unsafe { LoadLibraryW(name.as_ptr()) };
    if handle.is_null() {
        // SAFETY: reading the calling thread's last error.
        Err(unsafe { GetLastError() })
    } else {
        Ok(handle as usize)
    }
}

/// NULL handle type alias for signatures.
pub type Handle = *mut c_void;
