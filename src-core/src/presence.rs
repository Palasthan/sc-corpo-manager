pub use crate::locations::Position;
use crate::{
    inventory,
    locations::{Locations, normalized},
    resources,
};
use regex::Regex;
use std::{
    cell::OnceCell,
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::LazyLock,
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PresenceSnapshot {
    pub telemetry: bool,
    pub shard: String,
    pub position: Position,
    pub updated_at: String,
}

pub fn format_shard(raw: &str) -> String {
    if raw.is_empty() || raw == "local_shard" {
        return "—".into();
    }
    let mut parts = raw.split('_');
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if let (Some("pub"), Some(region), Some(build), Some(number), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) && !region.is_empty()
        && digits(build)
        && digits(number)
    {
        let region = region.to_ascii_uppercase();
        let short = match region.get(..3) {
            Some(r @ ("EUW" | "USE" | "USW")) => r,
            Some("APS" | "APE" | "APN") => "APAC",
            _ if region.starts_with("AU") => "AUS",
            _ => &region,
        };
        return format!("{short} · {number}");
    }
    if raw.chars().count() > 16 {
        format!("{}…", raw.chars().take(15).collect::<String>())
    } else {
        raw.into()
    }
}

#[derive(Default)]
struct Dictionary {
    patterns: Vec<Regex>,
    downed: BTreeSet<String>,
    refinery: Vec<Regex>,
    keys: HashMap<String, String>,
    canonical: HashMap<String, String>,
    places: HashMap<String, String>,
    local: HashMap<String, String>,
}

impl Dictionary {
    fn load(dir: &Path) -> Self {
        let mut dict = Self::default();
        let mut templates = BTreeSet::new();
        let mut refinery = BTreeSet::new();
        for line in resources::read_presence_resources()
            .unwrap_or_default()
            .lines()
        {
            let Some((tagged, value)) = line.split_once('=') else {
                continue;
            };
            let Some((kind, key)) = tagged.split_once(':') else {
                continue;
            };
            match kind {
                "pattern" => inventory::push_notification_template(value, &mut templates),
                "refinery" => {
                    refinery.insert(value.to_owned());
                }
                "downed" => {
                    dict.downed
                        .insert(normalized(&inventory::HUD_TAG.replace_all(value, "")));
                }
                "location" => {
                    dict.places.insert(key.into(), value.into());
                }
                _ => {
                    if kind == "canonical" {
                        dict.canonical.insert(key.into(), value.into());
                    }
                    dict.keys
                        .entry(normalized(value))
                        .or_insert_with(|| key.into());
                }
            }
        }
        let mut paths = inventory::resource_paths(&dir.join("data/Localization"));
        // Prefer the active translation pack when multiple global.ini files coexist.
        if let Ok(cfg) = std::fs::read_to_string(dir.join("USER.cfg")) {
            if let Some(language) = cfg
                .lines()
                .rev()
                .filter_map(|line| line.split_once('='))
                .find(|(k, _)| {
                    k.trim()
                        .trim_start_matches('\u{feff}')
                        .eq_ignore_ascii_case("g_language")
                })
                .map(|(_, v)| v.trim().trim_matches('"'))
            {
                paths.sort_by_key(|p| {
                    !p.parent()
                        .and_then(Path::file_name)
                        .and_then(|n| n.to_str())
                        .is_some_and(|s| s.eq_ignore_ascii_case(language))
                });
            }
        }
        for path in paths {
            let _ = inventory::for_each_ini_file_entry(&path, |key, value| {
                let key = key.split(',').next().unwrap_or_default().trim();
                let Ok(value) = std::str::from_utf8(value) else {
                    return;
                };
                let value = value.trim();
                if value.is_empty() {
                    return;
                }
                if key.eq_ignore_ascii_case("refinery_ui_jobComplete")
                    || key.eq_ignore_ascii_case("refinery_ui_multipleJobsComplete")
                {
                    refinery.insert(value.to_owned());
                } else if key.eq_ignore_ascii_case("Hints_ActorStatusDownedEnter") {
                    dict.downed
                        .insert(normalized(&inventory::HUD_TAG.replace_all(value, "")));
                } else if key.eq_ignore_ascii_case("hud_law_EnteredJurisdiction") {
                    inventory::push_notification_template(value, &mut templates);
                } else if key
                    .get(..19)
                    .is_some_and(|s| s.eq_ignore_ascii_case("jurisdictions_name_"))
                {
                    let key = key.to_ascii_lowercase();
                    dict.keys.insert(normalized(value), key.clone());
                    dict.local
                        .entry(key.clone())
                        .or_insert_with(|| value.into());
                    dict.canonical.entry(key).or_insert_with(|| value.into());
                } else if value.len() <= 120
                    && key.contains('_')
                    && !key.to_ascii_lowercase().contains("_desc")
                    && (key.bytes().next().is_some_and(|c| c.is_ascii_uppercase())
                        || ["rr_", "stanton", "pyro", "nyx", "delamar_", "outpost_"]
                            .iter()
                            .any(|p| {
                                key.get(..p.len())
                                    .is_some_and(|v| v.eq_ignore_ascii_case(p))
                            }))
                {
                    dict.local
                        .entry(key.to_ascii_lowercase())
                        .or_insert_with(|| value.into());
                }
            });
        }
        dict.refinery = refinery
            .iter()
            .filter_map(|s| refinery_pattern(s))
            .collect();
        dict.patterns = templates
            .into_iter()
            .filter_map(|(prefix, suffix)| {
                Regex::new(&format!(
                    r"(?i)^{}(.+?){}\s*:?\s*$",
                    inventory::notification_text_pattern(&prefix),
                    inventory::notification_text_pattern(&suffix)
                ))
                .ok()
            })
            .collect();
        dict
    }

    fn jurisdiction(&self, line: &str) -> Option<&str> {
        let text = line
            .split_once("Added notification \"")?
            .1
            .split_once('"')?
            .0;
        let text = inventory::HUD_TAG.replace_all(text, "");
        self.patterns.iter().find_map(|re| {
            let captures = re.captures(text.trim())?;
            let key = self.keys.get(&normalized(&captures[1]))?;
            Some(key.as_str())
        })
    }

    fn place(&self, id: &str, localized: bool) -> (String, String) {
        let lookup = |key: &str| {
            if localized {
                self.local.get(key).or_else(|| self.places.get(key))
            } else {
                self.places.get(key).or_else(|| self.local.get(key))
            }
        };
        let id = id.strip_prefix("LOC_").unwrap_or(id);
        if let Some(ooc) = id.strip_prefix("OOC_")
            && let Some((system, tail)) = ooc.split_once('_')
            && let Some((_, name)) = tail.split_once('_')
        {
            return (name.replace('_', " "), system.into());
        }
        if let Some(route) = id
            .strip_prefix("rs_ext_")
            .and_then(|r| r.strip_suffix("_jp1"))
            && let Some((origin, dest)) = route.split_once('-')
        {
            return (
                format!("{} Gateway", system_name(dest)),
                system_name(origin),
            );
        }
        if let Some(route) = id.strip_prefix("RR_JP_")
            && let Some((i, _)) = route.char_indices().skip(1).find(|(_, c)| c.is_uppercase())
        {
            let (origin, dest) = route.split_at(i);
            let key = format!("{origin}_{dest}_JPStation").to_ascii_lowercase();
            return (
                lookup(&key)
                    .cloned()
                    .unwrap_or_else(|| format!("{dest} Gateway")),
                origin.into(),
            );
        }
        if let Some(rest) = id.strip_prefix("RR_S")
            && let Some((index, suffix)) = rest.split_once('_')
            && let Some(code) = match index {
                "1" => Some("HUR"),
                "2" => Some("CRU"),
                "3" => Some("ARC"),
                "4" => Some("MIC"),
                _ => None,
            }
        {
            return self.place(&format!("RR_{code}_{suffix}"), localized);
        }
        let id = id
            .strip_suffix("_LOC")
            .or_else(|| id.strip_suffix("_OC"))
            .unwrap_or(id);
        let lower = id.to_ascii_lowercase();
        let key = match lower.as_str() {
            "rr_hur_leo" => "stanton1_transfer",
            "rr_cru_leo" | "rs_ext_cru-leo1" => "stanton2_transfer_seraphim",
            "rr_arc_leo" => "stanton3_transfer",
            "rr_mic_leo" => "stanton4_transfer",
            "rr_p3_leo" => "rr_p3",
            "rr_p6_leo" => "rr_p6",
            "nyx_levski" => "delamar_levski",
            "grimhex" => "stanton2_housing_grimhex",
            "orison" => "stanton2_orison",
            "newbabbage" => "stanton4_newbabbage",
            s if s.starts_with("levski_all-") => "delamar_levski",
            s => s,
        };
        let mut fields = id.split('_');
        let first = fields.next().unwrap_or_default();
        let prefix = if first.eq_ignore_ascii_case("outpost") {
            fields.nth(1).unwrap_or_default()
        } else {
            first
        };
        let system = if key.starts_with("stanton")
            || ["rr_arc_", "rr_cru_", "rr_hur_", "rr_mic_"]
                .iter()
                .any(|p| key.starts_with(p))
        {
            "Stanton".into()
        } else if key.starts_with("pyro") || key.starts_with("rr_p") {
            "Pyro".into()
        } else if key.starts_with("nyx") || key.contains("_nyx_") || key.starts_with("delamar_") {
            "Nyx".into()
        } else if let Some(i) = prefix.find(|c: char| c.is_ascii_digit()) {
            system_name(&prefix[..i])
        } else {
            String::new()
        };
        let name = lookup(key).cloned().unwrap_or_else(|| {
            let parts = id.split('_').collect::<Vec<_>>();
            match parts.as_slice() {
                ["Outpost", "OLP", _, name] => format!("{name} OLP"),
                ["Outpost", "PAF", _, name, n] => format!(
                    "{name} PAF-{}",
                    match *n {
                        "1" => "I",
                        "2" => "II",
                        "3" => "III",
                        other => other,
                    }
                ),
                _ => {
                    let cleaned = id.strip_prefix("Outpost_").unwrap_or(id);
                    let cleaned = if !system.is_empty() && !lower.starts_with("rr_") {
                        cleaned.split_once('_').map_or(cleaned, |(_, tail)| tail)
                    } else {
                        cleaned
                    };
                    cleaned.replace('_', " ")
                }
            }
        });
        (name, system)
    }
}

fn system_name(code: &str) -> String {
    if code.eq_ignore_ascii_case("stan") {
        return "Stanton".into();
    }
    let mut name = code.to_owned();
    if let Some(first) = name.get_mut(..1) {
        first.make_ascii_uppercase()
    }
    name
}

fn jurisdiction_name(name: &str) -> &str {
    match name {
        "Crusader Industries" => "Crusader",
        "Hurston Dynamics" => "Hurston",
        "People's Alliance" => "Nyx",
        "Klescher Rehabilitation" => "Klescher Rehabilitation Facility",
        "Ungoverned" => "Hors juridiction",
        other => other,
    }
}

fn valid_id(id: &str, max: usize) -> bool {
    !id.is_empty()
        && id.len() <= max
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayerAlert {
    Incapacitation,
    Death,
}

#[derive(Debug, PartialEq, Eq)]
pub struct RefineryCompletion {
    pub orders: Option<u32>,
    pub station: Option<String>,
}

fn refinery_pattern(template: &str) -> Option<Regex> {
    static SLOT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"%(?:\d+\$)?(u|l?s)").unwrap());
    let clean = inventory::HUD_TAG.replace_all(template, "");
    let clean = clean.trim();
    // A placeholder alone would match unrelated HUD events.
    if !SLOT.replace_all(clean, "").contains(char::is_alphabetic) {
        return None;
    }
    let mut pattern = String::from("(?i)^");
    let mut start = 0;
    let mut has_station = false;
    for slot in SLOT.captures_iter(clean) {
        let span = slot.get(0)?;
        pattern.push_str(&inventory::notification_text_pattern(
            &clean[start..span.start()],
        ));
        pattern.push_str(if &slot[1] == "u" {
            r"(?P<count>[0-9]+)"
        } else {
            has_station = true;
            r"(?P<station>.+?)"
        });
        start = span.end();
    }
    if !has_station {
        return None;
    }
    pattern.push_str(&inventory::notification_text_pattern(&clean[start..]));
    Regex::new(&format!("{pattern}$")).ok()
}

