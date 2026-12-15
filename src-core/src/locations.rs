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
        let mut parts = vec![name.as_str()];
        for part in [parent.trim(), system.trim()] {
            if usable(part) && !parts.iter().any(|p| normalized(p) == normalized(part)) {
                parts.push(part);
            }
        }
        let label = parts.join(" · ");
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
pub(crate) struct Locations(HashMap<String, Vec<String>>);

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
            index
                .0
                .entry(normalized(&row.name))
                .or_default()
                .push(row.label);
        }
        index
    }

    pub(crate) fn resolve(&self, name: &str, system: &str) -> String {
        if let Some(labels) = self.0.get(&normalized(name)) {
            if labels.len() == 1 || system.is_empty() {
                return labels[0].clone();
            }
            if let Some(label) = labels.iter().find(|l| {
                l.split(" · ")
                    .last()
                    .is_some_and(|p| p.eq_ignore_ascii_case(system))
            }) {
                return label.clone();
            }
        }
        if system.is_empty() || normalized(name).contains(&normalized(system)) {
            name.into()
        } else {
            format!("{name} · {system}")
        }
    }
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
    assert_eq!(index.resolve("orison", ""), "Orison · Crusader · Stanton");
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
    assert_eq!(index.resolve("Orison", ""), "Orison · Crusader · Stanton");
}
