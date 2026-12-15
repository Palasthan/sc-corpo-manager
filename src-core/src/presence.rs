use crate::{
    inventory,
    locations::{Locations, normalized},
    resources,
};
use regex::Regex;
use std::{
    collections::{BTreeSet, HashMap},
    path::Path,
    sync::LazyLock,
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PresenceSnapshot {
    pub shard: String,
    pub location: String,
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
    keys: HashMap<String, String>,
    canonical: HashMap<String, String>,
    places: HashMap<String, String>,
}

impl Dictionary {
    fn load(dir: &Path) -> Self {
        let mut dict = Self::default();
        let mut templates = BTreeSet::new();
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
        for path in inventory::resource_paths(&dir.join("data/Localization")) {
            let _ = inventory::for_each_ini_file_entry(&path, |key, value| {
                let key = key.split(',').next().unwrap_or_default().trim();
                let Ok(value) = std::str::from_utf8(value) else {
                    return;
                };
                let value = value.trim();
                if value.is_empty() {
                    return;
                }
                if key.eq_ignore_ascii_case("hud_law_EnteredJurisdiction") {
                    inventory::push_notification_template(value, &mut templates);
                } else if key
                    .get(..19)
                    .is_some_and(|s| s.eq_ignore_ascii_case("jurisdictions_name_"))
                {
                    let key = key.to_ascii_lowercase();
                    dict.keys.insert(normalized(value), key.clone());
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
                    dict.places
                        .entry(key.to_ascii_lowercase())
                        .or_insert_with(|| value.into());
                }
            });
        }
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
            self.canonical.get(key).map(String::as_str)
        })
    }

    fn place(&self, id: &str) -> (String, String) {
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
                self.places
                    .get(&key)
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
            return self.place(&format!("RR_{code}_{suffix}"));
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
        let name = self.places.get(key).cloned().unwrap_or_else(|| {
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

pub(crate) struct PresenceTracker {
    dict: Dictionary,
    wiki: Locations,
    snapshot: PresenceSnapshot,
    pending: Option<String>,
    last_jurisdiction: String,
    system: String,
    precise: bool,
}

impl PresenceTracker {
    pub(crate) fn new(dir: &Path, root: &Path) -> Self {
        Self {
            dict: Dictionary::load(dir),
            wiki: Locations::load(root),
            snapshot: Default::default(),
            pending: None,
            last_jurisdiction: String::new(),
            system: String::new(),
            precise: false,
        }
    }

    pub(crate) fn on_file_reset(&mut self) {
        self.pending = None;
        self.last_jurisdiction.clear();
    }

    fn position(&mut self, id: &str) -> String {
        let (name, system) = self.dict.place(id);
        let label = self.wiki.resolve(&name, &system);
        self.system = label.rsplit_once(" · ").map_or(system, |(_, s)| s.into());
        let inferred = self.dict.canonical.values().find(|j| {
            label
                .split(" · ")
                .take(2)
                .any(|p| normalized(p) == normalized(jurisdiction_name(j)))
        });
        self.last_jurisdiction = inferred.cloned().unwrap_or_default();
        self.precise = true;
        label
    }

    fn entered(&mut self, line: &str) -> Option<String> {
        let jurisdiction = self.dict.jurisdiction(line)?;
        let same = self.last_jurisdiction == jurisdiction;
        let unknown = self.last_jurisdiction.is_empty();
        self.last_jurisdiction = jurisdiction.into();
        if !self.snapshot.location.is_empty()
            && (same
                || (self.precise
                    && (unknown || matches!(jurisdiction, "UEE" | "Autonomous" | "Rough & Ready"))))
        {
            return None;
        }
        let name = jurisdiction_name(jurisdiction);
        let label = if name == "Hors juridiction" && self.system == "Pyro" {
            "Pyro".into()
        } else {
            self.wiki.resolve(name, "")
        };
        if let Some((_, system)) = label.rsplit_once(" · ") {
            self.system = system.into()
        } else if label == "Nyx" {
            self.system = label.clone()
        }
        self.precise = false;
        Some(label)
    }

    pub(crate) fn event(line: &str) -> Option<(&str, &str, &str)> {
        static TIME: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?Z$").unwrap());
        let (time, body) = line
            .trim_start_matches('\u{feff}')
            .strip_prefix('<')?
            .split_once('>')?;
        let (_, event) = body.split_once('<')?;
        let (marker, details) = event.split_once('>')?;
        if !matches!(
            marker,
            "Join PU"
                | "Update Shard Id"
                | "RequestLocationInventory"
                | "Show Location Inventory"
                | "Player Selected Quantum Target - Local"
                | "Quantum Drive Arrived - Arrived at Final Destination"
                | "SHUDEvent_OnNotification"
        ) || !TIME.is_match(time)
        {
            return None;
        }
        Some((time, marker, details))
    }

    pub(crate) fn apply(
        &mut self,
        (time, marker, details): (&str, &str, &str),
    ) -> Option<PresenceSnapshot> {
        match marker {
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
                        self.position(&id)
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
                        self.position(id)
                    }
                };
                if location == self.snapshot.location
                    || location.is_empty()
                    || location.encode_utf16().count() > 140
                    || location.chars().any(char::is_control)
                {
                    return None;
                }
                self.snapshot.location = location;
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
        fs::write(ini.join("global.ini"),"hud_law_EnteredJurisdiction,P=<EM1>Gebiet %1$s betreten</EM1>\nJurisdictions_Name_002=Kreuzfahrer\nStanton2_Orison=Local\nTerra1_Patch=Neu\n").unwrap();
        let labels = [
            "Orison · Crusader · Stanton",
            "Crusader · Stanton",
            "Seraphim Station · Crusader · Stanton",
            "Pyro Gateway · Nyx",
            "Pyro Gateway · Stanton",
            "Sunset Mesa · Monox · Pyro",
            "Daymar · Crusader · Stanton",
        ];
        crate::storage::write_json(&root.path().join("locations-cache.json"),&labels.map(|label|serde_json::json!({"name":label.split(" · ").next(),"label":label,"parent":"","system":""}))).unwrap();
        PresenceTracker::new(root.path(), root.path())
    }

    fn send(t: &mut PresenceTracker, event: &str) -> Option<PresenceSnapshot> {
        let line = format!("<2026-12-13T21:00:09.508Z> [Notice] <{event}");
        t.apply(PresenceTracker::event(&line)?)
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
            assert_eq!(s.location, "Crusader · Stanton");
        }
    }

    #[test]
    fn inventory_and_aliases_use_wiki_and_offline_fallback() {
        let mut t = tracker();
        for (id, label) in [
            ("Stanton2_Orison", "Orison · Crusader · Stanton"),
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
            assert_eq!(t.position(id), label, "{id}")
        }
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
            send(&mut t, arrive).unwrap().location,
            "Daymar · Crusader · Stanton"
        );
        assert!(send(&mut t, arrive).is_none());
        assert_eq!(send(&mut t,"SHUDEvent_OnNotification> Added notification \"Entered Hurston Dynamics Jurisdiction: \"").unwrap().location,"Hurston");
    }
}