fn hud_message(details: &str) -> Option<&str> {
    let (text, _) = details
        .trim_start()
        .strip_prefix("Added notification \"")?
        .rsplit_once("\" [")?;
    Some(text)
}

pub(crate) struct PresenceTracker {
    character: Option<String>,
    persistent_universe: bool,
    dict: Dictionary,
    wiki: OnceCell<Locations>,
    root: PathBuf,
    snapshot: PresenceSnapshot,
    pending: Option<String>,
    host_names: HashMap<u64, String>,
    last_jurisdiction: String,
    precise: bool,
}

impl PresenceTracker {
    pub(crate) fn new(dir: &Path, root: &Path) -> Self {
        Self {
            character: None,
            persistent_universe: false,
            dict: Dictionary::load(dir),
            wiki: OnceCell::new(),
            root: root.into(),
            snapshot: Default::default(),
            pending: None,
            host_names: HashMap::new(),
            last_jurisdiction: String::new(),
            precise: false,
        }
    }

    pub(crate) fn on_file_reset(&mut self) {
        self.character = None;
        self.persistent_universe = false;
        self.end_session();
    }

    pub(crate) fn shard(&self) -> &str {
        &self.snapshot.shard
    }

    fn clear_session_locations(&mut self) {
        self.pending = None;
        self.host_names.clear();
        self.last_jurisdiction.clear();
    }

