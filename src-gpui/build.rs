use std::{env, fs, path::Path};

fn main() {
    println!("cargo:rerun-if-env-changed=CORPO_UPDATE_PUBLIC_KEY");
    generate_notification_sounds();
    if env::var_os("CARGO_CFG_TARGET_OS").as_deref() == Some(std::ffi::OsStr::new("windows")) {
        println!("cargo:rerun-if-changed=assets/corpo-manager.rc");
        println!("cargo:rerun-if-changed=assets/corpo-manager.ico");
        embed_resource::compile("assets/corpo-manager.rc", embed_resource::NONE)
            .manifest_optional()
            .expect("Impossible d’intégrer l’icône Windows");
    }
}

fn generate_notification_sounds() {
    let sounds_dir = Path::new("assets/notifications");
    println!("cargo:rerun-if-changed={}", sounds_dir.display());

    let mut entries: Vec<(String, String)> = Vec::new();
    if let Ok(read_dir) = fs::read_dir(sounds_dir) {
        for entry in read_dir.flatten() {
            let path = entry.path();
            let is_wav = path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("wav"));
            if !is_wav {
                continue;
            }
            if let (Some(file_name), Some(stem)) = (
                path.file_name().and_then(|n| n.to_str()),
                path.file_stem().and_then(|s| s.to_str()),
            ) {
                println!("cargo:rerun-if-changed=assets/notifications/{file_name}");
                entries.push((stem.to_ascii_lowercase(), file_name.to_owned()));
            }
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    let mut code = String::from("const EMBEDDED_SOUNDS: &[(&str, &[u8])] = &[\n");
    for (key, file_name) in entries {
        code.push_str(&format!(
            "    ({key:?}, include_bytes!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/assets/notifications/{file_name}\"))),\n"
        ));
    }
    code.push_str("];\n");

    let out_dir = env::var("OUT_DIR").expect("OUT_DIR manquant");
    fs::write(Path::new(&out_dir).join("notification_sounds.rs"), code)
        .expect("Impossible d’écrire notification_sounds.rs");
}
