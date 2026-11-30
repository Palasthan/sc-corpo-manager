use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=CORPO_UPDATE_PUBLIC_KEY");
    if env::var_os("CARGO_CFG_TARGET_OS").as_deref() == Some(std::ffi::OsStr::new("windows")) {
        println!("cargo:rerun-if-changed=assets");
        embed_intro_videos().expect("Impossible d’intégrer les vidéos d’introduction");
        println!("cargo:rerun-if-changed=assets/corpo-manager.rc");
        println!("cargo:rerun-if-changed=assets/corpo-manager.ico");
        embed_resource::compile("assets/corpo-manager.rc", embed_resource::NONE)
            .manifest_optional()
            .expect("Impossible d’intégrer l’icône Windows");
    }
}

fn embed_intro_videos() -> std::io::Result<()> {
    let assets = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("assets");
    let mut videos = Vec::new();
    for entry in fs::read_dir(assets)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if name.starts_with("intro") && name.ends_with(".mp4") && entry.file_type()?.is_file() {
            videos.push(entry.path());
        }
    }
    videos.sort();

    let mut source = String::from("const VIDEOS: &[&[u8]] = &[\n");
    for video in videos {
        source.push_str(&format!(
            "    include_bytes!({:?}),\n",
            video.to_string_lossy()
        ));
    }
    source.push_str("];\n");
    fs::write(
        PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("intro_videos.rs"),
        source,
    )
}