    fn end_session(&mut self) {
        self.clear_session_locations();
        self.snapshot.shard.clear();
    }

    // Switching position sources does not change the player's shard.
    pub(crate) fn reset_position(&mut self) {
        self.clear_session_locations();
        self.snapshot.position = Position::default();
        self.snapshot.updated_at.clear();
        self.precise = false;
    }

    // The host can load well before the jump. Loading it is not evidence of arrival.
    fn host_name(details: &str) -> Option<(u64, &str)> {
        let (_, host) = details.split_once("Harvestable Slot Host [")?;
        let (label, suffix) = host.split_once("][")?;
        let id = suffix.split_once(']')?.0.parse::<u64>().ok()?;
        let name = label.split_once(" (")?.1.strip_suffix(')')?.trim();
        (id != 0
            && !name.is_empty()
            && !name.bytes().all(|b| b.is_ascii_digit())
            && name.encode_utf16().count() <= 140
            && !name.chars().any(char::is_control))
        .then_some((id, name))
    }

    // Reading session identity or an incapacity hint must not initiate a network lookup.
    fn wiki(&self) -> &Locations {
        self.wiki.get_or_init(|| Locations::load(&self.root))
    }

    fn position(&mut self, id: &str) -> Option<Position> {
        if !valid_id(id, 140) {
            return None;
        }
        let raw = id.strip_prefix("LOC_").unwrap_or(id);
        let raw = raw
            .strip_suffix("_LOC")
            .or_else(|| raw.strip_suffix("_OC"))
            .unwrap_or(raw);
        // Never publish an opaque entity number, even when the wiki has no match.
        let numeric = raw.bytes().all(|b| b.is_ascii_digit());
        let (name, system) = if numeric {
            (
                self.host_names.get(&raw.parse::<u64>().ok()?)?.clone(),
                String::new(),
            )
        } else {
            self.dict.place(id, false)
        };
        let mut position = self.wiki().resolve(&name, &system);
        let inferred = self.dict.canonical.values().find(|j| {
            [&position.location_name, &position.parent_name]
                .iter()
                .any(|p| normalized(p) == normalized(jurisdiction_name(j)))
        });
        self.last_jurisdiction = inferred.cloned().unwrap_or_default();
        self.precise = true;
        if !numeric {
            let (local, _) = self.dict.place(id, true);
            if local != name {
                position.location_name = local;
            }
        }
        Some(position)
    }

