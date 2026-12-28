//! Local, resumable mission journal. No log lines or player identifiers leave this module.
use crate::{inventory, storage};
mod labels;
mod roster;
use roster::Roster;
#[cfg(test)]
mod tests;
pub use labels::Labels;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::SystemTime,
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Event {
    pub mission: String,
    pub definition: Option<String>,
    pub version: String,
    pub at: String,
    pub outcome: String,
    pub shared: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub participant_count: Option<u32>,
}

#[derive(Default, Serialize, Deserialize)]
struct Cursor {
    modified: Option<SystemTime>,
    offset: u64,
    fingerprint: u64,
    build: String,
    branch: String,
    #[serde(default)]
    character: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
pub struct History {
    cursors: HashMap<PathBuf, Cursor>,
    definitions: HashMap<String, String>,
    shared: HashSet<String>,
    #[serde(default)]
    rosters: HashMap<String, Roster>,
    #[serde(default)]
    indexed_participants: bool,
    #[serde(default)]
    indexed_characters: bool,
    // Login names stay in the local index. EndMission also mentions other
    // players, so it is never used to discover a character.
    #[serde(default)]
    characters: HashSet<String>,
    #[serde(default)]
    inferred: HashSet<String>,
    #[serde(default)]
    saw_mission: bool,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    candidates: HashMap<String, Event>,
    events: HashMap<String, Event>,
    pending: HashSet<String>,
    #[serde(skip)]
    dirty: bool,
}

fn field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    Some(line.split_once(key)?.1.split_once(']')?.0)
}

fn uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

fn fingerprint(file: &mut File, offset: u64) -> io::Result<u64> {
    let mut buffer = [0; 128];
    let mut hash = 0xcbf29ce484222325u64;
    let n = offset.min(128) as usize;
    for start in [0, offset - n as u64] {
        file.seek(SeekFrom::Start(start))?;
        file.read_exact(&mut buffer[..n])?;
        for b in &buffer[..n] {
            hash = (hash ^ u64::from(*b)).wrapping_mul(0x100000001b3);
        }
    }
    Ok(hash)
}

impl History {
    pub fn mission_count(&self) -> usize {
        if self.characters.len() > 1 {
            self.events.len().saturating_sub(self.inferred.len())
        } else {
            self.events.len()
        }
    }

    pub fn using_character(&self) -> bool {
        !self.inferred.is_empty() && self.inferred.len() == self.events.len()
    }

    pub fn ambiguous_character(&self) -> bool {
        self.characters.len() > 1 && self.mission_count() == 0
    }

    pub fn saw_mission(&self) -> bool {
        self.saw_mission
    }

    pub fn requeue(&mut self) {
        self.pending.extend(self.events.keys().cloned());
        self.dirty = true;
    }

    pub fn load(path: &Path) -> io::Result<Self> {
        Ok(storage::read_json(path)?.unwrap_or_default())
    }

    pub fn save(&mut self, path: &Path) -> io::Result<()> {
        if self.dirty {
            storage::write_json(path, self)?;
            self.dirty = false;
        }
        Ok(())
    }

    pub fn pending(&self) -> Vec<Event> {
        let mut events: Vec<_> = self
            .pending
            .iter()
            // A later login can make a previously inferred match ambiguous
            // while its batch is still waiting for a retry.
            .filter(|id| self.characters.len() <= 1 || !self.inferred.contains(*id))
            .filter_map(|id| self.events.get(id).cloned())
            .collect();
        events.sort_by(|a, b| a.at.cmp(&b.at).then(a.mission.cmp(&b.mission)));
        events
    }

    pub fn acknowledge(&mut self, events: &[Event]) {
        for e in events {
            if self.events.get(&e.mission) == Some(e) {
                self.dirty |= self.pending.remove(&e.mission);
            }
        }
    }

