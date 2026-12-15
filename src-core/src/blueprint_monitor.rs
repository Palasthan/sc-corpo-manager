use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant, SystemTime},
};

pub use crate::inventory::Catalog;
use crate::{
    inventory,
    presence::{PresenceSnapshot, PresenceTracker},
    storage,
};
use notify::{EventKind, RecursiveMode, Watcher};
use same_file::Handle;

pub enum Event {
    Presence(PresenceSnapshot),
    Status(String),
    Acquisition {
        serial: u64,
        label: String,
        key: Option<String>,
        catalog: Arc<Catalog>,
        revisited: bool,
    },
}

/// Dropping the session stops both the file listener and recipe identification.
pub struct Monitor(Arc<AtomicBool>);

impl Drop for Monitor {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

impl Monitor {
    pub fn start(
        folder: String,
        detect_blueprints: bool,
        emit: impl Fn(Event) + Send + Sync + 'static,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        std::thread::spawn(move || {
            let result = storage::app_data_dir()
                .map_err(|e| e.to_string())
                .and_then(|root| {
                    run(
                        Path::new(&folder),
                        &root,
                        detect_blueprints,
                        &stopped,
                        &emit,
                    )
                });
            if let Err(message) = result {
                emit(Event::Status(message));
            }
        });
        Self(stop)
    }
}

