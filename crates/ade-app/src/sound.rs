//! Short "session finished" notification sound (Windows system sound, no extra dependencies).

/// Play the Windows notification sound asynchronously. No-op on other platforms or when the
/// user's sound scheme has no such sound.
pub fn play_finished() {
    #[cfg(windows)]
    {
        #[link(name = "winmm")]
        unsafe extern "system" {
            fn PlaySoundW(name: *const u16, module: *mut core::ffi::c_void, flags: u32) -> i32;
        }
        const SND_ASYNC: u32 = 0x0001;
        const SND_NODEFAULT: u32 = 0x0002;
        const SND_ALIAS: u32 = 0x0001_0000;
        for alias in ["Notification.Default", "SystemAsterisk"] {
            let wide: Vec<u16> = alias.encode_utf16().chain(std::iter::once(0)).collect();
            // SAFETY: `wide` is a NUL-terminated UTF-16 string that outlives the call; the module
            // handle may be null for alias playback.
            let ok = unsafe {
                PlaySoundW(
                    wide.as_ptr(),
                    core::ptr::null_mut(),
                    SND_ALIAS | SND_ASYNC | SND_NODEFAULT,
                )
            };
            if ok != 0 {
                break;
            }
        }
    }
}
