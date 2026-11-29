use flate2::{Compression, write::GzEncoder};
use std::{
    env, fs,
    io::{self, BufWriter, Write},
    path::PathBuf,
};

fn main() -> io::Result<()> {
    bundle_globals()?;
    tauri_build::build();
    Ok(())
}

fn bundle_globals() -> io::Result<()> {
    let source = PathBuf::from("src/resources/globals");
    println!("cargo:rerun-if-changed={}", source.display());
    let mut paths = Vec::new();
    for entry in fs::read_dir(&source)? {
        let entry = entry?;
        let candidate = entry.path().join("global.ini");
        if entry.file_type()?.is_dir() && candidate.is_file() {
            paths.push(candidate);
        }
    }
    paths.sort();
    if paths.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "Aucun global.ini à embarquer",
        ));
    }

    let target = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR fourni par Cargo"));
    let output = BufWriter::new(fs::File::create(target.join("globals.gz"))?);
    let mut archive = GzEncoder::new(output, Compression::default());
    archive.write_all(&(paths.len() as u32).to_le_bytes())?;
    for path in paths {
        let name = path
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_string_lossy();
        let data = fs::read(&path)?;
        archive.write_all(&(name.len() as u32).to_le_bytes())?;
        archive.write_all(&(data.len() as u64).to_le_bytes())?;
        archive.write_all(name.as_bytes())?;
        archive.write_all(&data)?;
    }
    archive.finish()?.flush()?;
    Ok(())
}
