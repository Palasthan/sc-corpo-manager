fn main() {
    if std::env::var_os("CARGO_CFG_TARGET_OS").as_deref() == Some(std::ffi::OsStr::new("windows")) {
        println!("cargo:rerun-if-changed=assets/corpo-manager.rc");
        println!("cargo:rerun-if-changed=assets/corpo-manager.ico");
        embed_resource::compile("assets/corpo-manager.rc", embed_resource::NONE)
            .manifest_optional()
            .expect("Impossible d’intégrer l’icône Windows");
    }
}
