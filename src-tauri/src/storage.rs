use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

#[derive(Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Profile {
    #[serde(default)]
    pub folder: String,
}

pub fn app_data_dir() -> io::Result<PathBuf> {
    ["LOCALAPPDATA", "USERPROFILE", "HOME"]
        .into_iter()
        .find_map(|key| env::var_os(key).filter(|value| !value.is_empty()))
        .map(|base| PathBuf::from(base).join("OrgaBlueprint"))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "Dossier des données utilisateur introuvable.",
            )
        })
}

pub fn load_profile(path: &Path) -> io::Result<Option<Profile>> {
    read_json(path)
}

pub fn save_profile(path: &Path, profile: &Profile) -> io::Result<()> {
    write_json(path, profile)
}

pub fn read_json<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    serde_json::from_slice(bytes)
        .map(Some)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

pub fn write_json(path: &Path, data: &impl Serialize) -> io::Result<()> {
    let bytes = serde_json::to_vec(data)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    write_atomic(path, &bytes)
}

pub(crate) fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let directory = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(directory)?;
    let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
    temporary.write_all(data)?;
    temporary.persist(path).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_and_replaces_existing_python_profile() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("profile.json");
        assert_eq!(load_profile(&path)?, None);
        fs::write(
            &path,
            br#"{"player":"Ancien pseudo","folder":"E:\\Star Citizen\\LIVE"}"#,
        )?;
        assert_eq!(
            load_profile(&path)?.unwrap().folder,
            "E:\\Star Citizen\\LIVE"
        );

        let profile = Profile {
            folder: "F:\\Jeux\\LIVE".to_owned(),
        };
        save_profile(&path, &profile)?;
        assert_eq!(load_profile(&path)?, Some(profile));
        assert!(!fs::read_to_string(&path)?.contains("player"));
        Ok(())
    }
}
