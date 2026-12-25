use crate::theme::Preferences;
use std::{fs, io, process::Command};
use uuid::Uuid;

pub(super) fn show(version: &str, accent: u32) -> io::Result<Uuid> {
    // Update.exe stops processes under the install root before replacing current/.
    // Run a standalone copy with its own working directory outside that tree.
    let dir = Preferences::directory()?.join("restart");
    fs::create_dir_all(&dir)?;
    let exe = dir.join("corpo-restart.exe");
    let mut source = fs::File::open(std::env::current_exe()?.with_file_name("corpo-restart.exe"))?;
    let mut copy = tempfile::NamedTempFile::new_in(&dir)?;
    io::copy(&mut source, &mut copy)?;
    drop(copy.persist(&exe)?);

    // Create the marker before spawning. Even a very fast restart can dismiss
    // the splash before its first frame, without having to find a window handle.
    let id = Uuid::new_v4();
    fs::File::create_new(dir.join(id.to_string()))?;
    let child = Command::new(exe)
        .current_dir(dir)
        .arg(id.to_string())
        .arg(version)
        .arg(format!("{accent:06x}"))
        .spawn();
    if let Err(error) = child {
        dismiss(id);
        return Err(error);
    }
    Ok(id)
}

pub(crate) fn dismiss(id: Uuid) {
    if let Ok(dir) = Preferences::directory() {
        let _ = fs::remove_file(dir.join("restart").join(id.to_string()));
    }
}