    fn entered(&mut self, line: &str) -> Option<Position> {
        let key = self.dict.jurisdiction(line)?;
        let jurisdiction = self.dict.canonical.get(key)?.as_str();
        let same = self.last_jurisdiction == jurisdiction;
        let unknown = self.last_jurisdiction.is_empty();
        self.last_jurisdiction = jurisdiction.into();
        if !self.snapshot.position.is_empty()
            && (same
                || (self.precise
                    && (unknown || matches!(jurisdiction, "UEE" | "Autonomous" | "Rough & Ready"))))
        {
            return None;
        }
        self.precise = false;
        let name = jurisdiction_name(jurisdiction);
        if name == "Nyx"
            || (name == "Hors juridiction" && self.snapshot.position.system_name == "Pyro")
        {
            return Some(Position {
                system_name: if name == "Nyx" { "Nyx" } else { "Pyro" }.into(),
                ..Default::default()
            });
        }
        let mut position = self.wiki().resolve(name, "");
        if let Some(local) = self.dict.local.get(key).filter(|s| *s != jurisdiction) {
            position.location_name.clone_from(local);
        }
        Some(position)
    }

    pub(crate) fn event(line: &str, track_position: bool) -> Option<(&str, &str, &str)> {
        static TIME: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?Z$").unwrap());
        let (time, body) = line
            .trim_start_matches('\u{feff}')
            .strip_prefix('<')?
            .split_once('>')?;
        let (_, event) = body.split_once('<')?;
        let (marker, details) = event.split_once('>')?;
        match marker {
            "AccountLoginCharacterStatus_Character"
            | "ContextEstablisherTaskFinished"
            | "Channel Disconnected"
            | "[ActorState] Dead"
            | "SHUDEvent_OnNotification"
            | "Join PU"
            | "Update Shard Id" => {}
            "InitializeSlotMetadata_Success"
            | "RequestLocationInventory"
            | "Show Location Inventory"
            | "Player Selected Quantum Target - Local"
            | "Quantum Drive Arrived - Arrived at Final Destination"
                if track_position => {}
            _ => return None,
        }
        if !TIME.is_match(time) {
            return None;
        }
        Some((time, marker, details))
    }

