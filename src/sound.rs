//! The "task finished" chime: assets/done.wav embedded at build time, else the Windows notification sound.

#[cfg(done_sound)]
static DONE: &[u8] = include_bytes!("../assets/done.wav");

/// Plays the chime without blocking; a new call cuts the previous one.
pub fn play_done() {
    use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_NODEFAULT};
    #[cfg(done_sound)]
    // SAFETY: the WAV data is static, so it outlives the asynchronous playback.
    unsafe {
        use windows_sys::Win32::Media::Audio::SND_MEMORY;
        PlaySoundW(DONE.as_ptr().cast(), std::ptr::null_mut(), SND_MEMORY | SND_ASYNC | SND_NODEFAULT);
    }
    #[cfg(not(done_sound))]
    // SAFETY: the alias is a static, null-terminated wide string.
    unsafe {
        use windows_sys::Win32::Media::Audio::SND_ALIAS;
        PlaySoundW(windows_sys::w!("Notification.Default"), std::ptr::null_mut(), SND_ALIAS | SND_ASYNC | SND_NODEFAULT);
    }
}
