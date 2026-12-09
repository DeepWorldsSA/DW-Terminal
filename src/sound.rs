//! The "task finished" chime: the WAV chosen in the settings, else %APPDATA%\DWTerminal\done.wav,
//! else assets/done.wav embedded at build time, else the system notification sound.

use std::path::Path;

#[cfg(done_sound)]
static DONE: &[u8] = include_bytes!("../assets/done.wav");

/// Plays the chime without blocking; a new call cuts the previous one.
#[cfg(windows)]
pub fn play_done(chosen: Option<&Path>) {
    use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_NODEFAULT};
    // A user file survives updates, which replace the exe.
    let user = crate::config::data_dir().map(|d| d.join("done.wav"));
    if let Some(file) = chosen.map(Path::to_path_buf).filter(|f| f.is_file()).or(user.filter(|f| f.is_file())) {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Media::Audio::SND_FILENAME;
        let path: Vec<u16> = file.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        // SAFETY: PlaySoundW copies the file name before it returns.
        unsafe {
            PlaySoundW(path.as_ptr(), std::ptr::null_mut(), SND_FILENAME | SND_ASYNC | SND_NODEFAULT);
        }
        return;
    }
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

/// Plays the chime without blocking; a new call cuts the previous one.
#[cfg(target_os = "macos")]
pub fn play_done(chosen: Option<&Path>) {
    use std::process::{Child, Command, Stdio};
    use std::sync::Mutex;
    static PLAYING: Mutex<Option<Child>> = Mutex::new(None);
    let user = crate::config::data_dir().map(|d| d.join("done.wav"));
    let file = chosen.map(Path::to_path_buf).filter(|f| f.is_file()).or(user.filter(|f| f.is_file()));
    #[cfg(done_sound)]
    let file = file.or_else(|| {
        // afplay reads files only: the embedded chime goes to the temp folder once.
        let tmp = std::env::temp_dir().join("dwterminal-done.wav");
        (tmp.is_file() || std::fs::write(&tmp, DONE).is_ok()).then_some(tmp)
    });
    let file = file.unwrap_or_else(|| "/System/Library/Sounds/Glass.aiff".into());
    let mut playing = PLAYING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(mut old) = playing.take() {
        let _ = old.kill();
        let _ = old.wait();
    }
    *playing = Command::new("/usr/bin/afplay").arg(file).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().ok();
}