    pub(crate) fn refinery_completion(&self, details: &str) -> Option<RefineryCompletion> {
        let clean = inventory::HUD_TAG.replace_all(hud_message(details)?, "");
        let message = clean.trim().trim_end_matches(':').trim_end();
        let key = message.strip_prefix('@').unwrap_or(message);
        let single = key.eq_ignore_ascii_case("refinery_ui_jobComplete");
        if single || key.eq_ignore_ascii_case("refinery_ui_multipleJobsComplete") {
            return Some(RefineryCompletion {
                orders: single.then_some(1),
                station: None,
            });
        }
        let captures = self
            .dict
            .refinery
            .iter()
            .find_map(|re| re.captures(message))?;
        let orders = match captures.name("count") {
            Some(count) => count.as_str().parse::<u32>().ok().filter(|n| *n > 0)?,
            None => 1,
        };
        Some(RefineryCompletion {
            orders: Some(orders),
            station: Some(captures["station"].trim().to_owned()),
        })
    }

    // Death lines identify an actor explicitly, whereas HUD hints concern the local player.
    pub(crate) fn player_alert(
        &mut self,
        (_, marker, details): (&str, &str, &str),
    ) -> Option<PlayerAlert> {
        match marker {
            "AccountLoginCharacterStatus_Character" => {
                self.character = details
                    .split_once(" - name ")
                    .and_then(|(_, tail)| tail.split_once(" - state STATE_CURRENT"))
                    .map(|(name, _)| name.trim().to_owned());
            }
            "ContextEstablisherTaskFinished" => {
                if let Some((_, mode)) = details.split_once("gamerules=\"") {
                    self.persistent_universe = mode.starts_with("SC_Default\"");
                }
            }
            "Channel Disconnected" if details.contains("SC_Default") => {
                self.persistent_universe = false;
            }
            "[ActorState] Dead" if self.persistent_universe => {
                let player = self.character.as_deref()?;
                let actor = details.split_once("Actor '")?.1.split_once('\'')?.0;
                if !actor.is_empty() && actor.eq_ignore_ascii_case(player) {
                    return Some(PlayerAlert::Death);
                }
            }
            "SHUDEvent_OnNotification" if self.persistent_universe && self.character.is_some() => {
                let text = hud_message(details)?;
                let text = normalized(&inventory::HUD_TAG.replace_all(text, ""));
                if self
                    .dict
                    .downed
                    .iter()
                    .any(|hint| !hint.is_empty() && text.ends_with(hint))
                {
                    return Some(PlayerAlert::Incapacitation);
                }
            }
            _ => {}
        }
        None
    }

