//! Velopack replaces current/ on each update. Keep the unpacked OCR beside it.
use crate::updates::hash;
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, ErrorKind, Read},
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
};
use zip::ZipArchive;

const EXE: &str = "MineraiOCR.exe";

fn plain_directory(path: &Path) -> io::Result<bool> {
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    let meta = fs::symlink_metadata(path)?;
    Ok(meta.is_dir() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0)
}

pub fn executable() -> io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let current = exe.parent().ok_or(ErrorKind::NotFound)?;
    if current.file_name().is_none_or(|name| name != "current")
        || !current.join("sq.version").is_file()
    {
        // dev.cmd and build-exe.cmd use the PyInstaller output directly.
        return Ok(current.join("ocr").join(EXE));
    }
    let root = current.parent().ok_or(ErrorKind::NotFound)?;
    prepare(&current.join("ocr.zip"), &root.join("ocr-cache"))
}

// Check every file, including DLLs and Python modules. Reject unexpected files
// and links so a partial or modified cache is never launched.
fn matches(root: &Path, expected: &HashMap<PathBuf, String>) -> io::Result<bool> {
    let mut remaining = expected.len();
    let mut dirs = vec![PathBuf::new()];
    while let Some(dir) = dirs.pop() {
        let path = root.join(&dir);
        if !plain_directory(&path)? {
            return Ok(false);
        }
        for item in fs::read_dir(path)? {
            let item = item?;
            let name = dir.join(item.file_name());
            let kind = item.file_type()?;
            if kind.is_dir() {
                dirs.push(name);
            } else if kind.is_file()
                && let Some(sha) = expected.get(&name)
                && hash(File::open(item.path())?).as_ref() == Ok(sha)
            {
                remaining -= 1;
            } else {
                return Ok(false);
            }
        }
    }
    Ok(remaining == 0)
}

fn prepare(bundle: &Path, cache: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(cache)?;
    if !plain_directory(cache)? {
        return Err(ErrorKind::InvalidData.into());
    }
    let lock = File::options()
        .create(true)
        .write(true)
        .truncate(false)
        .open(cache.join("prepare.lock"))?;
    lock.lock()?;
    let mut zip = ZipArchive::new(File::open(bundle)?)?;
    let mut expected = HashMap::new();
    let mut remaining = 512 * 1024 * 1024u64;
    for i in 0..zip.len() {
        let entry = zip.by_index_raw(i)?;
        let name = entry.enclosed_name().ok_or(ErrorKind::InvalidData)?;
        remaining = remaining
            .checked_sub(entry.size())
            .ok_or(ErrorKind::InvalidData)?;
        if !entry.is_file()
            || entry.name().contains(':')
            || !name
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
            || entry.comment().len() != 64
            || expected.insert(name, entry.comment().to_owned()).is_some()
        {
            return Err(ErrorKind::InvalidData.into());
        }
    }
    if !expected.contains_key(Path::new(EXE)) {
        return Err(ErrorKind::InvalidData.into());
    }
    let runtime = cache.join("runtime");
    if !matches(&runtime, &expected).unwrap_or(false) {
        let stage = tempfile::tempdir_in(cache)?;
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i)?;
            let path = stage
                .path()
                .join(entry.enclosed_name().ok_or(ErrorKind::InvalidData)?);
            fs::create_dir_all(path.parent().ok_or(ErrorKind::InvalidData)?)?;
            let mut file = File::create_new(path)?;
            let size = entry.size();
            if io::copy(&mut entry.by_ref().take(size + 1), &mut file)? != size {
                return Err(ErrorKind::InvalidData.into());
            }
        }
        if !matches(stage.path(), &expected)? {
            return Err(ErrorKind::InvalidData.into());
        }
        if runtime.try_exists()? {
            if !plain_directory(&runtime)? {
                return Err(ErrorKind::InvalidData.into());
            }
            fs::remove_dir_all(&runtime)?;
        }
        fs::rename(stage.path(), &runtime)?;
    }
    Ok(runtime.join(EXE))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::{ExtendedFileOptions, FileOptions};

    fn bundle(path: &Path, resource: &str, data: &[u8], checksum: &str) {
        let mut archive = zip::ZipWriter::new(File::create(path).unwrap());
        let exe = b"executable".as_slice();
        let sha = hash(exe).unwrap();
        for (name, bytes, sha) in [(EXE, exe, sha.as_str()), (resource, data, checksum)] {
            let options = FileOptions::<ExtendedFileOptions>::default().with_file_comment(sha);
            archive.start_file(name, options).unwrap();
            archive.write_all(bytes).unwrap();
        }
        archive.finish().unwrap();
    }

    #[test]
    fn reuses_repairs_and_upgrades_cached_ocr() {
        let root = tempfile::tempdir().unwrap();
        let archive = root.path().join("ocr.zip");
        let cache = root.path().join("cache");
        let model = "_internal/models/model.onnx";
        let sha = hash(&b"data"[..]).unwrap();
        bundle(&archive, model, b"data", &sha);
        let run = || prepare(&archive, &cache).unwrap();
        let exe = run();
        let path = exe.with_file_name("_internal").join("models/model.onnx");
        let stamp = fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH);
        File::options()
            .write(true)
            .open(&exe)
            .unwrap()
            .set_times(stamp)
            .unwrap();
        assert_eq!(
            fs::metadata(run()).unwrap().modified().unwrap(),
            std::time::UNIX_EPOCH
        );
        fs::write(&path, "fake").unwrap();
        run();
        assert_eq!(fs::read(&path).unwrap(), b"data");
        let extra = exe.with_file_name("extra.dll");
        fs::write(&extra, "extra").unwrap();
        run();
        assert!(!extra.exists());
        fs::remove_file(&path).unwrap();
        run();
        assert!(path.exists());
        bundle(&archive, model, b"new", &hash(&b"new"[..]).unwrap());
        run();
        assert_eq!(fs::read(&path).unwrap(), b"new");
    }

    #[test]
    fn failed_extraction_preserves_previous_runtime() {
        let root = tempfile::tempdir().unwrap();
        let archive = root.path().join("ocr.zip");
        let cache = root.path().join("cache");
        let sha = hash(&b"data"[..]).unwrap();
        bundle(&archive, "model", b"data", &sha);
        let exe = prepare(&archive, &cache).unwrap();
        bundle(&archive, "different", b"bad", &sha);
        assert!(prepare(&archive, &cache).is_err());
        bundle(&archive, "../outside", b"data", &sha);
        assert!(prepare(&archive, &cache).is_err());
        assert!(!cache.join("outside").exists());
        assert_eq!(fs::read(exe.with_file_name("model")).unwrap(), b"data");
    }
}
