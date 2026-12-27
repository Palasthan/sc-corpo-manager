use super::{Release, State, signed::*};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    sync::mpsc::Sender,
};
use velopack::{
    Error, UpdateCheck, UpdateManager, VelopackAsset, VelopackAssetFeed,
    locator::{self, LocationContext},
    sources::{NoneSource, UpdateSource},
};

fn packages() -> Result<PathBuf, ()> {
    let l = locator::auto_locate_app_manifest(LocationContext::FromCurrentExe).map_err(|_| ())?;
    if l.get_manifest_id() != APP
        || l.get_is_portable()
        || l.get_manifest_version().to_string() != VERSION
    {
        return Err(());
    }
    Ok(l.get_packages_dir())
}

pub fn installed() -> bool {
    static INSTALLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *INSTALLED.get_or_init(|| {
        !cfg!(debug_assertions) && KEY.is_some_and(|k| k.len() == 64) && packages().is_ok()
    })
}

struct Source {
    feed: VelopackAssetFeed,
    events: async_channel::Sender<State>,
}
impl UpdateSource for Source {
    fn get_release_feed(
        &self,
        channel: &str,
        _: &velopack::bundle::Manifest,
        _: &str,
    ) -> Result<VelopackAssetFeed, Error> {
        if channel != "win" {
            return Err(Error::Other("Canal inconnu".into()));
        }
        Ok(self.feed.clone())
    }
    fn download_release_entry(
        &self,
        a: &VelopackAsset,
        path: &Path,
        _: Option<Sender<i16>>,
    ) -> Result<(), Error> {
        let a = self
            .feed
            .find(&a.FileName)
            .ok_or_else(|| Error::Other("Paquet inconnu".into()))?;
        download(&a.Version, &a.FileName, a.Size, &a.SHA256, path, |p| {
            let _ = self
                .events
                .try_send(State::Downloading(a.Version.clone(), p));
        })
        .map_err(|_| Error::Other("Téléchargement interrompu".into()))
    }
}

fn inventory(file: File, c: &Catalog) -> Result<(), ()> {
    // Delta reconstruction may change the ZIP compression and entry ordering.
    let mut archive = zip::ZipArchive::new(file).map_err(|_| ())?;
    let mut expected = c.files.clone();
    let mut remaining = 2 * 1024 * 1024 * 1024u64;
    for i in 0..archive.len() {
        let entry = archive.by_index(i).map_err(|_| ())?;
        if entry.is_dir() {
            continue;
        }
        if entry.enclosed_name().is_none() || entry.is_symlink() {
            return Err(());
        }
        remaining = remaining.checked_sub(entry.size()).ok_or(())?;
        let sha = expected.remove(entry.name()).ok_or(())?;
        if hash(entry)? != sha {
            return Err(());
        }
    }
    if !expected.is_empty() {
        return Err(());
    }
    Ok(())
}

pub struct Ready {
    pub version: String,
    asset: VelopackAsset,
    fingerprint: String,
}
impl Ready {
    // Keep the verified file read-only until Update.exe has been launched.
    pub fn validate(&self) -> Result<File, ()> {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        let path = packages()?.join(&self.asset.FileName);
        let file = File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(path)
            .map_err(|_| ())?;
        if hash(&file)? != self.fingerprint {
            return Err(());
        }
        Ok(file)
    }
    pub fn apply(&self, args: Option<String>, accent: u32) -> Result<(), ()> {
        let manager = UpdateManager::new(NoneSource {}, None, None).map_err(|_| ())?;
        let restart = args.is_some();
        let mut args: Vec<_> = args.into_iter().collect();
        // The optional window must never prevent an update.
        let wait = restart
            .then(|| super::splash::show(&self.version, accent).ok())
            .flatten();
        if let Some(id) = wait {
            args.push(format!("--corpo-wait={id}"));
        }
        manager
            .wait_exit_then_apply_updates(&self.asset, true, restart, args)
            .map_err(|_| {
                if let Some(id) = wait {
                    super::splash::dismiss(id);
                }
            })
    }
}

fn inspect(dir: &Path, c: &Catalog) -> Result<Ready, ()> {
    let asset = c
        .feed
        .Assets
        .iter()
        .find(|a| a.Type.eq_ignore_ascii_case("full"))
        .ok_or(())?;
    let path = dir.join(&asset.FileName);
    let file = File::open(&path).map_err(|_| ())?;
    if file.metadata().map_err(|_| ())?.len() > LIMIT {
        return Err(());
    }
    let fingerprint = hash(file)?;
    if !asset.SHA256.eq_ignore_ascii_case(&fingerprint) {
        inventory(File::open(path).map_err(|_| ())?, c)?;
    }
    Ok(Ready {
        version: c.version.clone(),
        asset: asset.clone(),
        fingerprint,
    })
}

