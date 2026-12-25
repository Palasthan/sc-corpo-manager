use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
};

use corpo_core::storage::{read_json, write_json};
use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{stock_data::StockUnit, theme::Preferences};

#[cfg(windows)]
mod runtime;
#[cfg(windows)]
pub(crate) use runtime::executable;

const OUTPUT: &str = "result.json";
const ROWS: &str = "rows.json";
static LAUNCHING_OR_RUNNING: AtomicBool = AtomicBool::new(false);

pub fn capture_active() -> bool {
    if LAUNCHING_OR_RUNNING.load(Ordering::Acquire) {
        return true;
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::{
            Foundation::CloseHandle,
            System::Threading::{OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE},
        };
        let name = windows_sys::w!("Local\\CorpoManagerMineraiOCR");
        // The helper holds this named mutex until its shortcuts have been released.
        let handle = unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, 0, name) };
        if !handle.is_null() {
            unsafe { CloseHandle(handle) };
            return true;
        }
    }
    false
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct OcrReview {
    pub commodity_uuid: Option<String>,
    pub quantity: String,
    pub quality: String,
    pub location: String,
    #[serde(default)]
    pub unit: Option<StockUnit>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct OcrRow {
    pub id: String,
    pub session: String,
    pub cls: String,
    pub q: u16,
    pub qty: f64,
    pub unit: StockUnit,
    pub review: Option<OcrReview>,
}

#[derive(Deserialize)]
struct Output {
    version: u32,
    lots: Vec<Reading>,
}

#[derive(Deserialize)]
struct Reading {
    cls: String,
    q: u16,
    qty: f64,
    unit: StockUnit,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CaptureOutcome {
    Ready,
    Empty,
    Cancelled,
}

#[derive(Clone)]
pub struct OcrInbox {
    directory: PathBuf,
}

impl OcrInbox {
    #[cfg(test)]
    pub(crate) fn publish_fixture(&self, output: serde_json::Value) {
        let session = self.directory.join(Uuid::new_v4().to_string());
        write_json(&session.join(OUTPUT), &output).unwrap();
    }

    pub fn open(endpoint: &str, member: &str) -> Result<Self, String> {
        let base = Preferences::directory().map_err(|error| error.to_string())?;
        Ok(Self::at(&base, endpoint, member))
    }

    fn at(base: &Path, endpoint: &str, member: &str) -> Self {
        let scope = serde_json::to_vec(&(endpoint, member)).expect("string pair");
        let key = hex::encode(digest(&SHA256, &scope));
        Self {
            directory: base.join("stock-ocr").join(key),
        }
    }

    // Serializes the handoff and review edits, including across two Corpo processes.
    // Never hold the lock while the player is using the overlay.
    fn locked<T>(&self, action: impl FnOnce() -> io::Result<T>) -> Result<T, String> {
        let run = || {
            fs::create_dir_all(&self.directory)?;
            let lock = File::options()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(self.directory.join("inbox.lock"))?;
            lock.lock()?;
            action()
        };
        run().map_err(|error| format!("Collecte OCR : {error}"))
    }

    pub fn capture(&self) -> Result<CaptureOutcome, String> {
        if LAUNCHING_OR_RUNNING.swap(true, Ordering::AcqRel) {
            return Err("Une capture OCR est déjà ouverte.".into());
        }
        struct CaptureGuard;
        impl Drop for CaptureGuard {
            fn drop(&mut self) {
                LAUNCHING_OR_RUNNING.store(false, Ordering::Release);
            }
        }
        let _guard = CaptureGuard;
        #[cfg(windows)]
        let exe =
            executable().map_err(|e| format!("Préparation de Minerai OCR impossible. {e}"))?;
        #[cfg(not(windows))]
        let exe = std::env::current_exe()
            .map_err(|error| error.to_string())?
            .with_file_name("ocr")
            .join("MineraiOCR.exe");
        if !exe.is_file() {
            return Err(
                "Minerai OCR est introuvable. Réinstalle le paquet complet de Corpo Manager."
                    .into(),
            );
        }
        let dir = self.directory.join(Uuid::new_v4().to_string());
        self.locked(|| fs::create_dir(&dir))?;
        let status = Command::new(&exe)
            .arg("--corpo-output")
            .arg(dir.join(OUTPUT))
            .current_dir(exe.parent().expect("companion directory"))
            .status();
        let status = status.map_err(|error| {
            let _ = fs::remove_dir(&dir);
            format!("Impossible de démarrer Minerai OCR. {error}")
        })?;
        self.finish(&dir, status.code())
    }

    fn finish(&self, dir: &Path, code: Option<i32>) -> Result<CaptureOutcome, String> {
        self.locked(|| {
            // A published result survives a late crash or a restart of the host.
            if let Some(rows) = read_session(dir)? {
                if rows.is_empty() {
                    cleanup_session(dir)?;
                    return Ok(CaptureOutcome::Empty);
                }
                return Ok(CaptureOutcome::Ready);
            }
            if code == Some(0) && !dir.exists() {
                // Another open client has already consumed and acknowledged this session.
                return Ok(CaptureOutcome::Ready);
            }
            match code {
                Some(2) => {
                    cleanup_session(dir)?;
                    Ok(CaptureOutcome::Cancelled)
                }
                Some(3) => {
                    cleanup_session(dir)?;
                    Err(io::Error::other("Une autre capture OCR est déjà ouverte."))
                }
                _ => Err(io::Error::other(format!(
                    "L’overlay s’est arrêté avant de transmettre les lots. Journal : {}",
                    dir.join("minerai_ocr.log").display()
                ))),
            }
        })
    }

    fn sessions(&self) -> io::Result<Vec<PathBuf>> {
        let mut sessions = Vec::new();
        for entry in fs::read_dir(&self.directory)? {
            let entry = entry?;
            if entry.file_type()?.is_dir()
                && Uuid::try_parse_ascii(entry.file_name().as_encoded_bytes()).is_ok()
            {
                sessions.push((entry.metadata()?.created().ok(), entry.path()));
            }
        }
        sessions.sort();
        Ok(sessions.into_iter().map(|(_, path)| path).collect())
    }

    pub fn load(&self) -> Result<Vec<OcrRow>, String> {
        self.locked(|| {
            let mut lots = Vec::new();
            for path in self.sessions()? {
                if let Some(mut rows) = read_session(&path)? {
                    // The launcher may still be about to observe a successful empty result.
                    // Leaving that small receipt here lets finish() distinguish it from a crash.
                    lots.append(&mut rows);
                }
            }
            Ok(lots)
        })
    }

    pub fn review(&self, id: &str, review: OcrReview) -> Result<(), String> {
        self.edit_row(id, Some(review))
    }

    pub fn remove(&self, id: &str) -> Result<(), String> {
        self.edit_row(id, None)
    }

    fn edit_row(&self, id: &str, review: Option<OcrReview>) -> Result<(), String> {
        self.locked(|| {
            for dir in self.sessions()? {
                let Some(mut rows) = read_session(&dir)? else {
                    continue;
                };
                let Some(index) = rows.iter().position(|row| row.id == id) else {
                    continue;
                };
                if let Some(review) = review {
                    if rows[index].review.as_ref() == Some(&review) {
                        return Ok(());
                    }
                    rows[index].review = Some(review);
                } else {
                    rows.remove(index);
                }
                write_json(&dir.join(ROWS), &rows)?;
                if rows.is_empty() {
                    cleanup_session(&dir)?;
                }
                return Ok(());
            }
            if review.is_some() {
                return Err(io::Error::other(
                    "Ce lot a déjà été pris en charge ou retiré.",
                ));
            }
            Ok(())
        })
    }
}

fn remove_file(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn cleanup_session(dir: &Path) -> io::Result<()> {
    // Retire the transfer before its durable receipt, even when retrying after a crash.
    remove_file(&dir.join(OUTPUT))?;
    remove_file(&dir.join(ROWS))?;
    // A diagnostic file can still be in use when a second host has the overlay open.
    let _ = remove_file(&dir.join("minerai_ocr.log"));
    let _ = fs::remove_dir(dir);
    Ok(())
}

fn read_session(dir: &Path) -> io::Result<Option<Vec<OcrRow>>> {
    let output_path = dir.join(OUTPUT);
    let rows_path = dir.join(ROWS);
    if let Some(rows) = read_json(&rows_path)? {
        remove_file(&output_path)?;
        return Ok(Some(rows));
    }
    let output: Output = match read_json(&output_path) {
        Ok(Some(output)) => output,
        Ok(None) => return Ok(None),
        Err(error) if error.kind() == io::ErrorKind::InvalidData => {
            fs::rename(&output_path, dir.join("result-invalid.json"))?;
            return Err(error);
        }
        Err(error) => return Err(error),
    };
    if output.version != 1
        || output.lots.iter().any(|row| {
            row.cls.trim().is_empty() || row.q > 1000 || !row.qty.is_finite() || row.qty <= 0.0
        })
    {
        fs::rename(&output_path, dir.join("result-invalid.json"))?;
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Format ou valeurs de la collecte OCR invalides.",
        ));
    }
    let session = dir
        .file_name()
        .and_then(|name| name.to_str())
        .expect("validated session UUID");
    let rows = output
        .lots
        .into_iter()
        .map(|lot| OcrRow {
            id: format!("st_{}", Uuid::new_v4()),
            session: session.to_owned(),
            cls: lot.cls,
            q: lot.q,
            qty: lot.qty,
            unit: lot.unit,
            review: None,
        })
        .collect::<Vec<_>>();
    // Publish IDs before exposing any row to the UI or removing the companion's output.
    write_json(&rows_path, &rows)?;
    remove_file(&output_path)?;
    Ok(Some(rows))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn publish(inbox: &OcrInbox, data: serde_json::Value) -> PathBuf {
        let dir = inbox.directory.join(Uuid::new_v4().to_string());
        write_json(&dir.join(OUTPUT), &data).unwrap();
        dir
    }

    #[test]
    fn recovered_capture_keeps_order_edits_ids_and_account_scope() {
        let temp = tempfile::tempdir().unwrap();
        let inbox = OcrInbox::at(temp.path(), "a", "pilot");
        let entry = json!({"cls":"glacosite","q":377,"qty":99,"unit":"u"});
        let data = json!({"version":1,"lots":[entry,entry,{"cls":"beryl","q":0,"qty":0.675,"unit":"scu"}]});
        let dir = publish(&inbox, data.clone());
        assert_eq!(inbox.finish(&dir, Some(1)).unwrap(), CaptureOutcome::Ready);
        let rows = inbox.load().unwrap();
        assert_eq!(rows.len(), 3);
        assert_ne!(rows[0].id, rows[1].id);
        assert_eq!(rows[2].qty, 0.675);
        assert_eq!(rows[2].unit, StockUnit::Scu);
        assert!(
            OcrInbox::at(temp.path(), "a", "other")
                .load()
                .unwrap()
                .is_empty()
        );
        assert!(
            OcrInbox::at(temp.path(), "b", "pilot")
                .load()
                .unwrap()
                .is_empty()
        );
        let review = OcrReview {
            location: "Orison".into(),
            ..Default::default()
        };
        inbox.review(&rows[1].id, review.clone()).unwrap();

        // Crash after committing the receipt but before removing the original result.
        write_json(&dir.join(OUTPUT), &data).unwrap();
        let restarted = OcrInbox::at(temp.path(), "a", "pilot");
        restarted.remove(&rows[0].id).unwrap();
        restarted.remove(&rows[0].id).unwrap();
        let remaining = restarted.load().unwrap();
        assert_eq!(remaining[0].id, rows[1].id);
        assert_eq!(remaining[0].review.as_ref(), Some(&review));
        assert_eq!(remaining[1].id, rows[2].id);
        for row in remaining {
            restarted.remove(&row.id).unwrap();
        }
        assert!(restarted.load().unwrap().is_empty());
        assert!(!dir.exists());
    }

    #[test]
    fn distinguishes_empty_cancel_occupied_and_broken_companions() {
        let temp = tempfile::tempdir().unwrap();
        let inbox = OcrInbox::at(temp.path(), "a", "pilot");
        let dir = publish(&inbox, json!({"version":1,"lots":[]}));
        assert!(inbox.load().unwrap().is_empty());
        assert_eq!(inbox.finish(&dir, Some(0)).unwrap(), CaptureOutcome::Empty);
        let missing = inbox.directory.join(Uuid::new_v4().to_string());
        fs::create_dir(&missing).unwrap();
        assert!(inbox.finish(&missing, Some(0)).is_err());
        assert_eq!(
            inbox.finish(&missing, Some(2)).unwrap(),
            CaptureOutcome::Cancelled
        );
        assert!(
            inbox
                .finish(&missing, Some(3))
                .unwrap_err()
                .contains("déjà ouverte")
        );

        for bad in [
            json!({"version":2,"lots":[]}),
            json!({"version":1,"lots":[{"cls":"iron","q":42,"qty":1}]}),
            json!({"version":1,"lots":[{"cls":"iron","q":1001,"qty":20,"unit":"scu"}]}),
        ] {
            let path = publish(&inbox, bad);
            assert!(inbox.load().is_err());
            assert!(path.join("result-invalid.json").exists());
            assert!(inbox.load().unwrap().is_empty());
        }
    }
}