    pub(crate) fn apply(
        &mut self,
        (time, marker, details): (&str, &str, &str),
    ) -> Option<PresenceSnapshot> {
        match marker {
            "InitializeSlotMetadata_Success" => {
                let (id, name) = Self::host_name(details)?;
                self.host_names.insert(id, name.to_owned());
                return None;
            }
            "AccountLoginCharacterStatus_Character"
            | "ContextEstablisherTaskFinished"
            | "[ActorState] Dead" => return None,
            "Channel Disconnected" => {
                if details.contains("SC_Default") {
                    self.end_session();
                }
                return None;
            }
            "Join PU" | "Update Shard Id" => {
                let shard = if marker == "Join PU" {
                    details.split_once("shard[")?.1.split_once(']')?.0
                } else {
                    details
                        .split_once("New Shard Id:")?
                        .1
                        .split_whitespace()
                        .next()?
                        .trim_end_matches('.')
                };
                if shard == "local_shard"
                    || shard.is_empty()
                    || shard == self.snapshot.shard
                    || shard.len() > 80
                    || !shard
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
                {
                    return None;
                }
                if !self.snapshot.shard.is_empty()
                    || (marker == "Join PU" && !self.snapshot.position.is_empty())
                {
                    self.reset_position();
                }
                self.snapshot.shard = shard.into();
            }
            "Player Selected Quantum Target - Local" => {
                self.pending = details
                    .split_once("selected point ")
                    .and_then(|(_, tail)| tail.split_whitespace().next())
                    .filter(|target| {
                        ![
                            "PartyMemberMarker_",
                            "MISSION_QT_",
                            "NavPoint_Dynamic_",
                            "ObjectContainer_RestStop",
                        ]
                        .iter()
                        .any(|p| target.starts_with(p))
                            && !target.ends_with(".socpak")
                    })
                    .map(str::to_owned);
                return None;
            }
            _ => {
                let location = match marker {
                    "SHUDEvent_OnNotification" => self.entered(details)?,
                    "Quantum Drive Arrived - Arrived at Final Destination" => {
                        let id = self.pending.take()?;
                        self.position(&id)?
                    }
                    _ => {
                        let field = if marker == "RequestLocationInventory" {
                            "Location["
                        } else {
                            "location ["
                        };
                        let id = details.split_once(field)?.1.split_once(']')?.0.trim();
                        if id.is_empty() {
                            return None;
                        }
                        self.position(id)?
                    }
                };
                if location == self.snapshot.position
                    || location.is_empty()
                    || [
                        &location.location_name,
                        &location.parent_name,
                        &location.system_name,
                    ]
                    .iter()
                    .any(|name| {
                        name.encode_utf16().count() > 140 || name.chars().any(char::is_control)
                    })
                {
                    return None;
                }
                self.snapshot.position = location;
            }
        }
        self.snapshot.updated_at = time.into();
        Some(self.snapshot.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    fn tracker() -> PresenceTracker {
        let root = tempfile::tempdir().unwrap();
        let ini = root.path().join("data/Localization/de");
        fs::create_dir_all(&ini).unwrap();
        fs::write(ini.join("global.ini"),"hud_law_EnteredJurisdiction,P=<EM1>Gebiet %1$s betreten</EM1>\nJurisdictions_Name_002=Kreuzfahrer\nStanton2_Orison=Local\nTerra1_Patch=Neu\nHints_ActorStatusDownedEnter=Hilfe anfordern!\n").unwrap();
        let labels = [
            "Orison · Crusader · Stanton",
            "Crusader · Stanton",
            "Seraphim Station · Crusader · Stanton",
            "Pyro Gateway · Nyx",
            "Pyro Gateway · Stanton",
            "Sunset Mesa · Monox · Pyro",
            "Daymar · Crusader · Stanton",
        ];
        let rows = labels.map(|label| {
            let parts: Vec<_> = label.split(" · ").collect();
            serde_json::json!({"name":parts[0], "label":label,
                "parent":if parts.len() == 3 { parts[1] } else { "" }, "system":parts.last()})
        });
        crate::storage::write_json(&root.path().join("locations-cache.json"), &rows).unwrap();
        let tracker = PresenceTracker::new(root.path(), root.path());
        tracker.wiki(); // Read the fixture before the temporary directory is dropped.
        tracker
    }

    #[test]
    fn refinery_uses_bundled_and_custom_templates_and_accepts_untranslated_keys() {
        let root = tempfile::tempdir().unwrap();
        let ini = root.path().join("data/Localization/de");
        fs::create_dir_all(&ini).unwrap();
        fs::write(
            ini.join("global.ini"),
            concat!(
                "refinery_ui_jobComplete=Fertig bei <EM1>%ls</EM1>!\n",
                "refinery_ui_multipleJobsComplete,P=%2$ls hat %1$u Aufträge fertig.\n",
            ),
        )
        .unwrap();
        let tracker = PresenceTracker::new(root.path(), root.path());
        let detect = |text: &str| {
            tracker.refinery_completion(&format!(" Added notification \"{text}: \" [8] to queue."))
        };
        for (text, orders) in [
            ("Commande de raffinage accomplie à Station A", 1),
            ("2 Refinery Work Orders have been Completed at Station A", 2),
            ("Fertig bei <EM1>Station A</EM1>!", 1),
            ("Station A hat 12 Aufträge fertig.", 12),
        ] {
            assert_eq!(
                detect(text),
                Some(RefineryCompletion {
                    orders: Some(orders),
                    station: Some("Station A".into()),
                })
            );
        }
        assert_eq!(detect("@refinery_ui_jobComplete").unwrap().orders, Some(1));
        assert_eq!(
            detect("refinery_ui_multipleJobsComplete").unwrap().orders,
            None
        );
        assert!(detect("0 Refinery Work Orders have been Completed at Station A").is_none());
        assert!(
            detect("Received Blueprint: Commande de raffinage accomplie à Station A").is_none()
        );
        assert!(detect("Commande de raffinage accomplie à ").is_none());
        assert!(refinery_pattern("%ls").is_none());
        assert!(tracker.wiki.get().is_none());
    }

    #[test]
    fn only_a_local_pu_hud_hint_indicates_incapacitation() {
        let mut t = tracker();
        let login = "AccountLoginCharacterStatus_Character> Character: createdAt 1 - name Ada - state STATE_CURRENT";
        let pu = r#"ContextEstablisherTaskFinished> gamerules="SC_Default""#;
        let hint = r#"SHUDEvent_OnNotification> Added notification "Titel: Hilfe anfordern!" [4] to queue."#;
        let detect = |t: &mut PresenceTracker, event: &str| {
            let line = format!("<2026-12-13T21:00:09.508Z> [Notice] <{event}");
            t.player_alert(PresenceTracker::event(&line, true)?)
        };
        assert_eq!(detect(&mut t, pu), None);
        assert_eq!(detect(&mut t, hint), None);
        detect(&mut t, login);
        assert_eq!(detect(&mut t, hint), Some(PlayerAlert::Incapacitation));
        let english = r#"SHUDEvent_OnNotification> Added notification "Incapacitated: While incapacitated, ask others in your party, in chat, or through rescue service beacons to revive you before the 'Time to Death' timer expires." [40] to queue."#;
        assert_eq!(detect(&mut t, english), Some(PlayerAlert::Incapacitation));
        assert_eq!(
            detect(
                &mut t,
                &english.replace("SHUDEvent_OnNotification", "UpdateNotificationItem")
            ),
            None
        );
        assert_eq!(detect(&mut t, "[ActorState] Dead> Actor Ada"), None);
        let death = "[ActorState] Dead> [ACTOR STATE][CSCActorControlStateDead::PrePhysicsUpdate] Actor 'aDa' [42] ejected from zone 'ship'";
        assert_eq!(detect(&mut t, death), Some(PlayerAlert::Death));
        assert_eq!(detect(&mut t, &death.replace("aDa", "Lin")), None);
        assert_eq!(detect(&mut t, &death.replace("aDa", "Ada2")), None);
        assert_eq!(detect(&mut t, "CSCActorCorpseUtils> Actor 'Ada'"), None);
        detect(&mut t, &pu.replace("SC_Default", "EA_Duel"));
        assert_eq!(detect(&mut t, death), None);
        assert_eq!(detect(&mut t, hint), None);
        detect(&mut t, pu);
        t.on_file_reset();
        assert_eq!(detect(&mut t, death), None);
        assert_eq!(detect(&mut t, hint), None);
    }

    fn send(t: &mut PresenceTracker, event: &str) -> Option<PresenceSnapshot> {
        let line = format!("<2026-12-13T21:00:09.508Z> [Notice] <{event}");
        t.apply(PresenceTracker::event(&line, true)?)
    }

    #[test]
    fn sender_uses_active_language_without_wiki_parents() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        for (locale, name) in [("english", "Checkmate"), ("french", "Échec et mat")] {
            let folder = dir.join("data/Localization").join(locale);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("global.ini"), format!("RR_P2_L4={name}\n")).unwrap();
        }
        crate::storage::write_json(
            &dir.join("locations-cache.json"),
            &serde_json::json!([{"name":"Other","parent":"","system":"","label":"Other"}]),
        )
        .unwrap();
        let mut sender = PresenceTracker::new(dir, dir);
        let location = send(&mut sender, "RequestLocationInventory> Location[RR_P2_L4]").unwrap();
        assert_eq!(location.position.location_name, "Checkmate");
        assert_eq!(location.position.system_name, "Pyro");
        assert!(location.position.parent_name.is_empty());
        fs::write(dir.join("USER.cfg"), "g_language = \"french\"\n").unwrap();
        let mut french = PresenceTracker::new(dir, dir);
        let translated = send(&mut french, "RequestLocationInventory> Location[RR_P2_L4]").unwrap();
        assert_eq!(translated.position.label(), "Échec et mat · Pyro");
        assert!(
            send(
                &mut sender,
                "RequestLocationInventory> Location[translated place]"
            )
            .is_none()
        );
        assert_eq!(sender.snapshot, location);
    }