fn newer(s: &str) -> bool {
    semver::Version::parse(s).is_ok_and(|v| {
        v.pre.is_empty() && v.build.is_empty() && v > semver::Version::parse(VERSION).unwrap()
    })
}
// A release contains only its own delta, never a chain for older installs.
fn matches_delta_base(base: Option<&str>, local: Option<&VelopackAsset>) -> bool {
    base == Some(VERSION)
        && local.is_some_and(|a| {
            a.Version == VERSION && a.FileName == format!("{APP}-{VERSION}-full.nupkg")
        })
}

fn trusted_base(dir: &Path) -> bool {
    // Velopack refreshes Update.exe while reconstructing a delta. Authenticate the
    // base before handing it to the patcher, including after an offline restart.
    let local = fs::read(dir.join(CATALOG))
        .ok()
        .zip(fs::read(dir.join(SIG)).ok());
    let catalog = local
        .and_then(|(bytes, sig)| verify(&bytes, &sig, VERSION).ok())
        .or_else(|| {
            let (bytes, sig) = metadata(VERSION).ok()?;
            verify(&bytes, &sig, VERSION).ok()
        });
    catalog.is_some_and(|c| inspect(dir, &c).is_ok())
}
fn cached(dir: &Path) -> Option<Ready> {
    let a = UpdateManager::new(NoneSource {}, None, None)
        .ok()?
        .get_update_pending_restart()?;
    if !newer(&a.Version) {
        return None;
    }
    let bytes = fs::read(dir.join(CATALOG)).ok()?;
    let sig = fs::read(dir.join(SIG)).ok()?;
    let c = verify(&bytes, &sig, &a.Version).ok()?;
    inspect(dir, &c).ok()
}

