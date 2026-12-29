use std::{
    collections::HashSet,
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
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
    presence::{PlayerAlert, PresenceSnapshot, PresenceTracker, RefineryCompletion},
    storage,
};
use notify::{EventKind, RecursiveMode, Watcher};
use same_file::Handle;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Detection {
    Off,
    LiveOnly,
    WithHistory,
    FullHistory,
}

impl Detection {
    fn reads_history(self) -> bool {
        matches!(self, Self::WithHistory | Self::FullHistory)
    }
}

pub enum Event {
    Presence(PresenceSnapshot),
    LogShard(String),
    RefineryCompleted(RefineryCompletion),
    PlayerAlert {
        kind: PlayerAlert,
        occurred_at: String,
        historical: bool,
    },
    Status(String),
    History {
        full_scan_complete: bool,
        keys: Vec<String>,
        catalog: Arc<Catalog>,
    },
    Acquisition {
        serial: u64,
        label: String,
        key: Option<String>,
        catalog: Arc<Catalog>,
        revisited: bool,
    },
}

// Odd generations pause log positions. A generation change invalidates pending
// jumps even if telemetry connected and disconnected between two log lines.
#[derive(Default)]
struct LogPositions(AtomicU64);

impl LogPositions {
    fn generation(&self) -> u64 {
        self.0.load(Ordering::Acquire)
    }

    fn set_enabled(&self, enabled: bool) {
        if self.generation().is_multiple_of(2) != enabled {
            self.0.fetch_add(1, Ordering::Release);
        }
    }
}

/// Dropping the session stops both the file listener and recipe identification.
pub struct Monitor {
    stop: Arc<AtomicBool>,
    positions: Arc<LogPositions>,
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

impl Monitor {
    pub fn start(
        folder: String,
        detection: Detection,
        track_positions: bool,
        emit: impl Fn(Event) + Send + Sync + 'static,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let positions = Arc::new(LogPositions::default());
        positions.set_enabled(track_positions);
        let mode = positions.clone();
        std::thread::spawn(move || {
            let result = storage::app_data_dir()
                .map_err(|e| e.to_string())
                .and_then(|root| run(Path::new(&folder), &root, detection, &stopped, &mode, &emit));
            if let Err(message) = result {
                emit(Event::Status(message));
            }
        });
        Self { stop, positions }
    }