    pub fn scan(
        &mut self,
        folder: &Path,
        handle: &str,
        mut progress: impl FnMut(usize, usize) -> bool,
    ) -> io::Result<usize> {
        let live = inventory::find_live(folder).map_err(io::Error::other)?;
        // Replay available archives once, retaining events from deleted logs and unacknowledged lots.
        if !self.indexed_participants || !self.indexed_characters {
            self.cursors.clear();
            self.indexed_participants = true;
            self.indexed_characters = true;
            self.dirty = true;
        }
        let current = inventory::current_log(&live);
        let mut files = vec![];
        let mut errors = 0;
        match fs::read_dir(live.join("logbackups")) {
            Ok(entries) => {
                for entry in entries {
                    let Ok(entry) = entry else {
                        errors += 1;
                        continue;
                    };
                    let p = entry.path();
                    if p.extension().is_some_and(|s| s.eq_ignore_ascii_case("log")) {
                        files.push(p);
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(_) => errors += 1,
        }
        files.sort();
        if current.is_file() {
            files.push(current.clone());
        }
        let total = files.len();
        for (i, p) in files.into_iter().enumerate() {
            if !progress(i, total) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            if self.read_file(&p, p == current, handle).is_err() {
                errors += 1;
            }
        }
        // Decide only after reading *all* archives. A second login or a direct
        // handle match can occur in a later file. Keep candidates across IO errors.
        if self.characters.len() != 1 || (!self.events.is_empty() && !self.using_character()) {
            self.candidates.clear();
        } else if errors == 0 && !self.candidates.is_empty() {
            for (id, event) in self.candidates.drain() {
                if !self.events.contains_key(&id) {
                    self.inferred.insert(id.clone());
                    self.pending.insert(id.clone());
                    self.events.insert(id, event);
                }
            }
            self.dirty = true;
        }
        for (id, event) in &mut self.events {
            let definition = self.definitions.get(id);
            let shared = self.shared.contains(id);
            let count = self
                .rosters
                .get(id)
                .and_then(|r| r.count(&event.at, shared));
            if event.definition.as_ref() != definition
                || shared != event.shared
                || count != event.participant_count
            {
                event.definition = definition.cloned();
                event.shared = shared;
                event.participant_count = count;
                self.pending.insert(id.clone());
                self.dirty = true;
            }
        }
        Ok(errors)
    }

    fn read_file(&mut self, path: &Path, current: bool, handle: &str) -> io::Result<()> {
        let meta = path.metadata()?;
        let modified = meta.modified().ok();
        if !current
            && modified.is_some()
            && self
                .cursors
                .get(path)
                .is_some_and(|c| c.modified == modified && c.offset == meta.len())
        {
            return Ok(());
        }
        let mut f = File::open(path)?;
        let mut cursor = self.cursors.remove(path).unwrap_or_default();
        if cursor.offset > meta.len()
            || (cursor.offset > 0 && fingerprint(&mut f, cursor.offset)? != cursor.fingerprint)
        {
            cursor = Cursor::default();
        }
        if cursor.offset == meta.len() && cursor.modified == modified {
            self.cursors.insert(path.to_owned(), cursor);
            return Ok(());
        }
        f.seek(SeekFrom::Start(cursor.offset))?;
        let mut reader = BufReader::with_capacity(65536, (&mut f).take(meta.len() - cursor.offset));
        let mut buf = Vec::new();
        loop {
            buf.clear();
            let n = reader.read_until(b'\n', &mut buf)?;
            if n == 0 || (current && !buf.ends_with(b"\n")) {
                break;
            }
            cursor.offset += n as u64;
            if let Ok(line) = std::str::from_utf8(&buf) {
                self.parse(&mut cursor, line, handle);
            }
        }
        cursor.modified = modified;
        cursor.fingerprint = fingerprint(&mut f, cursor.offset)?;
        self.cursors.insert(path.to_owned(), cursor);
        self.dirty = true;
        Ok(())
    }

    fn parse(&mut self, c: &mut Cursor, line: &str, handle: &str) {
        if c.build.is_empty()
            && let Some((_, tail)) = line.split_once("Build(")
            && let Some((build, _)) = tail.split_once(')')
            && build.bytes().all(|b| b.is_ascii_digit())
        {
            c.build = build.to_owned();
        }
        if c.branch.is_empty()
            && let Some((_, tail)) = line.split_once("Branch: sc-alpha-")
        {
            c.branch = tail
                .chars()
                .take_while(|ch| ch.is_ascii_digit() || *ch == '.')
                .collect();
        }
        if line.contains("<AccountLoginCharacterStatus_Character>") {
            c.character = line
                .split_once(" - name ")
                .and_then(|(_, tail)| tail.split_once(" - state STATE_CURRENT"))
                .map(|(name, _)| name.trim().to_ascii_lowercase())
                .filter(|name| !name.is_empty());
            if let Some(name) = &c.character {
                self.characters.insert(name.clone());
            }
        } else if line.contains("contractDefinitionId") {
            if let (Some(id), Some(def)) = (
                field(line, "missionId [").or_else(|| field(line, "missionId[")),
                field(line, "contractDefinitionId[")
                    .or_else(|| field(line, "contractDefinitionId [")),
            ) && uuid(id)
                && uuid(def)
            {
                self.definitions
                    .insert(id.to_ascii_lowercase(), def.to_ascii_lowercase());
            }
        } else if line.contains("<MissionShared>") || line.contains("<MissionSharedOnMessaged>") {
            if let Some(id) = field(line, "missionId[").filter(|s| uuid(s)) {
                self.shared.insert(id.to_ascii_lowercase());
                self.rosters
                    .entry(id.to_ascii_lowercase())
                    .or_default()
                    .share(line);
            }
        } else if line.contains("<PlayerJoined>")
            || line.contains("<PlayerLeft>")
            || line.contains("<MissionEnded>")
        {
            if let Some(id) = line
                .split_once("mission_id ")
                .and_then(|(_, tail)| tail.split_whitespace().next())
                .filter(|s| uuid(s))
            {
                self.rosters
                    .entry(id.to_ascii_lowercase())
                    .or_default()
                    .observe(line);
            }
        } else if line.contains("<EndMission>") {
            self.saw_mission = true;
            let Some(player) = field(line, "Player[") else {
                return;
            };
            if c.character
                .as_deref()
                .is_some_and(|name| !player.eq_ignore_ascii_case(name))
            {
                return;
            }
            let direct = !handle.is_empty() && player.eq_ignore_ascii_case(handle);
            if !direct && (self.characters.len() != 1 || c.character.is_none()) {
                return;
            }
            let Some(id) = field(line, "MissionId[").filter(|s| uuid(s)) else {
                return;
            };
            let Some((time, _)) = line.strip_prefix('<').and_then(|s| s.split_once('>')) else {
                return;
            };
            if c.build.is_empty()
                || c.branch.split('.').count() != 3
                || time.len() != 24
                || !time.ends_with('Z')
            {
                return;
            }
            let outcome = match field(line, "CompletionType[") {
                Some("Complete") => "complete",
                Some("Fail") => "fail",
                Some("Abandon") => "abandon",
                _ => "unknown",
            };
            let mission = id.to_ascii_lowercase();
            self.rosters
                .entry(mission.clone())
                .or_default()
                .identify(line);
            let event = Event {
                mission: mission.clone(),
                definition: None,
                version: format!("{}-LIVE.{}", c.branch, c.build),
                at: time.to_owned(),
                outcome: outcome.to_owned(),
                shared: false,
                participant_count: None,
            };
            if direct {
                self.inferred.remove(&mission);
                self.events.entry(mission.clone()).or_insert_with(|| {
                    self.pending.insert(mission);
                    event
                });
            } else if !self.events.contains_key(&mission) {
                self.candidates.entry(mission).or_insert(event);
            }
        }
    }
}
