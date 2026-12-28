use super::{Authenticated, Labels, Member};
use crate::theme::Preferences;
use corpo_core::{
    reputation::{Event, History},
    storage,
};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

pub(super) enum Update {
    Status(String),
    Labels(Labels),
    Changed,
}
#[derive(Deserialize)]
struct Edition {
    version: String,
    published_at: String,
}
#[derive(Deserialize, Serialize)]
struct Catalog {
    #[serde(default)]
    published_at: String,
    version: String,
    missions: HashMap<String, Mission>,
}
#[derive(Deserialize, Serialize)]
struct Mission {
    rewards: Vec<Reward>,
}
#[derive(Deserialize, Serialize)]
struct Reward {
    amount: Option<i64>,
    faction_uuid: Option<String>,
    scope: Option<String>,
}

fn reward_divisor(event: &Event) -> Option<u32> {
    if event.outcome != "complete" {
        return None;
    }
    let (release, _) = event.version.split_once("-LIVE.")?;
    let mut parts = release.split('.');
    let mut number = || parts.next()?.parse::<u32>().ok();
    let version = (number()?, number()?, number()?);
    if version < (4, 10, 3) {
        Some(1)
    } else {
        event.participant_count.or((!event.shared).then_some(1))
    }
}

fn key(value: impl Serialize) -> String {
    let bytes = serde_json::to_vec(&value).expect("serializable cache key");
    hex::encode(ring::digest::digest(&ring::digest::SHA256, &bytes))
}

pub(super) struct Worker {
    api: Arc<Authenticated>,
    folder: PathBuf,
    handle: String,
    scope: String,
    server: String,
    updates: async_channel::Sender<Update>,
    history: Option<History>,
    labels: Labels,
    catalogs: HashMap<String, Catalog>,
    last_check: Option<Instant>,
    seen: HashSet<String>,
    sent_this_session: bool,
}

impl Worker {
    pub fn new(
        api: Arc<Authenticated>,
        endpoint: String,
        member: Member,
        folder: String,
        updates: async_channel::Sender<Update>,
    ) -> Self {
        Self {
            api,
            scope: key((&endpoint, &member.id, &member.handle)),
            server: key(endpoint),
            folder: folder.into(),
            handle: member.handle,
            updates,
            history: None,
            labels: Labels::default(),
            catalogs: HashMap::new(),
            last_check: None,
            seen: HashSet::new(),
            sent_this_session: false,
        }
    }

    fn catalogs(&mut self, root: &Path) -> Result<(), ()> {
        if self.seen.is_empty()
            || self
                .last_check
                .is_some_and(|t| t.elapsed() < Duration::from_secs(3600))
        {
            return Ok(());
        }
        let editions: Vec<Edition> = self
            .api
            .request_json(Method::GET, "/v1/reputations/catalog/versions", None)
            .map_err(|_| ())?;
        for e in editions {
            if !self.seen.iter().any(|family| e.version.starts_with(family))
                || self
                    .catalogs
                    .get(&e.version)
                    .is_some_and(|c| c.published_at == e.published_at)
            {
                continue;
            }
            if !e
                .version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
                || !e.version.contains("-LIVE.")
            {
                continue;
            }
            let path = root.join(format!(
                "catalog-{}.json",
                key((&self.server, &e.version, &e.published_at))
            ));
            let mut catalog = match storage::read_json::<Catalog>(&path)
                .ok()
                .flatten()
                .filter(|c| c.version == e.version)
            {
                Some(c) => c,
                None => {
                    let c: Catalog = self
                        .api
                        .request_json(
                            Method::GET,
                            &format!("/v1/reputations/catalog/{}", e.version),
                            None,
                        )
                        .map_err(|_| ())?;
                    if c.version != e.version {
                        return Err(());
                    }
                    storage::write_json(&path, &c).map_err(|_| ())?;
                    c
                }
            };
            catalog.published_at = e.published_at;
            self.catalogs.insert(e.version, catalog);
        }
        self.last_check = Some(Instant::now());
        Ok(())
    }

    fn local_totals(&self, events: &[Event]) -> HashMap<(&str, &str), f64> {
        let mut totals = HashMap::new();
        for e in events {
            let Some(divisor) = reward_divisor(e) else {
                continue;
            };
            let Some(m) = self
                .catalogs
                .get(&e.version)
                .and_then(|c| c.missions.get(e.definition.as_ref()?))
            else {
                continue;
            };
            for r in &m.rewards {
                if let (Some(org), Some(scope), Some(amount)) =
                    (r.faction_uuid.as_deref(), r.scope.as_deref(), r.amount)
                {
                    *totals.entry((org, scope)).or_default() += amount as f64 / f64::from(divisor);
                }
            }
        }
        totals
    }

    pub fn tick(&mut self, missing: bool) {
        if let Err(message) = self.run(missing) {
            let _ = self.updates.try_send(Update::Status(message.into()));
        }
    }