    #[test]
    fn shards_are_exact_and_menu_has_no_effect() {
        let mut t = tracker();
        assert_eq!(format_shard("pub_euw1b_13165946_510"), "EUW · 510");
        assert_eq!(format_shard("pub_use1b_13165946_260"), "USE · 260");
        let s = send(&mut t, "Join PU> shard[pub_use1b_13165946_260]").unwrap();
        assert!(
            send(
                &mut t,
                "Update Shard Id> New Shard Id: pub_use1b_13165946_260. Old"
            )
            .is_none()
        );
        assert!(send(&mut t, "Update Shard Id> New Shard Id: local_shard. Old").is_none());
        assert!(send(&mut t, "SystemQuit>").is_none());
        assert_eq!(t.snapshot, s);
    }

    #[test]
    fn translations_resolve_without_hardcoded_sentences() {
        for text in [
            "Entered Crusader Industries Jurisdiction",
            "Entrée dans la juridiction de Crusader Industries",
            "JURIDICTION : Crusader Industries",
            "<EM1>Gebiet Kreuzfahrer betreten</EM1>",
        ] {
            let mut t = tracker();
            let s = send(
                &mut t,
                &format!("SHUDEvent_OnNotification> Added notification \"{text}: \" [1] to queue."),
            )
            .unwrap_or_else(|| panic!("{text}"));
            assert_eq!(s.position.label(), "Kreuzfahrer · Stanton");
        }
    }

    #[test]
    fn inventory_and_aliases_use_wiki_and_offline_fallback() {
        let mut t = tracker();
        for (id, label) in [
            ("Stanton2_Orison", "Local · Crusader · Stanton"),
            ("RR_CRU_LEO", "Seraphim Station · Crusader · Stanton"),
            ("RR_JP_StantonPyro", "Pyro Gateway · Stanton"),
            ("LOC_rs_ext_nyx-pyro_jp1", "Pyro Gateway · Nyx"),
            (
                "Pyro2_Outpost_col_m_scrp_indy_001",
                "Sunset Mesa · Monox · Pyro",
            ),
            ("Terra1_Patch", "Neu · Terra"),
            ("Terra1_New_Place", "New Place · Terra"),
            ("Outpost_PAF_Stanton2b_Lamina_2", "Lamina PAF-II · Stanton"),
            ("LOC_RR_S3_L1", "ARC-L1 Wide Forest Station · Stanton"),
            ("Nyx_Levski", "Levski · Nyx"),
        ] {
            assert_eq!(t.position(id).unwrap().label(), label, "{id}");
        }
    }

