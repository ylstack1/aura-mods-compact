//! Inline x64 detours for host Windows API functions.
//!
//! Uses `iced-x86` (already a workspace dependency) to copy whole
//! instructions into an executable trampoline and writes a 14-byte absolute
//! jump at the target. No registers or flags are changed by the patch, so
//! the prologue bytes of a Windows API function can be replaced safely.
//! Anything unexpected fails the hook (the caller logs it and continues
//! without that feature).

/// The trampoline to call for the original function.
#[derive(Debug, Clone, Copy)]
pub struct Detour {
    trampoline: usize,
}

impl Detour {
    /// Address of the copied prologue + jump back, callable with the
    /// original function's signature.
    pub fn trampoline(self) -> usize {
        self.trampoline
    }
}

#[cfg(not(windows))]
pub fn detour(_target: usize, _replacement: usize) -> Result<Detour, String> {
    Err("not Windows".to_owned())
}

#[cfg(windows)]
pub fn detour(target: usize, replacement: usize) -> Result<Detour, String> {
    use iced_x86::{BlockEncoder, BlockEncoderOptions, Code, Decoder, DecoderOptions, Instruction, InstructionBlock};
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    const PATCH_LEN: usize = 14;
    if target == 0 || replacement == 0 {
        return Err("null address".to_owned());
    }

    // Follow a `jmp rel32` / `jmp qword ptr [rip+rel]` thunk at the start to
    // the real function body (up to 4 hops).
    let mut code = target;
    for _ in 0..4 {
        // SAFETY: reading the first bytes of a mapped code page.
        let b = unsafe { std::slice::from_raw_parts(code as *const u8, 16) };
        if b[0] == 0xE9 {
            let rel = i32::from_le_bytes([b[1], b[2], b[3], b[4]]);
            code = (code as isize + 5 + rel as isize) as usize;
            continue;
        }
        if b[0] == 0xFF && b[1] == 0x25 {
            let rel = i32::from_le_bytes([b[2], b[3], b[4], b[5]]);
            let slot = (code as isize + 6 + rel as isize) as usize;
            // SAFETY: a pointer stored in the import thunk's data slot.
            let next = unsafe { *(slot as *const usize) };
            if next != 0 {
                code = next;
                continue;
            }
        }
        break;
    }

    // SAFETY: reading a reasonable window of the function's code bytes.
    let bytes = unsafe { std::slice::from_raw_parts(code as *const u8, 64) };
    let mut decoder = Decoder::with_ip(64, bytes, code as u64, DecoderOptions::NONE);
    let mut instructions: Vec<Instruction> = Vec::new();
    let mut copied = 0usize;
    while copied < PATCH_LEN {
        if !decoder.can_decode() {
            return Err("no instruction to copy".to_owned());
        }
        let instr = decoder.decode();
        if instr.code() == Code::INVALID {
            return Err("invalid instruction in prologue".to_owned());
        }
        copied += instr.len();
        instructions.push(instr);
    }

    // SAFETY: allocating our own executable page.
    let tramp = unsafe { VirtualAlloc(std::ptr::null(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) };
    if tramp.is_null() {
        return Err("VirtualAlloc failed".to_owned());
    }
    let tramp_addr = tramp as usize;
    let block = InstructionBlock::new(&instructions, tramp_addr as u64);
    let encoded = BlockEncoder::encode(64, block, BlockEncoderOptions::NONE)
        .map_err(|e| format!("cannot relocate prologue: {e}"))?;
    let mut code_bytes = encoded.code_buffer;
    // Absolute jump back to the first instruction after the patch.
    code_bytes.extend_from_slice(&[0xFF, 0x25, 0, 0, 0, 0]);
    code_bytes.extend_from_slice(&((code + copied) as u64).to_le_bytes());
    if code_bytes.len() > 4096 {
        return Err("trampoline too large".to_owned());
    }
    // SAFETY: our page is writable and executable; the vector is live.
    unsafe {
        std::ptr::copy_nonoverlapping(code_bytes.as_ptr(), tramp.cast::<u8>(), code_bytes.len());
    }

    // Absolute jump at the target: FF 25 00 00 00 00 <replacement u64>.
    let mut patch = [0u8; PATCH_LEN];
    patch[..6].copy_from_slice(&[0xFF, 0x25, 0, 0, 0, 0]);
    patch[6..].copy_from_slice(&(replacement as u64).to_le_bytes());

    let mut old_protect = 0u32;
    // SAFETY: changing protection of the target's code page.
    let ok = unsafe { VirtualProtect(code as *const _, PATCH_LEN, PAGE_EXECUTE_READWRITE, &mut old_protect) };
    if ok == 0 {
        return Err("VirtualProtect failed".to_owned());
    }
    // SAFETY: the page is writable for this copy.
    unsafe {
        std::ptr::copy_nonoverlapping(patch.as_ptr(), code as *mut u8, PATCH_LEN);
    }
    let mut ignored = 0u32;
    // SAFETY: restore protection and make the new code visible.
    unsafe {
        VirtualProtect(code as *const _, PATCH_LEN, old_protect, &mut ignored);
        FlushInstructionCache(GetCurrentProcess(), code as *const _, PATCH_LEN);
    }
    Ok(Detour {
        trampoline: tramp_addr,
    })
}