pub fn check(auto: bool, events: async_channel::Sender<State>) -> Result<State, ()> {
    let dir = packages()?;
    fs::create_dir_all(&dir).map_err(|_| ())?;
    // Serialize cache inspection, repairs and catalog writes across GPUI instances.
    let guard = File::options()
        .create(true)
        .write(true)
        .truncate(false)
        .open(dir.join("corpo-check.lock"))
        .map_err(|_| ())?;
    guard.try_lock().map_err(|_| ())?;
    if let Some(ready) = cached(&dir) {
        return Ok(State::Ready(ready, None));
    }
    let res = client()
        .map_err(|_| ())?
        .get(format!(
            "https://api.github.com/repos/{REPO}/releases/latest"
        ))
        .send()
        .map_err(|_| ())?;
    let r: Release = serde_json::from_slice(&read_small(res, 512 * 1024)?).map_err(|_| ())?;
    let v = r.tag_name.strip_prefix('v').ok_or(())?;
    if r.draft || r.prerelease || !newer(v) {
        return Ok(State::Current);
    }
    let (bytes, sig) = metadata(v)?;
    let c = verify(&bytes, &sig, v)?;
    if !auto {
        return Ok(State::Available(v.into()));
    }
    let source = Source {
        feed: c.feed.clone(),
        events: events.clone(),
    };
    let manager = UpdateManager::new(source, None, None).map_err(|_| ())?;
    let UpdateCheck::UpdateAvailable(mut plan) = manager.check_for_updates().map_err(|_| ())?
    else {
        return Err(());
    };
    let path = dir.join(&plan.TargetFullRelease.FileName);
    if plan.DeltasToTarget.is_empty()
        || !matches_delta_base(c.base.as_deref(), plan.BaseRelease.as_ref())
        || !trusted_base(&dir)
    {
        plan.DeltasToTarget.clear();
    }
    if path.exists() && inspect(&dir, &c).is_err() {
        fs::remove_file(&path).map_err(|_| ())?;
    }
    let _ = events.try_send(State::Downloading(v.into(), 0));
    manager.download_updates(&plan, None).map_err(|_| ())?;
    let _ = events.try_send(State::Verifying);
    let ready = inspect(&dir, &c).or_else(|_| {
        fs::remove_file(&path).map_err(|_| ())?;
        plan.DeltasToTarget.clear();
        manager.download_updates(&plan, None).map_err(|_| ())?;
        inspect(&dir, &c)
    })?;
    fs::write(dir.join(CATALOG), bytes).map_err(|_| ())?;
    fs::write(dir.join(SIG), sig).map_err(|_| ())?;
    Ok(State::Ready(ready, None))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_verified_package_ready_for_restart_triggers_a_toast() {
        use crate::{notifications::should_deliver, theme::NotificationSettings};

        let version = "2.0.0";
        let ready = || Ready {
            version: version.into(),
            asset: Default::default(),
            fingerprint: String::new(),
        };
        for state in [
            State::Idle,
            State::Checking,
            State::Current,
            State::Available(version.into()),
            State::Downloading(version.into(), 100),
            State::Verifying,
            State::Failed,
            State::Ready(ready(), Some("Capture en cours")),
            State::Applying,
        ] {
            assert!(state.ready_notification().is_none());
        }

        let event = State::Ready(ready(), None).ready_notification().unwrap();
        assert!(event.body.contains(version) && event.body.contains("Redémarrer"));
        let mut settings = NotificationSettings::default();
        assert_eq!(should_deliver(&event, &settings), (true, false));
        settings.set_type_enabled("announcement", false);
        assert_eq!(should_deliver(&event, &settings), (false, false));
    }

    #[test]
    fn rejects_changed_missing_and_extra_files_in_rebuilt_archive() {
        use std::io::Write;
        let temp = tempfile::tempdir().unwrap();
        let package = temp.path().join("test.nupkg");
        let mut zip = zip::ZipWriter::new(File::create(&package).unwrap());
        zip.start_file(
            "lib/app/client.exe",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(b"client").unwrap();
        drop(zip.finish().unwrap());
        let mut catalog = Catalog {
            version: "2.0.0".into(),
            base: None,
            installer: String::new(),
            size: 0,
            sha256: String::new(),
            feed: Default::default(),
            files: Default::default(),
        };
        let check = |c: &Catalog| inventory(File::open(&package).unwrap(), c).is_ok();
        assert!(!check(&catalog));
        let path = "lib/app/client.exe".to_owned();
        catalog
            .files
            .insert(path.clone(), hash(&b"client"[..]).unwrap());
        assert!(check(&catalog));
        catalog.files.insert(path, hash(&b"modified"[..]).unwrap());
        assert!(!check(&catalog));
        catalog.files.insert("absent".into(), "0".repeat(64));
        assert!(!check(&catalog));
    }

    #[test]
    #[ignore = "requires two locally signed Velopack packages and a reconstructed delta"]
    fn verify_private_release() {
        let dir = PathBuf::from(std::env::var_os("CORPO_TEST_RELEASE").unwrap());
        let version = std::env::var("CORPO_TEST_VERSION").unwrap();
        let catalog = verify(
            &fs::read(dir.join(CATALOG)).unwrap(),
            &fs::read(dir.join(SIG)).unwrap(),
            &version,
        )
        .unwrap();
        assert_eq!(catalog.base.as_deref(), Some(VERSION));
        let ready = inspect(&dir, &catalog).unwrap();
        assert_eq!(ready.version, version);
        let rebuilt = File::open(std::env::var_os("CORPO_TEST_PATCHED").unwrap()).unwrap();
        inventory(rebuilt, &catalog).unwrap();
        let setup = File::open(dir.join(&catalog.installer)).unwrap();
        assert_eq!(hash(setup).unwrap(), catalog.sha256);
    }

    #[test]
    fn skipped_releases_and_missing_packages_require_a_full_download() {
        let local = VelopackAsset {
            Version: VERSION.into(),
            FileName: format!("{APP}-{VERSION}-full.nupkg"),
            ..Default::default()
        };
        assert!(matches_delta_base(Some(VERSION), Some(&local)));
        let mut skipped = semver::Version::parse(VERSION).unwrap();
        skipped.patch += 1;
        assert!(!matches_delta_base(
            Some(&skipped.to_string()),
            Some(&local)
        ));
        assert!(!matches_delta_base(None, Some(&local)));
        assert!(!matches_delta_base(Some(VERSION), None));
        let other = VelopackAsset {
            FileName: "another-full.nupkg".into(),
            ..local
        };
        assert!(!matches_delta_base(Some(VERSION), Some(&other)));
    }

    #[test]
    fn stable_only() {
        assert!(newer("99.0.0"));
        for v in [VERSION, "0.1.0", "99.0.0-beta.1", "99.0.0+build", "bad"] {
            assert!(!newer(v))
        }
    }
}
