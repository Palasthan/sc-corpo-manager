use crate::{inventory, storage};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    time::Duration,
};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

const TTL: Duration = Duration::from_secs(7 * 24 * 3600);

pub(crate) fn normalized(s: &str) -> String {
    s.nfd()
        .filter(|c| !is_combining_mark(*c) && c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Position {
    pub system_name: String,
    pub parent_name: String,
    pub location_name: String,
}

impl Position {
    pub fn is_empty(&self) -> bool {
        self.system_name.is_empty() && self.parent_name.is_empty() && self.location_name.is_empty()
    }

    pub fn label(&self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        for part in [&self.location_name, &self.parent_name, &self.system_name] {
            let part = part.trim();
            // Older clients sometimes published a numeric quantum target as a name.
            if usable(part)
                && !part.bytes().all(|b| b.is_ascii_digit())
                && !parts.iter().any(|p| normalized(p) == normalized(part))
            {
                parts.push(part);
            }
        }
        parts.join(" · ")
    }
}

#[derive(Deserialize, Serialize)]
struct CachedLocation {
    name: String,
    parent: String,
    system: String,
    label: String,
}

#[derive(Deserialize)]
struct Page {
    data: Vec<Place>,
    meta: Meta,
}
#[derive(Deserialize)]
struct Meta {
    last_page: usize,
}
#[derive(Deserialize)]
struct Parent {
    name: Option<String>,
}
#[derive(Deserialize)]
struct Place {
    uuid: String,
    name: String,
    parent: Option<Parent>,
    system: Option<String>,
    #[serde(default)]
    hide_in_world: bool,
}

fn usable(s: &str) -> bool {
    !s.trim().is_empty() && !s.to_ascii_lowercase().contains("uninitialized")
}

fn fetch() -> Option<Vec<CachedLocation>> {
    let client = inventory::wiki_client().ok()?;
    let mut places = Vec::new();
    for page in 1..=100 {
        let response: Page = client
            .get(format!("https://api.star-citizen.wiki/api/locations?sort=name&page%5Bsize%5D=200&page%5Bnumber%5D={page}"))
            .send()
            .ok()?
            .error_for_status()
            .ok()?
            .json()
            .ok()?;
        if response.data.is_empty() && page < response.meta.last_page {
            return None;
        }
        places.extend(response.data);
        if page >= response.meta.last_page {
            return qualify(places);
        }
    }
    None
}

fn qualify(mut places: Vec<Place>) -> Option<Vec<CachedLocation>> {
    places.sort_by(|a, b| a.name.cmp(&b.name).then(a.uuid.cmp(&b.uuid)));
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for place in places {
        if place.hide_in_world
            || !usable(&place.name)
            || place.uuid.trim().is_empty()
            || !seen.insert(place.uuid)
        {
            continue;
        }
        let name = place.name.trim().to_owned();
        let parent = place.parent.and_then(|p| p.name).unwrap_or_default();
        let system = place.system.unwrap_or_default();
        // Keep the existing on-disk label for older desktop clients.
        let label = Position {
            location_name: name.clone(),
            parent_name: parent.clone(),
            system_name: system.clone(),
        }
        .label();
        result.push(CachedLocation {
            name,
            parent,
            system,
            label,
        });
    }
    (!result.is_empty()).then_some(result)
}

#[derive(Default)]
pub(crate) struct Locations(HashMap<String, Vec<CachedLocation>>);

impl Locations {
    pub(crate) fn load(root: &Path) -> Self {
        Self::cached(&root.join("locations-cache.json"), fetch)
    }

    fn cached(path: &Path, download: impl FnOnce() -> Option<Vec<CachedLocation>>) -> Self {
        let mut rows = storage::read_json::<Vec<CachedLocation>>(path)
            .ok()
            .flatten()
            .unwrap_or_default();
        let fresh = path
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|m| m.elapsed().ok())
            .is_some_and(|age| age < TTL);
        if (rows.is_empty() || !fresh)
            && let Some(new) = download()
        {
            let _ = storage::write_json(path, &new);
            rows = new;
        }
        let mut index = Self::default();
        for row in rows {
            index.0.entry(normalized(&row.name)).or_default().push(row);
        }
        index
    }

    pub(crate) fn resolve(&self, name: &str, system: &str) -> Position {
        let row = self.0.get(&normalized(name)).and_then(|rows| {
            rows.iter()
                .find(|row| system.is_empty() || row.system.eq_ignore_ascii_case(system))
                .or_else(|| rows.iter().find(|row| !usable(&row.system)))
        });
        let value = |s: &str| {
            if usable(s) {
                s.trim().to_owned()
            } else {
                String::new()
            }
        };
        Position {
            location_name: row
                .map(|r| r.name.clone())
                .unwrap_or_else(|| name.to_owned()),
            parent_name: row.map(|r| value(&r.parent)).unwrap_or_default(),
            system_name: row
                .filter(|r| usable(&r.system))
                .map(|r| value(&r.system))
                .unwrap_or_else(|| value(system)),
        }
    }
}

#[test]
fn labels_hide_old_entity_numbers_but_keep_the_known_hierarchy() {
    let mut position = Position {
        location_name: "123456789012".into(),
        ..Default::default()
    };
    assert!(position.label().is_empty());
    position.system_name = "Nyx".into();
    assert_eq!(position.label(), "Nyx");
    position.location_name = "Shubin Hub MGB-229".into();
    assert_eq!(position.label(), "Shubin Hub MGB-229 · Nyx");
}

#[test]
fn caches_complete_labels_and_keeps_stale_catalog_offline() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("locations-cache.json");
    let rows = qualify(vec![Place {
        uuid: "1".into(),
        name: "Orison".into(),
        parent: Some(Parent {
            name: Some("Crusader".into()),
        }),
        system: Some("Stanton".into()),
        hide_in_world: false,
    }]);
    Locations::cached(&path, || rows);
    let index = Locations::cached(&path, || panic!("fresh cache"));
    assert_eq!(
        index.resolve("orison", "").label(),
        "Orison · Crusader · Stanton"
    );
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - TTL)
        .unwrap();
    let mut tried = false;
    let index = Locations::cached(&path, || {
        tried = true;
        None
    });
    assert!(tried);
    assert_eq!(
        index.resolve("Orison", "").label(),
        "Orison · Crusader · Stanton"
    );
}
