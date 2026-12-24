#![cfg_attr(windows, windows_subsystem = "windows")]
#[cfg(not(windows))]
fn main() {}
#[cfg(windows)]
#[path = "../updates/signed.rs"]
#[allow(dead_code)]
mod signed;

#[cfg(windows)]
fn main() {
    if let Err(message) = bridge::run() {
        if std::env::args().any(|arg| arg == "--offline") {
            eprintln!("{message}");
            std::process::exit(1)
        }
        use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MessageBoxW};
        let text: Vec<u16> = message.encode_utf16().chain([0]).collect();
        // SAFETY: both strings are terminated and live until MessageBoxW returns.
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                text.as_ptr(),
                windows_sys::w!("Corpo Manager"),
                MB_ICONERROR,
            );
        }
        std::process::exit(1)
    }
}

#[cfg(windows)]
mod bridge {
    use super::signed::*;
    use std::{
        fs,
        path::{Path, PathBuf},
        process::Command,
        time::Duration,
    };
    use windows_sys::Win32::{
        Foundation::{CloseHandle, WAIT_OBJECT_0},
        System::Threading::{
            OpenMutexW, OpenProcess, SYNCHRONIZATION_SYNCHRONIZE, WaitForSingleObject,
        },
    };
    use winreg::{RegKey, enums::*};
    const FAILED: &str = "Migration interrompue. L’ancienne installation est conservée. Relance Corpo Manager pour réessayer.";
    const BUSY: &str =
        "Termine la capture OCR et ferme les fenêtres de Corpo Manager avant de réessayer.";
    const CLEANUP: &str = "La nouvelle version est installée. Ferme les autres fenêtres et désinstalle l’ancienne version Inno Setup depuis les paramètres Windows.";
    fn wait(pid: u32) -> bool {
        // SAFETY: handle is used for synchronization only and closed once.
        unsafe {
            let h = OpenProcess(SYNCHRONIZATION_SYNCHRONIZE, 0, pid);
            if h.is_null() {
                return std::io::Error::last_os_error().raw_os_error() == Some(87);
            }
            let done = WaitForSingleObject(h, 15000) == WAIT_OBJECT_0;
            CloseHandle(h);
            done
        }
    }
    fn capture() -> bool {
        // SAFETY: constant mutex name and valid handle lifetime.
        unsafe {
            let h = OpenMutexW(
                SYNCHRONIZATION_SYNCHRONIZE,
                0,
                windows_sys::w!("Local\\CorpoManagerMineraiOCR"),
            );
            if h.is_null() {
                return false;
            }
            CloseHandle(h);
            true
        }
    }
    fn legacy(root: &Path) -> Option<PathBuf> {
        if APP != "CorpoManager" {
            return None;
        }
        let key_path = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{34422E5F-E874-4AAA-989D-74510591CBFB}_is1";
        let k = RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey_with_flags(key_path, KEY_READ | KEY_WOW64_64KEY)
            .ok()?;
        let path: String = k.get_value("UninstallString").ok()?;
        let exe = PathBuf::from(path.trim_matches('"'));
        let dir = root.join(r"Programs\Corpo Manager");
        if exe.parent() != Some(dir.as_path())
            || !dir.join("corpo-manager.exe").is_file()
            || exe.file_name()?.to_str()? != "unins000.exe"
            || !exe.is_file()
        {
            return None;
        }
        Some(exe)
    }
    fn legacy_busy(uninstall: &Path) -> bool {
        use std::os::windows::fs::OpenOptionsExt;
        // The uninstaller must never remove resources while an old instance or
        // an RSI viewer still has the executable mapped.
        let exe = uninstall.with_file_name("corpo-manager.exe");
        fs::File::options()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(exe)
            .is_err()
    }
    fn launch_and_validate(root: &Path, c: &Catalog) -> Result<(), &'static str> {
        let current = root.join("current");
        for name in ["corpo-manager.exe", "ocr/MineraiOCR.exe"] {
            let expected = c.files.get(&format!("lib/app/{name}")).ok_or(FAILED)?;
            if &hash(fs::File::open(current.join(name)).map_err(|_| FAILED)?).map_err(|_| FAILED)?
                != expected
            {
                return Err(FAILED);
            }
        }
        if !root.join("Update.exe").is_file()
            || !current
                .join("ocr/_internal/rapidocr_onnxruntime/models")
                .is_dir()
            || !current.join("assets").is_dir()
        {
            return Err(FAILED);
        }
        let id = uuid::Uuid::new_v4();
        let marker = root.join(format!("migration-{id}"));
        let mut app = Command::new(current.join("corpo-manager.exe"))
            .arg(format!("--corpo-migration={id}"))
            .spawn()
            .map_err(|_| FAILED)?;
        for _ in 0..300 {
            std::thread::sleep(Duration::from_millis(100));
            if app.try_wait().map_err(|_| FAILED)?.is_some() {
                break;
            }
            if fs::read_to_string(&marker).as_deref().ok() == Some(VERSION) {
                let _ = fs::remove_file(marker);
                return Ok(());
            }
        }
        Err(FAILED)
    }
    pub fn run() -> Result<(), &'static str> {
        let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or(FAILED)?);
        let root = local.join(APP);
        let pid = std::env::args()
            .skip(1)
            .find_map(|s| s.strip_prefix("/CORPOUPDATEPID=")?.parse::<u32>().ok());
        if capture() || pid.is_some_and(|p| !wait(p)) {
            return Err(BUSY);
        }
        let old = legacy(&local);
        if old.as_deref().is_some_and(legacy_busy) {
            return Err(BUSY);
        }
        let tmp = tempfile::tempdir().map_err(|_| FAILED)?;
        // Air-gapped installation uses the same signed assets next to the bridge.
        let offline = std::env::args().any(|arg| arg == "--offline");
        let dir = std::env::current_exe()
            .map_err(|_| FAILED)?
            .parent()
            .ok_or(FAILED)?
            .to_owned();
        let (bytes, sig) = if offline {
            (
                fs::read(dir.join(CATALOG)).map_err(|_| FAILED)?,
                fs::read(dir.join(SIG)).map_err(|_| FAILED)?,
            )
        } else {
            metadata(VERSION).map_err(|_| FAILED)?
        };
        let c = verify(&bytes, &sig, VERSION).map_err(|_| FAILED)?;
        let setup = tmp.path().join(&c.installer);
        if offline {
            fs::copy(dir.join(&c.installer), &setup).map_err(|_| FAILED)?;
            let file = fs::File::open(&setup).map_err(|_| FAILED)?;
            if file.metadata().map_err(|_| FAILED)?.len() != c.size
                || hash(file).map_err(|_| FAILED)? != c.sha256
            {
                return Err(FAILED);
            }
        } else {
            download(VERSION, &c.installer, c.size, &c.sha256, &setup, |_| {})
                .map_err(|_| FAILED)?;
        }
        if capture() {
            return Err(BUSY);
        }
        // Never overwrite an existing Velopack install with an older bridge.
        if !root.join("current/sq.version").exists()
            && !Command::new(setup)
                .arg("--silent")
                .status()
                .is_ok_and(|s| s.success())
        {
            return Err(FAILED);
        }
        launch_and_validate(&root, &c)?;
        if let Some(uninstall) = old {
            if capture() || legacy_busy(&uninstall) {
                return Err(CLEANUP);
            }
            let shortcut = PathBuf::from(std::env::var_os("APPDATA").ok_or(CLEANUP)?)
                .join(r"Microsoft\Windows\Start Menu\Programs\Corpo Manager.lnk");
            let link = fs::read(&shortcut).map_err(|_| CLEANUP)?;
            let ok = Command::new(uninstall)
                .args(["/VERYSILENT", "/NORESTART", "/SUPPRESSMSGBOXES"])
                .status()
                .is_ok_and(|s| s.success());
            if !shortcut.exists() {
                fs::write(shortcut, link).map_err(|_| CLEANUP)?
            }
            if !ok {
                return Err(CLEANUP);
            }
        }
        Ok(())
    }
}