    pub fn set_log_positions(&mut self, enabled: bool) {
        self.positions.set_enabled(enabled);
    }
}

fn run(
    folder: &Path,
    root: &Path,
    detection: Detection,
    stopped: &AtomicBool,
    positions: &LogPositions,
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
        let mut receiver = (detection != Detection::Off).then_some(lines);
        let mut history = Vec::new();
        // Tail fixes the initial EOF before the first callback. Loading the Wiki
        // earlier would classify acquisitions during the download as old ones.
        let mut presence: Option<PresenceTracker> = None;
        let mut last_shard = String::new();
        let mut generation = positions.generation();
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
                let current = positions.generation();
                if current != generation {
                    generation = current;
                    startup = None;
                    if let Some(tracker) = &mut presence {
                        tracker.reset_position();
                    }
                }
                let track = generation.is_multiple_of(2);
                if let Some(event) = PresenceTracker::event(&text, track) {
                    let tracker = presence.get_or_insert_with(|| PresenceTracker::new(&dir, root));
                    if !initial
                        && event.1 == "SHUDEvent_OnNotification"
                        && let Some(completion) = tracker.refinery_completion(event.2)
                    {
                        emit(Event::RefineryCompleted(completion));
                    }
                    if let Some(kind) = tracker.player_alert(event) {
                        emit(Event::PlayerAlert {
                            kind,
                            occurred_at: event.0.to_owned(),
                            historical: initial,
                        });
                    }
                    if (track
                        || matches!(
                            event.1,
                            "Join PU" | "Update Shard Id" | "Channel Disconnected"
                        ))
                        && let Some(snapshot) = tracker.apply(event)
                        && track
                        && generation == positions.generation()
                    {
                        if initial {
                            startup = Some(snapshot)
                        } else {
                            emit(Event::Presence(snapshot))
                        }
                    }
                }
                if detection != Detection::Off && text.contains("<SHUDEvent_OnNotification>") {
                    if !initial {
                        let _ = send.send(line.to_vec());
                    } else if detection.reads_history() {
                        history.push(line.to_vec());
                    }
                }
            });
            match result {
                Ok(()) => {
                    if initial || last_error.take().is_some() {
                        emit(Event::Status("Surveillance du journal active.".into()));
                    }
                    if let Some(snapshot) = startup.take()
                        && generation == positions.generation()
                    {
                        emit(Event::Presence(snapshot))
                    }
                    // Report only the final shard of a scan, even if the file
                    // contains multiple sessions before telemetry starts.
                    if let Some(tracker) = &presence
                        && tracker.shard() != last_shard
                    {
                        last_shard = tracker.shard().to_owned();
                        emit(Event::LogShard(last_shard.clone()));
                    }
                    initial = false;
                    if let Some(lines) = receiver.take() {
                        let initial_lines = std::mem::take(&mut history);
                        let dir = dir.as_path();
                        worker = Some(scope.spawn(move || {
                            identify(dir, root, lines, stopped, emit, |catalog, matcher| {
                                if !detection.reads_history() {
                                    return;
                                }
                                // Keep the live notification worker responsive during archive reads.
                                scope.spawn(move || {
                                    let full = detection == Detection::FullHistory;
                                    let (keys, complete) = history_keys(
                                        full,
                                        dir,
                                        root,
                                        initial_lines,
                                        &catalog,
                                        &matcher,
                                        stopped,
                                    );
                                    if stopped.load(Ordering::Acquire) {
                                        return;
                                    }
                                    if !complete {
                                        emit(Event::Status("Analyse des blueprints incomplète. Nouvelle tentative au prochain démarrage.".into()));
                                    }
                                    let full_scan_complete = full && complete;
                                    if !keys.is_empty() || full_scan_complete {
                                        emit(Event::History { keys, catalog, full_scan_complete });
                                    }
                                });
                            })
                        }));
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

fn backups(dir: &Path, full: bool) -> (Vec<PathBuf>, bool) {
    let entries = match fs::read_dir(dir.join("logbackups")) {
        Ok(entries) => entries,
        Err(error) => return (Vec::new(), error.kind() == io::ErrorKind::NotFound),
    };
    let mut files = Vec::new();
    let mut complete = true;
    for entry in entries {
        let Ok(entry) = entry else {
            complete = false;
            continue;
        };
        let path = entry.path();
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("log"))
        {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            complete = false;
            continue;
        };
        if meta.is_file() {
            files.push((meta.modified().ok(), path));
        }
    }
    files.sort_unstable_by(|a, b| b.cmp(a));
    if !full {
        files.truncate(5);
    }
    (files.into_iter().map(|(_, path)| path).collect(), complete)
}

fn history_keys(
    full: bool,
    dir: &Path,
    root: &Path,
    initial_lines: Vec<Vec<u8>>,
    catalog: &Catalog,
    matcher: &inventory::NotificationMatcher,
    stopped: &AtomicBool,
) -> (Vec<String>, bool) {
    let (paths, mut complete) = backups(dir, full);
    let mut labels = Vec::new();
    let mut collect = |line: &[u8]| {
        if let Ok(Some(label)) = inventory::notification(line, matcher) {
            labels.push(label);
        }
    };
    for line in initial_lines {
        collect(&line);
    }
    for path in paths {
        if stopped.load(Ordering::Acquire) {
            return (Vec::new(), false);
        }
        // Use the same bounded line reader as Game.log, without replaying presence.
        let mut tail = Tail::default();
        if tail
            .refresh(&path, true, |line| {
                if let Some(line) = line {
                    collect(line);
                }
            })
            .is_err()
            || tail.handle.is_none()
        {
            complete = false;
        }
    }
    let associations = inventory::load_recipe_associations(&root.join("blueprint-aliases.json"));
    let mut resolver = inventory::LazyResolver::new(dir, catalog, None, || {
        inventory::load_catalog_labels(&root.join("blueprint-labels.json"), catalog, true)
    });
    let mut seen = HashSet::new();
    let mut keys = Vec::new();
    for label in labels {
        if stopped.load(Ordering::Acquire) {
            break;
        }
        let Ok(name) = resolver.resolve(&label, &associations) else {
            complete = false;
            continue;
        };
        if let Some(name) = name
            && let Some(key) = catalog.canonical_key(&inventory::recipe_key(&name))
            && seen.insert(key)
        {
            keys.push(key.to_owned());
        }
    }
    (keys, complete)
}

fn identify(
    dir: &Path,
    root: &Path,
    lines: mpsc::Receiver<Vec<u8>>,
    stopped: &AtomicBool,
    emit: &(impl Fn(Event) + Sync),
    start_history: impl FnOnce(Arc<Catalog>, Arc<inventory::NotificationMatcher>),
) -> Result<(), String> {
    static SERIAL: AtomicU64 = AtomicU64::new(1);
    let cache = root.join("blueprint-categories.json");
    let labels_path = root.join("blueprint-labels.json");
    let aliases = root.join("blueprint-aliases.json");
    let load_catalog = || {
        recent_cache::<Catalog>(&cache)
            // Refresh older Wiki caches once to pick up the blueprint UUIDs.
            // load_catalog still falls back to the old cache if the Wiki is offline.
            .filter(|c| !c.names.is_empty() && (!c.recipes.is_empty() || c.item_ids.is_empty()))
            .unwrap_or_else(|| inventory::load_catalog(&cache))
    };
    let mut catalog = Arc::new(load_catalog());
    let mut waiting = Vec::new();
    let mut history = Some(start_history);
    loop {
        if stopped.load(Ordering::Acquire) {
            return Ok(());
        }
        let matcher = Arc::new(inventory::read_notification_matcher(dir, None)?);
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
            if let Some(start) = history.take() {
                start(catalog.clone(), matcher.clone());
            }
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
    fn startup_recovers_current_and_five_newest_logs_once_without_replaying_presence() {
        check_history(Detection::WithHistory);
    }

    #[test]
    fn full_history_includes_older_logs_without_replaying_presence() {
        check_history(Detection::FullHistory);
    }

    #[test]
    fn missing_backup_folder_is_empty_but_unreadable_archives_require_retry() {
        let root = tempdir().unwrap();
        assert_eq!(super::backups(root.path(), true), (Vec::new(), true));
        fs::write(root.path().join("logbackups"), "").unwrap();
        assert_eq!(super::backups(root.path(), true), (Vec::new(), false));
    }

    fn check_history(detection: Detection) {
        let root = tempdir().unwrap();
        let live = root.path().join("LIVE");
        let backups = live.join("logbackups");
        fs::create_dir_all(&backups).unwrap();
        let notice = |name: &str| {
            format!(
                "<time> [Notice] <SHUDEvent_OnNotification> Added notification \"Received Blueprint: {name}: \" [42] to queue.\n"
            )
        };
        fs::write(live.join("Game.log"), notice("Surveyor")).unwrap();
        let mut catalog = Catalog::default();
        catalog.names.insert("surveyor".into(), "Surveyor".into());
        catalog
            .categories
            .insert("surveyor industrial c".into(), "Radar".into());
        for index in 0..6 {
            let name = format!("Recipe {index}");
            catalog
                .names
                .insert(inventory::recipe_key(&name), name.clone());
            let path = backups.join(format!("backup-{}.LOG", 6 - index));
            let mut file = File::create(path).unwrap();
            writeln!(
                file,
                "<2026-12-13T21:00:09.508Z> [Notice] <Join PU> shard[pub_euw1b_13165946_510]"
            )
            .unwrap();
            write!(file, "{}{}", notice(&name), notice("Surveyor Industrial C")).unwrap();
            file.set_modified(
                SystemTime::UNIX_EPOCH + Duration::from_secs(1700000000 + index * 60),
            )
            .unwrap();
        }
        fs::write(backups.join("other.txt"), notice("Recipe 0")).unwrap();
        fs::create_dir(backups.join("folder.log")).unwrap();
        storage::write_json(&root.path().join("blueprint-categories.json"), &catalog).unwrap();
        let stopped = AtomicBool::new(false);
        let (tx, rx) = mpsc::channel();
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                run(
                    &live,
                    root.path(),
                    detection,
                    &stopped,
                    &LogPositions::default(),
                    &|e| {
                        let _ = tx.send(e);
                    },
                )
            });
            let recv = || {
                std::iter::from_fn(|| rx.recv_timeout(Duration::from_secs(5)).ok())
                    .find(|event| !matches!(event, Event::Status(_)))
            };
            let startup = recv();
            append(&live.join("Game.log"), notice("Recipe 0").as_bytes());
            let next = recv();
            stopped.store(true, Ordering::Release);
            worker.join().unwrap().unwrap();
            let Some(Event::History {
                keys,
                full_scan_complete,
                ..
            }) = startup
            else {
                panic!("Missing startup scan")
            };
            assert_eq!(full_scan_complete, detection == Detection::FullHistory);
            let mut expected = vec![
                "surveyor", "recipe 5", "recipe 4", "recipe 3", "recipe 2", "recipe 1",
            ];
            if full_scan_complete {
                expected.push("recipe 0");
            }
            assert_eq!(keys, expected);
            assert!(
                matches!(next, Some(Event::Acquisition { key: Some(key), .. }) if key == "recipe 0")
            );
        });
    }

    #[test]
    fn live_only_ignores_existing_logs_and_reports_new_acquisitions() {
        let root = tempdir().unwrap();
        let live = root.path().join("LIVE");
        fs::create_dir_all(live.join("logbackups")).unwrap();
        let notice = |name: &str| {
            format!(
                "<time> [Notice] <SHUDEvent_OnNotification> Added notification \"Received Blueprint: {name}: \" [42] to queue.\n"
            )
        };
        let log = live.join("Game.log");
        fs::write(&log, notice("Old")).unwrap();
        fs::write(live.join("logbackups/last.log"), notice("Archive")).unwrap();
        let catalog = Catalog {
            names: ["Old", "Archive", "New"]
                .into_iter()
                .map(|name| (name.to_lowercase(), name.to_owned()))
                .collect(),
            ..Default::default()
        };
        storage::write_json(&root.path().join("blueprint-categories.json"), &catalog).unwrap();
        let stopped = AtomicBool::new(false);
        let (tx, rx) = mpsc::channel();
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                run(
                    &live,
                    root.path(),
                    Detection::LiveOnly,
                    &stopped,
                    &LogPositions::default(),
                    &|e| {
                        let _ = tx.send(e);
                    },
                )
            });
            let ready = rx.recv_timeout(Duration::from_secs(5));
            append(&log, notice("New").as_bytes());
            let first = std::iter::from_fn(|| rx.recv_timeout(Duration::from_secs(5)).ok())
                .find(|e| !matches!(e, Event::Status(_)));
            stopped.store(true, Ordering::Release);
            worker.join().unwrap().unwrap();
            assert!(matches!(ready, Ok(Event::Status(_))));
            assert!(
                matches!(first, Some(Event::Acquisition { key: Some(key), .. }) if key == "new")
            );
            assert!(
                !rx.try_iter()
                    .any(|e| matches!(e, Event::History { .. } | Event::Acquisition { .. }))
            );
        });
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
    fn refinery_orders_are_live_only_even_with_log_positions_and_blueprints_off() {
        let root = tempdir().unwrap();
        let live = root.path().join("LIVE");
        fs::create_dir(&live).unwrap();
        let log = live.join("Game.log");
        let notice = |text: &str, id: u32| {
            format!(
                "<2026-01-01T10:00:00.000Z> [Notice] <SHUDEvent_OnNotification> Added notification \"{text}: \" [{id}] to queue. New queue size: 1\n"
            )
        };
        fs::write(
            &log,
            notice("Commande de raffinage accomplie à Ancienne", 1),
        )
        .unwrap();
        let first = "A Refinery Work Order has been Completed at Station A";
        let second = "3 Ordre(s) de raffinage terminé(s) à Station B";
        let stop = AtomicBool::new(false);
        let positions = LogPositions::default();
        positions.set_enabled(false);
        let (tx, rx) = mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                run(
                    &live,
                    root.path(),
                    Detection::Off,
                    &stop,
                    &positions,
                    &|event| tx.send(event).unwrap(),
                )
                .unwrap()
            });
            let recv = || rx.recv_timeout(Duration::from_secs(5));
            let ready = recv();
            append(&log, format!(
                "{}<2026-01-01T10:00:00.000Z>    \"{first}: \" [2]\n\
                <2026-01-01T10:00:00.000Z> [Notice] <UpdateNotificationItem> Notification \"{first}: \" [2], Action: Remove\n{}",
                notice(first, 2), notice(second, 3)
            ).as_bytes());
            let events = [recv(), recv()];
            stop.store(true, Ordering::Release);
            assert!(matches!(ready, Ok(Event::Status(_))));
            for (event, (orders, station)) in
                events.into_iter().zip([(1, "Station A"), (3, "Station B")])
            {
                let Ok(Event::RefineryCompleted(job)) = event else {
                    panic!("missing completion")
                };
                assert_eq!(job.orders, Some(orders));
                assert_eq!(job.station.as_deref(), Some(station));
            }
        });
    }

    #[test]
    fn distinguishes_startup_and_live_downed_hints_with_blueprints_off() {
        let root = tempdir().unwrap();
        let live = root.path().join("LIVE");
        let ini = live.join("data/Localization/de");
        fs::create_dir_all(&ini).unwrap();
        fs::write(
            ini.join("global.ini"),
            "Hints_ActorStatusDownedEnter=Hilfe anfordern!\n",
        )
        .unwrap();
        let log = live.join("Game.log");
        let hint = |time: &str| {
            format!(
                "<2026-12-13T{time}Z> [Notice] <SHUDEvent_OnNotification> Added notification \"Titel: Hilfe anfordern!\" [4] to queue.\n"
            )
        };
        fs::write(&log, format!(
            "<2026-12-13T21:00:00Z> [Notice] <AccountLoginCharacterStatus_Character> Character: createdAt 1 - name Ada - state STATE_CURRENT\n\
             <2026-12-13T21:00:01Z> [Notice] <ContextEstablisherTaskFinished> gamerules=\"SC_Default\"\n{}",
            hint("21:00:10")
        )).unwrap();
        let stop = AtomicBool::new(false);
        let (tx, rx) = mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                run(
                    &live,
                    root.path(),
                    Detection::Off,
                    &stop,
                    &LogPositions::default(),
                    &|e| tx.send(e).unwrap(),
                )
                .unwrap()
            });
            let recv = || rx.recv_timeout(Duration::from_secs(5));
            let old = recv();
            let ready = recv();
            append(&log, hint("21:04:10").as_bytes());
            let new = recv();
            append(&log, b"<2026-12-13T21:04:11Z> [Notice] <[ActorState] Dead> [ACTOR STATE] Actor 'Ada' [42] ejected from zone 'ship'\n");
            let death = recv();
            stop.store(true, Ordering::Release);
            assert!(matches!(
                old,
                Ok(Event::PlayerAlert {
                    kind: PlayerAlert::Incapacitation,
                    historical: true,
                    ..
                })
            ));
            assert!(matches!(ready, Ok(Event::Status(_))));
            assert!(matches!(
                death,
                Ok(Event::PlayerAlert {
                    kind: PlayerAlert::Death,
                    historical: false,
                    ..
                })
            ));
            assert!(
                matches!(new, Ok(Event::PlayerAlert { kind: PlayerAlert::Incapacitation, occurred_at, historical: false })
                if occurred_at == "2026-12-13T21:04:10Z")
            );
        });
    }

    #[test]
    fn telemetry_pauses_only_log_positions_and_resumes_without_replaying() {
        let root = tempdir().unwrap();
        let live = root.path().join("LIVE");
        fs::create_dir(&live).unwrap();
        seed_locations(root.path());
        let log = live.join("Game.log");
        let inventory = "<2026-12-13T21:00:05Z> [Notice] <RequestLocationInventory> Location[Stanton2_Orison]\n";
        let death = "<2026-12-13T21:00:04Z> [Notice] <[ActorState] Dead> Actor 'Ada' [42]\n";
        fs::write(&log, format!(concat!(
            "<2026-12-13T21:00:00Z> [Notice] <AccountLoginCharacterStatus_Character> Character: createdAt 1 - name Ada - state STATE_CURRENT\n",
            "<2026-12-13T21:00:01Z> [Notice] <ContextEstablisherTaskFinished> gamerules=\"SC_Default\"\n",
            "<2026-12-13T21:00:02Z> [Notice] <Join PU> shard[old]\n",
            "{}"
        ), inventory)).unwrap();
        let stop = AtomicBool::new(false);
        let positions = LogPositions::default();
        positions.set_enabled(false);
        let (tx, rx) = mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                run(
                    &live,
                    root.path(),
                    Detection::Off,
                    &stop,
                    &positions,
                    &|e| tx.send(e).unwrap(),
                )
                .unwrap()
            });
            let recv = || rx.recv_timeout(Duration::from_secs(5));
            let ready = recv();
            let initial_shard = recv();
            append(&log, format!("{inventory}{death}").as_bytes());
            let alert = recv();
            append(&log, b"<2026-12-13T21:00:06Z> [Notice] <Update Shard Id> New Shard Id: new. Old Shard Id: old.\n");
            let moved = recv();
            positions.set_enabled(true);
            append(&log, inventory.as_bytes());
            let resumed = recv();
            append(
                &log,
                b"<2026-12-13T21:00:08Z> [Notice] <Channel Disconnected> SC_Default\n",
            );
            let disconnected = recv();
            stop.store(true, Ordering::Release);
            assert!(matches!(ready, Ok(Event::Status(_))));
            assert!(matches!(initial_shard, Ok(Event::LogShard(s)) if s == "old"));
            assert!(matches!(moved, Ok(Event::LogShard(s)) if s == "new"));
            assert!(matches!(disconnected, Ok(Event::LogShard(s)) if s.is_empty()));
            assert!(matches!(
                alert,
                Ok(Event::PlayerAlert {
                    kind: PlayerAlert::Death,
                    ..
                })
            ));
            assert!(
                matches!(resumed, Ok(Event::Presence(s)) if s.shard == "new" && s.position.location_name == "Orison")
            );
        });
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
            scope.spawn(|| {
                run(
                    &live,
                    root.path(),
                    Detection::Off,
                    &stop,
                    &LogPositions::default(),
                    &|e| tx.send(e).unwrap(),
                )
                .unwrap()
            });
            let first = rx.recv_timeout(Duration::from_secs(5));
            let second = rx.recv_timeout(Duration::from_secs(5));
            let shard = rx.recv_timeout(Duration::from_secs(5));
            append(&log,b"<2026-12-13T22:00:09.508Z> [Notice] <Update Shard Id> New Shard Id: pub_use1b_13165946_260. Old\n");
            let third = rx.recv_timeout(Duration::from_secs(5));
            stop.store(true, Ordering::Release);
            assert!(matches!(first, Ok(Event::Status(_))));
            let Ok(Event::Presence(initial)) = second else {
                panic!()
            };
            assert_eq!(initial.updated_at, "2026-12-13T21:00:50.243Z");
            assert_eq!(initial.position.location_name, "Orison");
            assert_eq!(initial.position.system_name, "Stanton");
            assert_eq!(initial.shard, "pub_euw1b_13165946_510");
            assert!(matches!(shard, Ok(Event::LogShard(s)) if s == initial.shard));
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
                run(
                    &live,
                    root.path(),
                    Detection::WithHistory,
                    &stop,
                    &LogPositions::default(),
                    &|e| {
                        let _ = tx.send(e);
                    },
                )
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