    #[test]
    fn numeric_destinations_require_a_named_host_in_the_same_session() {
        let mut t = tracker();
        let host = "InitializeSlotMetadata_Success> Harvestable Slot Host [location_test (Shubin Hub MGB-229)][123456789012] has successfully found metadata";
        let select = "Player Selected Quantum Target - Local> Player has selected point 123456789012 as their destination";
        let arrived = "Quantum Drive Arrived - Arrived at Final Destination>";
        let start = send(
            &mut t,
            "RequestLocationInventory> Location[Stanton2_Orison]",
        )
        .unwrap();
        assert!(send(&mut t, select).is_none());
        assert!(send(&mut t, arrived).is_none());
        assert_eq!(t.snapshot, start);
        assert!(send(&mut t, host).is_none());
        assert!(send(&mut t, arrived).is_none());
        assert_eq!(t.snapshot, start);
        assert!(send(&mut t, select).is_none());
        let hub = send(&mut t, arrived).unwrap();
        assert_eq!(hub.position.label(), "Shubin Hub MGB-229");
        for id in ["123456789013", "LOC_123456789013", "123456789013_OC"] {
            assert!(send(&mut t, &format!("RequestLocationInventory> Location[{id}]")).is_none());
        }
        assert_eq!(t.snapshot, hub);
        t.on_file_reset();
        assert!(send(&mut t, select).is_none());
        assert!(send(&mut t, arrived).is_none());
        send(&mut t, "Join PU> shard[a]");
        send(&mut t, host);
        send(&mut t, "Update Shard Id> New Shard Id: b.");
        assert!(send(&mut t, select).is_none());
        assert!(send(&mut t, arrived).is_none());
    }

    #[test]
    fn metadata_must_contain_a_human_readable_name() {
        let mut t = tracker();
        let lookup = "RequestLocationInventory> Location[123456789012]";
        for label in [
            "location_test",
            "test ()",
            "test (123456789012)",
            "test (incomplete",
        ] {
            send(
                &mut t,
                &format!(
                    "InitializeSlotMetadata_Success> Harvestable Slot Host [{label}][123456789012]"
                ),
            );
            assert!(send(&mut t, lookup).is_none());
        }
        send(
            &mut t,
            "InitializeSlotMetadata_Success> Harvestable Slot Host [test (Seraphim Station)][123456789012]",
        );
        assert_eq!(
            send(&mut t, lookup).unwrap().position.label(),
            "Seraphim Station · Crusader · Stanton"
        );
    }

    #[test]
    fn precise_location_survives_same_jurisdiction_and_pending_or_invalid_jumps() {
        let mut t = tracker();
        let s = send(
            &mut t,
            "Show Location Inventory> Request Inventory location [Stanton2_Orison]",
        )
        .unwrap();
        assert!(send(&mut t,"SHUDEvent_OnNotification> Added notification \"Entered Crusader Industries Jurisdiction: \"").is_none());
        let select = |t: &mut PresenceTracker, target: &str| {
            assert!(send(t,&format!("Player Selected Quantum Target - Local> Player has selected point {target} as their destination")).is_none())
        };
        let arrive = "Quantum Drive Arrived - Arrived at Final Destination>";
        for target in [
            "PartyMemberMarker_X",
            "MISSION_QT_1",
            "NavPoint_Dynamic_5",
            "ObjectContainer_RestStop",
            "x.socpak",
        ] {
            select(&mut t, "OOC_Stanton_2b_Daymar");
            select(&mut t, target);
            assert!(send(&mut t, arrive).is_none());
        }
        select(&mut t, "OOC_Stanton_2b_Daymar");
        t.on_file_reset();
        assert!(send(&mut t, arrive).is_none());
        select(&mut t, "OOC_Stanton_2b_Daymar");
        assert_eq!(t.snapshot, s);
        assert_eq!(
            send(&mut t, arrive).unwrap().position.label(),
            "Daymar · Crusader · Stanton"
        );
        assert!(send(&mut t, arrive).is_none());
        let h = send(&mut t,"SHUDEvent_OnNotification> Added notification \"Entered Hurston Dynamics Jurisdiction: \"").unwrap();
        assert_eq!(h.position.label(), "Hurston");
    }
}