fn run(
    folder: &Path,
    root: &Path,
    detect_blueprints: bool,
    stopped: &AtomicBool,
    emit: &(impl Fn(Event) + Sync),
) -> Result<(), String> {
    let dir = inventory::find_live(folder)?;
    let (wake, wakes) = mpsc::sync_channel(1);
    let signal = wake.clone();
    let mut watcher = notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
        if result.map_or(true, |e| {
            !matches!(e.kind, EventKind::Access(_))
                && (e.need_rescan()
                    || e.paths.iter().any(|p| {
                        p.file_name()
                            .is_some_and(|n| n.eq_ignore_ascii_case("game.log"))
                    }))
        }) {
            let _ = signal.try_send(());
        }
    })
    .ok();
    // Metadata reconciliation also covers an unavailable native watcher.
    if let Some(w) = &mut watcher {
        let _ = w.watch(&dir, RecursiveMode::NonRecursive);
    }
    let mut tail = Tail::default();
    let mut initial = true;
    let (send, lines) = mpsc::channel();
    std::thread::scope(|scope| {
        let mut worker = None;
        let mut receiver = detect_blueprints.then_some(lines);
        // Tail fixes the initial EOF before the first callback. Loading the Wiki
        // earlier would classify acquisitions during the download as old ones.
        let mut presence: Option<PresenceTracker> = None;
        let mut startup = None;
        let mut last_error = None;
        while !stopped.load(Ordering::Acquire) {
            let result = tail.refresh(&inventory::current_log(&dir), initial, |line| {
                let Some(line) = line else {
                    if let Some(tracker) = &mut presence {
                        tracker.on_file_reset();
                    }
                    return;
                };
                let text = String::from_utf8_lossy(line);
                if let Some(event) = PresenceTracker::event(&text)
                    && let Some(snapshot) = presence
                        .get_or_insert_with(|| PresenceTracker::new(&dir, root))
                        .apply(event)
                {
                    if initial {
                        startup = Some(snapshot)
                    } else {
                        emit(Event::Presence(snapshot))
                    }
                }
                if !initial && detect_blueprints && text.contains("<SHUDEvent_OnNotification>") {
                    let _ = send.send(line.to_vec());
                }
            });
            match result {
                Ok(()) => {
                    if initial || last_error.take().is_some() {
                        emit(Event::Status("Surveillance du journal active.".into()));
                    }
                    if let Some(snapshot) = startup.take() {
                        emit(Event::Presence(snapshot))
                    }
                    initial = false;
                    if let Some(lines) = receiver.take() {
                        worker = Some(scope.spawn(|| identify(&dir, root, lines, stopped, emit)));
                    }
                }
                Err(error) if last_error != Some(error.kind()) => {
                    last_error = Some(error.kind());
                    emit(Event::Status(format!(
                        "Lecture du journal en attente · {error}"
                    )));
                }
                Err(_) => {}
            }
            if wakes.recv_timeout(Duration::from_secs(2)).is_ok() {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        drop(send);
        let Some(identify) = worker else {
            return Ok(());
        };
        identify
            .join()
            .map_err(|_| "Identification des blueprints interrompue.")?
    })
}

const CHECKPOINT: usize = 64;
const MAX_LINE: usize = 64 * 1024;

#[derive(Default)]
struct Tail {
    handle: Option<Handle>,
    offset: u64,
    checkpoint: Vec<u8>,
    modified: Option<SystemTime>,
    fragment: Vec<u8>,
    skip_line: bool,
}

impl Tail {
    fn refresh(
        &mut self,
        path: &Path,
        initial: bool,
        mut emit: impl FnMut(Option<&[u8]>),
    ) -> io::Result<()> {
        let next = match File::open(path).and_then(Handle::from_file) {
            Ok(handle) => Some(handle),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        if next != self.handle {
            self.drain(&mut emit)?;
            emit(None);
            *self = Self {
                handle: next,
                ..Self::default()
            };
        }
        self.drain(&mut emit)?;
        if initial && !self.fragment.is_empty() {
            // Never replay an old, incomplete HUD notification as a live acquisition.
            self.fragment.clear();
            self.skip_line = true;
        }
        Ok(())
    }

    fn drain(&mut self, emit: &mut impl FnMut(Option<&[u8]>)) -> io::Result<()> {
        let Some(handle) = &mut self.handle else {
            return Ok(());
        };
        let file = handle.as_file_mut();
        let meta = file.metadata()?;
        let modified = meta.modified().ok();
        if self.offset == meta.len() && self.modified == modified {
            return Ok(());
        }
        // Detect truncation followed by a rewrite past the old offset between two wakes.
        let mut reset = meta.len() < self.offset;
        if !reset && !self.checkpoint.is_empty() {
            let n = self.checkpoint.len();
            file.seek(SeekFrom::Start(self.offset - n as u64))?;
            let mut probe = [0; CHECKPOINT];
            reset = file.read(&mut probe[..n])? != n || probe[..n] != self.checkpoint;
        }
        if reset {
            emit(None);
            self.fragment.clear();
            self.checkpoint.clear();
            self.skip_line = false;
            self.offset = 0;
        }
        file.seek(SeekFrom::Start(self.offset))?;
        let mut buffer = [0u8; 64 * 1024];
        let mut reader = file.take(meta.len().saturating_sub(self.offset));
        loop {
            let n = reader.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            let bytes = &buffer[..n];
            self.offset += n as u64;
            let preserve = self
                .checkpoint
                .len()
                .saturating_sub(CHECKPOINT.saturating_sub(n));
            self.checkpoint.drain(..preserve);
            self.checkpoint
                .extend_from_slice(&bytes[n.saturating_sub(CHECKPOINT)..]);
            for piece in bytes.split_inclusive(|&b| b == b'\n') {
                if self.fragment.len() + piece.len() > MAX_LINE {
                    self.fragment.clear();
                    self.skip_line = true;
                }
                if !self.skip_line {
                    self.fragment.extend_from_slice(piece);
                }
                if piece.ends_with(b"\n") {
                    if !self.skip_line {
                        emit(Some(&self.fragment));
                    }
                    self.fragment.clear();
                    self.skip_line = false;
                }
            }
        }
        self.modified = modified;
        Ok(())
    }
}

fn identify(
    dir: &Path,
    root: &Path,
    lines: mpsc::Receiver<Vec<u8>>,
    stopped: &AtomicBool,
    emit: &(impl Fn(Event) + Sync),
) -> Result<(), String> {
    static SERIAL: AtomicU64 = AtomicU64::new(1);
    let cache = root.join("blueprint-categories.json");
    let labels_path = root.join("blueprint-labels.json");
    let aliases = root.join("blueprint-aliases.json");
    let load_catalog = || {
        recent_cache::<Catalog>(&cache)
            .filter(|c| !c.names.is_empty())
            .unwrap_or_else(|| inventory::load_catalog(&cache))
    };
    let mut catalog = Arc::new(load_catalog());
    let mut waiting = Vec::new();
    loop {
        if stopped.load(Ordering::Acquire) {
            return Ok(());
        }
        let matcher = inventory::read_notification_matcher(dir, None)?;
        let offline = catalog.names.is_empty();
        let publish = |serial, label: String, revisited| {
            let key = inventory::exact_catalog_match(&label, &catalog)
                .or_else(|| {
                    let associations = inventory::load_recipe_associations(&aliases);
                    inventory::resolve_recipe_lazy(dir, &label, &catalog, &associations, || {
                        inventory::load_catalog_labels(&labels_path, &catalog, true)
                    })
                })
                .and_then(|name| {
                    catalog
                        .canonical_key(&inventory::recipe_key(&name))
                        .map(str::to_owned)
                });
            emit(Event::Acquisition {
                serial,
                label,
                key,
                catalog: catalog.clone(),
                revisited,
            });
        };
        if !offline {
            for (serial, label) in waiting.drain(..) {
                publish(serial, label, true);
            }
        }
        emit(Event::Status(
            if offline {
                "Référentiel Wiki indisponible. Identification en attente."
            } else {
                "Surveillance du journal active."
            }
            .into(),
        ));
        let mut retry = Instant::now() + Duration::from_secs(60);
        loop {
            let line = if offline {
                match lines.recv_timeout(retry.saturating_duration_since(Instant::now())) {
                    Ok(line) => Some(line),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                }
            } else {
                match lines.recv() {
                    Ok(line) => Some(line),
                    Err(_) => return Ok(()),
                }
            };
            if stopped.load(Ordering::Acquire) {
                return Ok(());
            }
            if let Some(line) = line
                && let Ok(Some(label)) = inventory::notification(&line, &matcher)
            {
                let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
                if offline {
                    waiting.push((serial, label.clone()));
                }
                publish(serial, label, false);
            }
            if offline && Instant::now() >= retry {
                let refreshed = load_catalog();
                if !refreshed.names.is_empty() {
                    catalog = Arc::new(refreshed);
                    break;
                }
                retry = Instant::now() + Duration::from_secs(60);
            }
        }
    }
}

fn recent_cache<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let age = path.metadata().ok()?.modified().ok()?.elapsed().ok()?;
    (age < Duration::from_secs(24 * 3600))
        .then(|| storage::read_json(path).ok().flatten())
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io::Write};
    use tempfile::tempdir;

    fn append(path: &Path, bytes: &[u8]) {
        fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)
            .unwrap()
            .write_all(bytes)
            .unwrap();
    }

    fn seed_locations(root: &Path) {
        storage::write_json(
            &root.join("locations-cache.json"),
            &serde_json::json!([{"name":"Orison","parent":"","system":"","label":"Orison"}]),
        )
        .unwrap();
    }

    #[test]
    fn appends_during_initial_scan_are_live_and_only_delivered_once() {
        let dir = tempdir().unwrap();
        let log = dir.path().join("Game.log");
        fs::write(&log, b"old notification\n").unwrap();
        let mut tail = Tail::default();
        tail.refresh(&log, true, |line| {
            if let Some(line) = line {
                assert_eq!(line, b"old notification\n");
                append(&log, b"new notification\n");
            }
        })
        .unwrap();
        let mut live = Vec::new();
        for _ in 0..2 {
            tail.refresh(&log, false, |line| live.extend_from_slice(line.unwrap()))
                .unwrap();
        }
        assert_eq!(live, b"new notification\n");
    }

    #[test]
    fn follows_appends_partial_utf8_truncation_and_replacement() {
        let dir = tempdir().unwrap();
        let log = dir.path().join("game.log");
        fs::write(&log, b"old\npartial").unwrap();
        let mut tail = Tail::default();
        let mut received = Vec::new();
        let mut poll = |initial| {
            tail.refresh(&log, initial, |line| {
                if !initial && let Some(line) = line {
                    received.push(line.to_vec())
                }
            })
            .unwrap()
        };
        poll(true);
        append(&log, b" old data\nnew \xc3");
        poll(false);
        append(&log, b"\xa9\n");
        poll(false);
        poll(false);
        fs::write(&log, b"short\n").unwrap();
        poll(false);
        fs::write(&log, b"same file rewritten past offset\n").unwrap();
        poll(false);
        append(&log, b"before rotation\nfragment");
        fs::rename(&log, dir.path().join("backup.log")).unwrap();
        fs::write(&log, b"fresh file\n").unwrap();
        poll(false);
        assert_eq!(
            received,
            [
                "new é\n",
                "short\n",
                "same file rewritten past offset\n",
                "before rotation\n",
                "fresh file\n"
            ]
            .map(|v| v.as_bytes())
        );
    }

    #[test]
    fn startup_and_live_presence_without_blueprint_detection() {
        let root = tempdir().unwrap();
        let live = root.path().join("LIVE");
        fs::create_dir(&live).unwrap();
        seed_locations(root.path());
        let log = live.join("Game.log");
        fs::write(&log,concat!(
            "<2026-12-13T21:00:09.508Z> [Notice] <Join PU> shard[pub_euw1b_13165946_510]\n",
            "<2026-12-13T21:00:50.243Z> [Notice] <RequestLocationInventory> Location[Stanton2_Orison]\n",
            "<2026-12-13T21:01:50.243Z> [Notice] <SHUDEvent_OnNotification> Added notification \"Received Blueprint: Surveyor: \" [42] to queue.\n",
            "<2026-12-13T21:02:50.243Z> [Notice] <SystemQuit>\n"
        )).unwrap();
        let stop = AtomicBool::new(false);
        let (tx, rx) = mpsc::channel();
        std::thread::scope(|scope| {
            scope
                .spawn(|| run(&live, root.path(), false, &stop, &|e| tx.send(e).unwrap()).unwrap());
            let first = rx.recv_timeout(Duration::from_secs(5));
            let second = rx.recv_timeout(Duration::from_secs(5));
            append(&log,b"<2026-12-13T22:00:09.508Z> [Notice] <Update Shard Id> New Shard Id: pub_use1b_13165946_260. Old\n");
            let third = rx.recv_timeout(Duration::from_secs(5));
            stop.store(true, Ordering::Release);
            assert!(matches!(first, Ok(Event::Status(_))));
            let Ok(Event::Presence(initial)) = second else {
                panic!()
            };
            assert_eq!(initial.updated_at, "2026-12-13T21:00:50.243Z");
            assert_eq!(initial.location, "Orison");
            assert_eq!(initial.shard, "pub_euw1b_13165946_510");
            assert!(matches!(third,Ok(Event::Presence(s)) if s.shard=="pub_use1b_13165946_260"));
        });
        assert!(!root.path().join("blueprint-categories.json").exists());
    }

    #[test]
    fn starts_before_game_and_handles_duplicate_acquisitions_echoes_and_aliases() {
        let root = tempdir().unwrap();
        let live = root.path().join("LIVE");
        fs::create_dir(&live).unwrap();
        seed_locations(root.path());
        let catalog = Catalog {
            names: [("surveyor".into(), "Surveyor".into())].into(),
            categories: [("surveyor industrial c".into(), "Radar".into())].into(),
            ..Default::default()
        };
        storage::write_json(&root.path().join("blueprint-categories.json"), &catalog).unwrap();
        storage::write_json(
            &root.path().join("blueprint-labels.json"),
            &inventory::Labels::from([("item_test".into(), "Surveyor".into())]),
        )
        .unwrap();
        storage::write_json(
            &root.path().join("blueprint-aliases.json"),
            &inventory::Associations::from([("mon radar".into(), "surveyor".into())]),
        )
        .unwrap();
        let stop = AtomicBool::new(false);
        let (tx, rx) = mpsc::channel();
        std::thread::scope(|s| {
            let worker = s.spawn(|| {
                run(&live, root.path(), true, &stop, &|e| {
                    let _ = tx.send(e);
                })
            });
            // Stop even on assertion failure before joining the scoped worker.
            struct Stop<'a>(&'a AtomicBool);
            impl Drop for Stop<'_> {
                fn drop(&mut self) {
                    self.0.store(true, Ordering::Release);
                }
            }
            let _stop = Stop(&stop);
            let recv = || rx.recv_timeout(Duration::from_secs(40)).unwrap();
            assert!(matches!(recv(), Event::Status(_)));
            let write_notice = |message: &str| {
                append(&live.join("Game.log"),
                format!("<time> [Notice] <SHUDEvent_OnNotification> Added notification \"{message}: \" [42] to queue.\n").as_bytes())
            };
            write_notice("Received Blueprint: Surveyor Industrial C");
            append(
                &live.join("Game.log"),
                b"<time> <UpdateNotificationItem> \"Received Blueprint: Surveyor\" [42]\n",
            );
            write_notice("Plan Reçu : Mon radar");
            write_notice("Schémas reçu : Objet inédit");
            let mut found = Vec::new();
            while found.len() < 3 {
                if let Event::Acquisition {
                    serial,
                    label,
                    key,
                    revisited,
                    ..
                } = recv()
                {
                    assert!(!revisited);
                    found.push((serial, label, key));
                }
            }
            assert!(found.windows(2).all(|p| p[0].0 < p[1].0));
            assert_eq!(found[0].2.as_deref(), Some("surveyor"));
            assert_eq!(found[1].2.as_deref(), Some("surveyor"));
            assert_eq!((&*found[2].1, &found[2].2), ("Objet inédit", &None));
            stop.store(true, Ordering::Release);
            worker.join().unwrap().unwrap();
            assert!(
                !rx.try_iter()
                    .any(|e| matches!(e, Event::Acquisition { .. }))
            );
        });
    }
}
