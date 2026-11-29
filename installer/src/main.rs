// DW Terminal setup: installs for the current user, no admin rights.
// "setup.exe [/S]" installs; "uninstall.exe --uninstall [/S]" removes. /S = no dialogs.
#![windows_subsystem = "windows"]

use std::path::{Path, PathBuf};

use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, IPersistFile};
use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_Programs, IShellLinkW, KF_FLAG_DEFAULT, SHGetKnownFolderPath, ShellLink};
use windows::core::{GUID, HSTRING, Interface};
use windows_sys::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW};
use windows_sys::Win32::UI::WindowsAndMessaging::{IDOK, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_OKCANCEL, MessageBoxW};

static APP: &[u8] = include_bytes!(env!("DW_TERMINAL_EXE"));
const VERSION: &str = env!("DW_TERMINAL_VERSION");
const NAME: &str = "DW Terminal";
const EXE: &str = "dw-terminal.exe";
const UNINSTALL_EXE: &str = "uninstall.exe";
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\DWTerminal";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let silent = args.iter().any(|a| a.eq_ignore_ascii_case("/S"));
    let uninstall = args.iter().any(|a| a == "--uninstall");
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let result = if uninstall { remove(silent) } else { install(silent) };
    if let Err(e) = result {
        if !silent {
            message(&e, MB_OK | MB_ICONERROR);
        }
        std::process::exit(1);
    }
}

fn install_dir() -> Result<PathBuf, String> {
    let local = std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA is not set")?;
    Ok(PathBuf::from(local).join("Programs").join(NAME))
}

