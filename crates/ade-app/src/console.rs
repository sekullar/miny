//! Miny is a GUI program (no console window of its own). Command-line modes such as `--version` or
//! the `--measure-*` developer tools still need to print, so when arguments are given the process
//! attaches to the console it was started from (if any) and points stdout / stderr at it.

/// Attach to the parent console and redirect the standard handles to it. Does nothing when the
/// process has no parent console (for example when started from Explorer or Sentinel Hub) or when
/// output is already redirected to a file or pipe.
pub fn attach_parent_console() {
    #[cfg(windows)]
    {
        use core::ffi::c_void;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn AttachConsole(process_id: u32) -> i32;
            fn GetStdHandle(which: u32) -> *mut c_void;
            fn SetStdHandle(which: u32, handle: *mut c_void) -> i32;
            fn CreateFileW(
                name: *const u16,
                access: u32,
                share: u32,
                security: *mut c_void,
                disposition: u32,
                flags: u32,
                template: *mut c_void,
            ) -> *mut c_void;
        }
        const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
        const STD_OUTPUT_HANDLE: u32 = -11_i32 as u32;
        const STD_ERROR_HANDLE: u32 = -12_i32 as u32;
        const GENERIC_WRITE: u32 = 0x4000_0000;
        const FILE_SHARE_WRITE: u32 = 2;
        const OPEN_EXISTING: u32 = 3;
        let invalid = usize::MAX as *mut c_void;
        // SAFETY: plain Win32 calls with valid arguments; the NUL-terminated UTF-16 name outlives
        // the CreateFileW call, and every returned handle is checked before use.
        unsafe {
            // Already redirected (pipe / file): keep it.
            let out = GetStdHandle(STD_OUTPUT_HANDLE);
            if !out.is_null() && out != invalid {
                return;
            }
            if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
                return;
            }
            let name: Vec<u16> = "CONOUT$".encode_utf16().chain(std::iter::once(0)).collect();
            let con = CreateFileW(
                name.as_ptr(),
                GENERIC_WRITE,
                FILE_SHARE_WRITE,
                core::ptr::null_mut(),
                OPEN_EXISTING,
                0,
                core::ptr::null_mut(),
            );
            if con.is_null() || con == invalid {
                return;
            }
            SetStdHandle(STD_OUTPUT_HANDLE, con);
            SetStdHandle(STD_ERROR_HANDLE, con);
        }
    }
}