    fn run(&mut self, missing: bool) -> Result<(), &'static str> {
        let disk = "Index local inaccessible · nouvelle tentative automatique";
        let root = Preferences::directory()
            .map_err(|_| disk)?
            .join("reputations");
        self.run_at(&root, missing)
    }

    fn run_at(&mut self, root: &Path, missing: bool) -> Result<(), &'static str> {
        let disk = "Index local inaccessible · nouvelle tentative automatique";
        let index = root.join(format!("history-{}.json", self.scope));
        if self.labels.refresh(&self.folder) {
            let _ = self.updates.try_send(Update::Labels(self.labels.clone()));
        }
        let initial = self.history.is_none();
        if initial {
            self.history = Some(History::load(&index).map_err(|_| disk)?);
        }
        let h = self.history.as_mut().unwrap();
        let tx = self.updates.clone();
        let errors = h.scan(&self.folder, &self.handle, |n, total| {
            if initial && n % 5 == 0 {
                let _ = tx.try_send(Update::Status(format!(
                    "Analyse des journaux · {n} / {total}"
                )));
            }
            !tx.is_closed()
        });
        // A successful directory read can reveal a missing profile even though
        // an older session had acknowledgements. Replay only this account.
        if missing && !self.sent_this_session && h.mission_count() > 0 && !h.ambiguous_character() {
            h.requeue();
        }
        h.save(&index).map_err(|_| disk)?;
        if h.ambiguous_character() {
            return Err(
                "Plusieurs personnages détectés · aucune attribution automatique sans correspondance du pseudo",
            );
        }
        let pending = h.pending();
        for e in &pending {
            let family = e.version.split('.').take(2).collect::<Vec<_>>().join(".") + ".";
            if self.seen.insert(family) {
                self.last_check = None;
            }
        }
        let cached = self.catalogs(root).is_ok();
        let count = self.local_totals(&pending).len();
        let h = self.history.as_mut().unwrap();
        for (i, batch) in pending.chunks(200).enumerate() {
            if tx.is_closed() {
                return Ok(());
            }
            let _ = tx.try_send(Update::Status(format!(
                "Synchronisation · {} / {} missions · {count} catégories chiffrées localement",
                i * 200,
                pending.len()
            )));
            let response: serde_json::Value = self
                .api
                .request_json(
                    Method::POST,
                    "/v1/reputations/sync",
                    Some(serde_json::json!({"events":batch})),
                )
                .map_err(|_| "Synchronisation en attente · missions conservées sur le poste")?;
            if batch.iter().any(|e| e.participant_count.is_some())
                && response["participant_counts"] != true
            {
                return Err("Serveur à mettre à jour · parts de mission conservées sur le poste");
            }
            h.acknowledge(batch);
            self.sent_this_session = true;
            h.save(&index).map_err(|_| disk)?;
            let _ = tx.try_send(Update::Changed);
        }
        let status = match errors {
            Err(_) => "Dossier de jeu inaccessible".to_owned(),
            Ok(n) if n > 0 => format!("{n} journaux illisibles · reprise automatique"),
            _ if h.mission_count() == 0 && h.saw_mission() => {
                "Aucune mission reconnue pour ton pseudo ou ton personnage local".into()
            }
            _ if h.mission_count() == 0 => {
                "Aucune fin de mission trouvée dans les journaux LIVE".into()
            }
            _ if !cached => "Catalogue local indisponible · calcul serveur conservé".into(),
            _ => format!(
                "Missions synchronisées · {} · {}",
                h.mission_count(),
                if h.using_character() {
                    "personnage local identifié"
                } else {
                    "surveillance active"
                }
            ),
        };
        let _ = tx.try_send(Update::Status(status));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::tests::{MockResponse, fixture};
    use serde_json::json;

    #[test]
    fn divides_shared_gains_from_4_10_3_inclusive() {
        let mut event = Event {
            mission: String::new(),
            definition: None,
            version: "4.10.2-LIVE.123".into(),
            at: String::new(),
            outcome: "complete".into(),
            shared: true,
            participant_count: None,
        };
        assert_eq!(reward_divisor(&event), Some(1));
        event.participant_count = Some(4);
        assert_eq!(reward_divisor(&event), Some(1));
        event.outcome = "abandon".into();
        assert_eq!(reward_divisor(&event), None);
        event.outcome = "complete".into();
        for version in ["4.10.3", "4.10.10", "4.11.0", "5.0.0"] {
            event.version = format!("{version}-LIVE.123");
            assert_eq!(reward_divisor(&event), Some(4));
        }
        event.participant_count = None;
        assert_eq!(reward_divisor(&event), None);
        event.shared = false;
        assert_eq!(reward_divisor(&event), Some(1));
    }

    #[test]
    fn missing_server_profile_replays_only_the_scanners_own_history_once() {
        let dir = tempfile::tempdir().unwrap();
        let id = "aaaaaaaa-2222-3333-4444-555555555555";
        let log = format!(
            "Build(123)\nBranch: sc-alpha-5.0.0\n<time> <AccountLoginCharacterStatus_Character> Character: createdAt 1 - name LocalPilot - state STATE_CURRENT\n<2026-01-03T00:00:00.000Z> <EndMission> MissionId[{id}] Player[LocalPilot] PlayerId[1] CompletionType[Complete]\n"
        );
        std::fs::write(dir.path().join("Game.log"), log).unwrap();
        let (tx, _rx) = async_channel::unbounded();
        let open = |api| {
            Worker::new(
                Arc::new(api),
                "fixture".into(),
                serde_json::from_value(json!({"id":"pilot-1","handle":"Ada","display_name":"Ada"}))
                    .unwrap(),
                dir.path().to_str().unwrap().into(),
                tx.clone(),
            )
        };
        let (api, server) = fixture(vec![
            json!([]),
            json!({"changed":true,"participant_counts":true}),
        ]);
        let mut worker = open(api);
        worker.run_at(dir.path(), false).unwrap();
        let sent = server.join().unwrap();
        assert_eq!(sent[1].body["events"][0]["mission"], id);
        assert!(!sent[1].body.to_string().contains("LocalPilot"));
        assert!(sent[1].body.get("member_id").is_none());
        drop(worker);
        let (api, server) = fixture(vec![
            json!([]),
            json!({"changed":true,"participant_counts":true}),
        ]);
        let mut restarted = open(api);
        restarted.run_at(dir.path(), false).unwrap();
        assert!(!restarted.sent_this_session);
        restarted.run_at(dir.path(), true).unwrap();
        restarted.run_at(dir.path(), true).unwrap();
        let replay = server.join().unwrap();
        assert_eq!(replay[1].body, sent[1].body);
    }

    #[test]
    fn one_catalog_per_version_and_durable_retry_after_restart() {
        let dir = tempfile::tempdir().unwrap();
        let version = "5.0.0-LIVE.123";
        let def = "aaaaaaaa-2222-3333-4444-555555555555";
        let mut log = "Build(123)\nBranch: sc-alpha-5.0.0\n".to_string();
        for n in 0..201 {
            let id = format!("{n:08}-2222-3333-4444-555555555555");
            log.push_str(&format!("missionId [{id}], contractDefinitionId[{def}]\n<MissionShared> ownerId[345678901234] - missionId[{id}]\n<2026-01-03T00:00:00.000Z> <EndMission> MissionId[{id}] Player[Ada] PlayerId[1] CompletionType[Complete]\n"));
        }
        std::fs::write(dir.path().join("Game.log"), log).unwrap();
        let (tx, _rx) = async_channel::unbounded();
        let open = |api| {
            Worker::new(
                Arc::new(api),
                "fixture".into(),
                serde_json::from_value(json!({"id":"pilot-1","handle":"Ada","display_name":"Ada"}))
                    .unwrap(),
                dir.path().to_str().unwrap().into(),
                tx.clone(),
            )
        };
        let editions = json!([{"version":version,"published_at":"v1"}]);
        let (api, server) = fixture(vec![
            MockResponse::ok(editions.clone()),
            MockResponse::ok(
                json!({"version":version,"missions":{(def):{"rewards":[{"amount":42,"scope":"Guild","faction_uuid":"test"}]}}}),
            ),
            MockResponse::ok(json!({"changed":true,"participant_counts":true})),
            MockResponse::empty(503),
        ]);
        let mut worker = open(api);
        assert!(worker.run_at(dir.path(), false).is_err());
        let calls = server.join().unwrap();
        assert_eq!(calls[2].body["events"].as_array().unwrap().len(), 200);
        assert_eq!(
            worker
                .local_totals(&worker.history.as_ref().unwrap().pending())
                .values()
                .copied()
                .sum::<f64>(),
            21.0
        );
        drop(worker);
        let (api, server) = fixture(vec![editions, json!({"changed":false})]);
        let mut worker = open(api);
        assert!(worker.run_at(dir.path(), false).is_err());
        server.join().unwrap();
        drop(worker);
        let (api, server) = fixture(vec![
            json!([{"version":version,"published_at":"v1"}]),
            json!({"changed":false,"participant_counts":true}),
        ]);
        let mut worker = open(api);
        worker.run_at(dir.path(), false).unwrap();
        worker.run_at(dir.path(), false).unwrap();
        let retry = server.join().unwrap();
        assert_eq!(retry[0].path, "/v1/reputations/catalog/versions");
        assert_eq!(retry[1].path, "/v1/reputations/sync");
        assert_eq!(retry[1].body, calls[3].body);
        assert_eq!(retry[1].body["events"][0]["participant_count"], 2);
        assert!(!retry[1].body.to_string().contains("345678901234"));
        assert!(!retry[1].body.to_string().contains("Ada"));
    }
}