fn install(silent: bool) -> Result<(), String> {
    let dir = install_dir()?;
    if !silent {
        let text = format!(
            "Install {NAME} {VERSION} for your user account?\n\nFolder: {}\nShortcuts: Start menu and desktop.\n\nNo administrator rights are needed.",
            dir.display()
        );
        if message(&text, MB_OKCANCEL | MB_ICONQUESTION) != IDOK {
            return Ok(());
        }
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("Cannot create {}: {e}", dir.display()))?;
    // Remove the copies set aside by an earlier update; a running one stays until the next update.
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for e in entries.flatten() {
            if e.file_name().to_string_lossy().starts_with("dw-terminal.old-") {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    let exe = dir.join(EXE);
    // A running DW Terminal locks its exe, but Windows lets us rename it.
    if exe.exists() && std::fs::remove_file(&exe).is_err() {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        std::fs::rename(&exe, dir.join(format!("dw-terminal.old-{stamp}.exe")))
            .map_err(|e| format!("Cannot replace {}: {e}", exe.display()))?;
    }
    std::fs::write(&exe, APP).map_err(|e| format!("Cannot write {}: {e}", exe.display()))?;
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let uninstaller = dir.join(UNINSTALL_EXE);
    if !same_file(&me, &uninstaller) {
        std::fs::copy(&me, &uninstaller).map_err(|e| format!("Cannot write {}: {e}", uninstaller.display()))?;
    }

    // Sessions open in the folder the app starts in: the user profile, not the program folder.
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_else(|| dir.clone());
    for folder in [&FOLDERID_Programs, &FOLDERID_Desktop] {
        let link = known_folder(folder)?.join(format!("{NAME}.lnk"));
        shortcut(&link, &exe, &home).map_err(|e| format!("Cannot create {}: {e}", link.display()))?;
    }

    let size_kb = (APP.len() as u64 + std::fs::metadata(&uninstaller).map_or(0, |m| m.len())) / 1024;
    let quoted = format!("\"{}\"", uninstaller.display());
    register(&[
        ("DisplayName", Value::Str(NAME.to_string())),
        ("DisplayVersion", Value::Str(VERSION.to_string())),
        ("Publisher", Value::Str("DeepWorlds SA".to_string())),
        ("DisplayIcon", Value::Str(exe.display().to_string())),
        ("InstallLocation", Value::Str(dir.display().to_string())),
        ("URLInfoAbout", Value::Str("https://github.com/DeepWorldsSA/DW-Terminal".to_string())),
        ("UninstallString", Value::Str(format!("{quoted} --uninstall"))),
        ("QuietUninstallString", Value::Str(format!("{quoted} --uninstall /S"))),
        ("NoModify", Value::Dword(1)),
        ("NoRepair", Value::Dword(1)),
        ("EstimatedSize", Value::Dword(size_kb as u32)),
    ])?;

    if !silent {
        let _ = std::process::Command::new(&exe).current_dir(&home).spawn();
    }
    Ok(())
}

fn remove(silent: bool) -> Result<(), String> {
    let dir = install_dir()?;
    if !silent {
        let text = format!("Remove {NAME}?\n\nYour settings and sessions stay in %APPDATA%\\DWTerminal.");
        if message(&text, MB_OKCANCEL | MB_ICONQUESTION) != IDOK {
            return Ok(());
        }
    }
    let exe = dir.join(EXE);
    if exe.exists() && std::fs::remove_file(&exe).is_err() {
        return Err(format!("{NAME} is running. Close it, then try again."));
    }
    for folder in [&FOLDERID_Programs, &FOLDERID_Desktop] {
        if let Ok(f) = known_folder(folder) {
            let _ = std::fs::remove_file(f.join(format!("{NAME}.lnk")));
        }
    }
    let key = wide(UNINSTALL_KEY);
    unsafe {
        RegDeleteTreeW(HKEY_CURRENT_USER, key.as_ptr());
    }
    // This uninstaller runs from the folder: a detached shell deletes it after we exit.
    let temp = std::env::temp_dir();
    let script = format!("ping 127.0.0.1 -n 3 >nul & rmdir /s /q \"{}\"", dir.display());
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("cmd")
        .arg("/c")
        .raw_arg(&script)
        .current_dir(&temp)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
    if !silent {
        message(&format!("{NAME} was removed."), MB_OK | MB_ICONINFORMATION);
    }
    Ok(())
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn known_folder(id: &GUID) -> Result<PathBuf, String> {
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).map_err(|e| e.to_string())?;
        let path = p.to_string().map_err(|e| e.to_string());
        CoTaskMemFree(Some(p.0 as *const _));
        path.map(PathBuf::from)
    }
}

fn shortcut(link: &Path, target: &Path, work_dir: &Path) -> windows::core::Result<()> {
    unsafe {
        let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        l.SetPath(&HSTRING::from(target.as_os_str()))?;
        l.SetWorkingDirectory(&HSTRING::from(work_dir.as_os_str()))?;
        l.SetDescription(&HSTRING::from("A fast, zen terminal for Claude Code"))?;
        l.SetIconLocation(&HSTRING::from(target.as_os_str()), 0)?;
        l.cast::<IPersistFile>()?.Save(&HSTRING::from(link.as_os_str()), true)
    }
}

enum Value {
    Str(String),
    Dword(u32),
}

fn register(values: &[(&str, Value)]) -> Result<(), String> {
    let key = wide(UNINSTALL_KEY);
    let mut h: HKEY = std::ptr::null_mut();
    unsafe {
        let err = RegCreateKeyExW(HKEY_CURRENT_USER, key.as_ptr(), 0, std::ptr::null(), REG_OPTION_NON_VOLATILE, KEY_WRITE, std::ptr::null(), &mut h, std::ptr::null_mut());
        if err != 0 {
            return Err(format!("Cannot register the uninstaller (error {err})."));
        }
        for (name, value) in values {
            let n = wide(name);
            match value {
                Value::Str(s) => {
                    let w = wide(s);
                    RegSetValueExW(h, n.as_ptr(), 0, REG_SZ, w.as_ptr().cast(), (w.len() * 2) as u32);
                }
                Value::Dword(d) => {
                    RegSetValueExW(h, n.as_ptr(), 0, REG_DWORD, (d as *const u32).cast(), 4);
                }
            }
        }
        RegCloseKey(h);
    }
    Ok(())
}

fn message(text: &str, flags: u32) -> i32 {
    let (t, c) = (wide(text), wide(&format!("{NAME} Setup")));
    unsafe { MessageBoxW(std::ptr::null_mut(), t.as_ptr(), c.as_ptr(), flags) }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
