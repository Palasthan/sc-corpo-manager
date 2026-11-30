use std::{fs, io, path::PathBuf};

use corpo_core::storage::{read_json, write_json};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use uuid::Uuid;

use crate::{expenses::Expense, theme::Preferences};

pub type ExpenseQueue = PendingQueue<Expense>;

pub trait PendingEntry: DeserializeOwned + Serialize {
    const DIRECTORY: &'static str;
    const ID_PREFIX: &'static str;
    fn id(&self) -> &str;
}

impl PendingEntry for Expense {
    const DIRECTORY: &'static str = "pending-expenses";
    const ID_PREFIX: &'static str = "exp_";
    fn id(&self) -> &str {
        &self.id
    }
}

pub struct PendingQueue<T> {
    directory: PathBuf,
    endpoint: String,
    member_id: String,
    entry: std::marker::PhantomData<T>,
}

#[derive(Deserialize, Serialize)]
struct PendingRecord<T> {
    endpoint: String,
    member_id: String,
    // Keep the payload key used by already persisted Tricount drafts.
    #[serde(rename = "expense")]
    entry: T,
}

impl<T: PendingEntry> PendingQueue<T> {
    pub fn open(endpoint: &str, member_id: &str) -> io::Result<Self> {
        Ok(Self {
            directory: Preferences::directory()?.join(T::DIRECTORY),
            endpoint: endpoint.to_owned(),
            member_id: member_id.to_owned(),
            entry: std::marker::PhantomData,
        })
    }

    pub fn load(&self) -> io::Result<(Vec<T>, usize)> {
        let files = match fs::read_dir(&self.directory) {
            Ok(files) => files,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok((Vec::new(), 0)),
            Err(error) => return Err(error),
        };
        let mut expenses = Vec::new();
        let mut unreadable = 0;
        for entry in files {
            let entry = entry?;
            let path = entry.path();
            let Some(id) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            if path.extension().and_then(|ext| ext.to_str()) != Some("json")
                || !Self::valid_id(id)
                || !entry.file_type()?.is_file()
            {
                continue;
            }
            match read_json::<PendingRecord<T>>(&path) {
                Ok(Some(record)) if self.owns(&record, id) => expenses.push(record.entry),
                Ok(_) => {}
                Err(_) => unreadable += 1,
            }
        }
        Ok((expenses, unreadable))
    }

    pub fn save(&self, entry: &T) -> io::Result<()> {
        write_json(
            &self.path(entry.id())?,
            &PendingRecord {
                endpoint: self.endpoint.clone(),
                member_id: self.member_id.clone(),
                entry,
            },
        )
    }

    pub fn remove(&self, id: &str) -> io::Result<()> {
        let path = self.path(id)?;
        if read_json::<PendingRecord<T>>(&path)?.is_some_and(|record| self.owns(&record, id)) {
            match fs::remove_file(path) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                result => result,
            }
        } else {
            Ok(())
        }
    }

    fn owns(&self, record: &PendingRecord<T>, id: &str) -> bool {
        record.endpoint == self.endpoint
            && record.member_id == self.member_id
            && record.entry.id() == id
    }

    fn path(&self, id: &str) -> io::Result<PathBuf> {
        if !Self::valid_id(id) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Identifiant d’écriture locale invalide.",
            ));
        }
        Ok(self.directory.join(format!("{id}.json")))
    }
    fn valid_id(id: &str) -> bool {
        id.strip_prefix(T::ID_PREFIX).is_some_and(|suffix| {
            Uuid::parse_str(suffix).is_ok_and(|uuid| uuid.hyphenated().to_string() == suffix)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Expense, ExpenseQueue};

    #[test]
    fn a_pending_expense_survives_reopen_and_stays_scoped_to_member_and_endpoint() {
        let directory = tempfile::tempdir().unwrap();
        let open = |endpoint: &str, member_id: &str| ExpenseQueue {
            directory: directory.path().to_owned(),
            endpoint: endpoint.to_owned(),
            member_id: member_id.to_owned(),
            entry: std::marker::PhantomData,
        };
        let expense: Expense = serde_json::from_str(
            r#"{
            "id":"exp_00000000-0000-4000-8000-000000000001",
            "label":"Carburant", "amount":12.50, "payer_id":"pilot1",
            "participant_ids":["pilot1","pilot2"], "created_at":"2026-11-30T01:00:00Z"
        }"#,
        )
        .unwrap();
        open("https://example.test/exec", "pilot1")
            .save(&expense)
            .unwrap();
        let other_member = open("https://example.test/exec", "pilot2");
        let other_endpoint = open("https://other.test/exec", "pilot1");
        assert!(other_member.load().unwrap().0.is_empty());
        assert!(other_endpoint.load().unwrap().0.is_empty());
        other_member.remove(&expense.id).unwrap();
        other_endpoint.remove(&expense.id).unwrap();
        let restarted = open("https://example.test/exec", "pilot1");
        std::fs::write(
            directory
                .path()
                .join("exp_00000000-0000-4000-8000-000000000002.json"),
            b"truncated",
        )
        .unwrap();
        let (recovered, unreadable) = restarted.load().unwrap();
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].id, expense.id);
        assert_eq!(unreadable, 1);
        restarted.remove(&expense.id).unwrap();
        assert!(restarted.load().unwrap().0.is_empty());
    }
}
