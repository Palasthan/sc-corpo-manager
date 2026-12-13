use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};

use gpui_kit::{
    component::{
        IndexPath,
        button::{Button, ButtonVariants},
        select::{SearchableVec, Select, SelectItem, SelectState},
    },
    *,
};
use serde::Deserialize;

use crate::{
    dashboard::{data_error, muted},
    stock_data::stock_key,
    wiki::{api_url, get, wiki_client},
};

#[derive(Deserialize)]
struct WikiLocation {
    uuid: String,
    name: String,
    slug: Option<String>,
    parent: Option<WikiParent>,
    system: Option<String>,
    #[serde(default)]
    hide_in_world: bool,
}

#[derive(Deserialize)]
struct WikiParent {
    name: Option<String>,
}

#[derive(Deserialize)]
struct WikiPage {
    data: Vec<WikiLocation>,
    meta: WikiPageMeta,
}

#[derive(Deserialize)]
struct WikiPageMeta {
    last_page: usize,
}

struct Location {
    stored: String,
    label: SharedString,
    search: String,
}

#[derive(Clone)]
pub(crate) struct LocationChoice(Rc<Location>);

impl LocationChoice {
    fn new(stored: String, label: String) -> Self {
        let search = stock_key(&label);
        Self(Rc::new(Location {
            stored,
            label: label.into(),
            search,
        }))
    }
}

impl SelectItem for LocationChoice {
    type Value = String;

    fn title(&self) -> SharedString {
        self.0.label.clone()
    }

    fn value(&self) -> &String {
        &self.0.stored
    }

    fn matches(&self, query: &str) -> bool {
        let query = stock_key(query);
        query
            .split_whitespace()
            .all(|word| self.0.search.contains(word))
    }
}

fn usable_name(value: &str) -> bool {
    !value.trim().is_empty() && !value.to_ascii_lowercase().contains("uninitialized")
}

fn load() -> Result<Vec<(String, String)>, String> {
    let client = wiki_client()?;
    load_pages(|page| {
        let mut url = api_url("/api/locations");
        url.query_pairs_mut()
            .append_pair("sort", "name")
            .append_pair("page[size]", "200")
            .append_pair("page[number]", &page.to_string());
        get(&client, url)
    })
}

fn load_pages(
    mut fetch: impl FnMut(usize) -> Result<WikiPage, String>,
) -> Result<Vec<(String, String)>, String> {
    let mut locations = Vec::new();
    let mut page = 1;
    loop {
        let response = fetch(page)?;
        if response.data.is_empty() && page < response.meta.last_page {
            return Err("Le catalogue des lieux est incomplet. Réessaie.".into());
        }
        locations.extend(response.data);
        if page >= response.meta.last_page {
            break;
        }
        page += 1;
    }
    let locations = location_labels(locations);
    if locations.is_empty() {
        return Err("Le Wiki n’a renvoyé aucun lieu disponible.".into());
    }
    Ok(locations)
}

fn location_labels(mut locations: Vec<WikiLocation>) -> Vec<(String, String)> {
    locations.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.uuid.cmp(&b.uuid)));
    let mut uuids = HashSet::new();
    locations.retain(|location| {
        !location.hide_in_world
            && usable_name(&location.name)
            && !location.uuid.trim().is_empty()
            && uuids.insert(location.uuid.clone())
    });
    let mut names = HashMap::new();
    let mut labels = HashMap::new();
    let qualified: Vec<_> = locations
        .iter()
        .map(|location| {
            let name = location.name.trim();
            let parent = location
                .parent
                .as_ref()
                .and_then(|parent| parent.name.as_deref());
            let mut parts = vec![name];
            for value in [parent, location.system.as_deref()]
                .into_iter()
                .flatten()
                .map(str::trim)
            {
                if usable_name(value)
                    && !parts.iter().any(|part| stock_key(part) == stock_key(value))
                {
                    parts.push(value);
                }
            }
            let label = parts.join(" · ");
            *names.entry(stock_key(name)).or_insert(0) += 1;
            *labels.entry(stock_key(&label)).or_insert(0) += 1;
            label
        })
        .collect();
    let mut stored_names = HashSet::new();
    locations
        .into_iter()
        .zip(qualified)
        .map(|(location, mut label)| {
            let name = location.name.trim();
            let ambiguous = names[&stock_key(name)] > 1;
            if labels[&stock_key(&label)] > 1 {
                label = format!(
                    "{label} · {}",
                    location
                        .slug
                        .as_deref()
                        .filter(|slug| !slug.is_empty())
                        .unwrap_or(&location.uuid)
                );
            }
            let mut stored = if ambiguous {
                label.clone()
            } else {
                name.to_owned()
            };
            if !stored_names.insert(stock_key(&stored)) {
                label = format!("{label} · {}", location.uuid);
                stored = label.clone();
                stored_names.insert(stock_key(&stored));
            }
            (stored, label)
        })
        .collect()
}

#[derive(Default)]
pub(crate) enum LocationCatalog {
    #[default]
    Unloaded,
    Loading,
    Ready(Vec<LocationChoice>),
    Failed(String),
}

impl LocationCatalog {
    #[cfg(all(test, windows))]
    pub fn fixture(names: &[&str]) -> Self {
        Self::Ready(
            names
                .iter()
                .map(|name| LocationChoice::new((*name).into(), (*name).into()))
                .collect(),
        )
    }

    pub fn resolve(&self, value: &str) -> Option<&str> {
        let Self::Ready(choices) = self else {
            return None;
        };
        let key = stock_key(value);
        choices
            .iter()
            .find(|choice| stock_key(choice.value()) == key)
            .map(|choice| choice.value().as_str())
    }

    pub fn load(&mut self, cx: &mut Context<Self>) {
        if matches!(self, Self::Ready(_) | Self::Loading) {
            return;
        }
        *self = Self::Loading;
        let request = cx.background_spawn(async { load() });
        cx.spawn(async move |catalog, cx| {
            let result = request.await;
            let _ = catalog.update(cx, |catalog, cx| {
                *catalog = match result {
                    Ok(items) => Self::Ready(
                        items
                            .into_iter()
                            .map(|(stored, label)| LocationChoice::new(stored, label))
                            .collect(),
                    ),
                    Err(error) => Self::Failed(error),
                };
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn status(catalog: &Entity<Self>, cx: &App) -> Option<AnyElement> {
        match catalog.read(cx) {
            Self::Loading => Some(muted("Chargement des lieux du Wiki…").into_any_element()),
            Self::Failed(error) => {
                let catalog = catalog.clone();
                Some(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .items_center()
                        .child(data_error("stock-locations-error", error.clone()))
                        .child(
                            Button::new("stock-locations-retry")
                                .ghost()
                                .label("Réessayer les lieux")
                                .on_click(move |_, _, cx| {
                                    catalog.update(cx, |catalog, cx| catalog.load(cx));
                                }),
                        )
                        .into_any_element(),
                )
            }
            Self::Unloaded | Self::Ready(_) => None,
        }
    }
}

pub(crate) enum LocationSeed {
    Empty,
    Draft(String),
    Existing(String),
}

impl LocationSeed {
    fn choices(&self, catalog: &LocationCatalog) -> (Vec<LocationChoice>, Option<IndexPath>) {
        let mut choices = match catalog {
            LocationCatalog::Ready(choices) => choices.clone(),
            _ => Vec::new(),
        };
        let selection = match self {
            Self::Empty => None,
            Self::Draft(value) => choices
                .iter()
                .position(|choice| stock_key(choice.value()) == stock_key(value)),
            Self::Existing(value) if !value.trim().is_empty() => Some(
                choices
                    .iter()
                    .position(|choice| choice.value() == value)
                    .unwrap_or_else(|| {
                        choices.push(LocationChoice::new(
                            value.clone(),
                            format!("{value} · Lieu enregistré"),
                        ));
                        choices.len() - 1
                    }),
            ),
            Self::Existing(_) => None,
        };
        (choices, selection.map(IndexPath::new))
    }
}

pub(crate) struct LocationPicker {
    pub select: Entity<SelectState<SearchableVec<LocationChoice>>>,
    _catalog_subscription: Subscription,
}

impl LocationPicker {
    pub fn new<V: 'static>(
        catalog: &Entity<LocationCatalog>,
        seed: LocationSeed,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Self {
        let catalog_state = catalog.read(cx);
        let ready = matches!(catalog_state, LocationCatalog::Ready(_));
        let (choices, selection) = seed.choices(catalog_state);
        let select =
            cx.new(|cx| SelectState::new(choices.into(), selection, window, cx).searchable(true));
        let picker = select.downgrade();
        let mut populated = ready;
        let subscription = cx.observe_in(catalog, window, move |_, catalog, window, cx| {
            let state = catalog.read(cx);
            if populated || !matches!(state, LocationCatalog::Ready(_)) {
                return;
            }
            populated = true;
            let (choices, selection) = seed.choices(state);
            let _ = picker.update(cx, |select, cx| {
                select.set_items(choices.into(), window, cx);
                select.set_selected_index(selection, window, cx);
            });
            cx.notify();
        });
        Self {
            select,
            _catalog_subscription: subscription,
        }
    }

    pub fn value<'a>(&self, cx: &'a App) -> Option<&'a str> {
        self.select.read(cx).selected_value().map(String::as_str)
    }

    pub fn render(&self, disabled: bool) -> impl IntoElement {
        Select::new(&self.select)
            .w_full()
            .placeholder("Choisir un lieu")
            .search_placeholder("Rechercher un lieu…")
            .accessibility_label("Lieu")
            .disabled(disabled)
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::select::SelectItem;
    use serde_json::json;

    use super::{LocationCatalog, LocationChoice, LocationSeed, load, load_pages, location_labels};

    #[test]
    fn keeps_selectable_locations_and_qualifies_homonyms() {
        let locations = serde_json::from_value(json!([
            {"uuid":"one", "name":"Landing", "parent":{"name":"Crusader"}, "system":"Stanton"},
            {"uuid":"two", "name":"Landing", "parent":{"name":"Terminus"}, "system":"Pyro"},
            {"uuid":"two", "name":"Landing", "parent":{"name":"Terminus"}, "system":"Pyro"},
            {"uuid":"three", "name":"Orison General", "hide_in_starmap":true, "parent":{"name":"Orison"}, "system":"Stanton"},
            {"uuid":"four", "name":"<= UNINITIALIZED =>"},
            {"uuid":"five", "name":"Hidden", "hide_in_world":true},
        ])).unwrap();
        let labels = location_labels(locations);
        assert_eq!(
            labels,
            [
                (
                    "Landing · Crusader · Stanton".into(),
                    "Landing · Crusader · Stanton".into()
                ),
                (
                    "Landing · Terminus · Pyro".into(),
                    "Landing · Terminus · Pyro".into()
                ),
                (
                    "Orison General".into(),
                    "Orison General · Orison · Stanton".into()
                ),
            ]
        );
        let (stored, label) = labels[0].clone();
        let choice = LocationChoice::new(stored, label);
        assert!(choice.matches("STANTON landing"));
        assert!(!choice.matches("Landing Pyro"));
    }

    #[test]
    fn retries_the_full_catalogue_after_a_page_fails() {
        let response = |page| {
            serde_json::from_value(json!({
                "meta":{"last_page":2}, "data":[{"uuid":format!("id-{page}"), "name":format!("Site {page}")}]
            })).unwrap()
        };
        assert_eq!(
            load_pages(|page| {
                if page == 1 {
                    Ok(response(page))
                } else {
                    Err("Wiki indisponible".into())
                }
            })
            .unwrap_err(),
            "Wiki indisponible"
        );
        let locations = load_pages(|page| Ok(response(page))).unwrap();
        assert_eq!(
            locations,
            [
                ("Site 1".into(), "Site 1".into()),
                ("Site 2".into(), "Site 2".into())
            ]
        );
    }

    #[test]
    fn only_edits_keep_unknown_locations_and_drafts_match_catalogue_labels() {
        let catalogue = LocationCatalog::Ready(vec![LocationChoice::new(
            "Orison".into(),
            "Orison · Crusader".into(),
        )]);
        let draft = LocationSeed::Draft(" orison ".into());
        assert!(draft.choices(&LocationCatalog::Loading).1.is_none());
        assert!(draft.choices(&catalogue).1.is_some());
        assert_eq!(catalogue.resolve(" orison "), Some("Orison"));
        let unknown = LocationSeed::Draft("Hangar perso".into());
        assert!(unknown.choices(&catalogue).1.is_none());
        assert_eq!(catalogue.resolve("Hangar perso"), None);
        let saved = LocationSeed::Existing("Hangar perso".into());
        assert_eq!(
            saved.choices(&catalogue).0.last().unwrap().value(),
            "Hangar perso"
        );
        assert!(
            saved
                .choices(&LocationCatalog::Failed("hors ligne".into()))
                .1
                .is_some()
        );
        assert!(LocationSeed::Empty.choices(&catalogue).1.is_none());
    }

    #[test]
    #[ignore = "requires access to the public Star Citizen Wiki"]
    fn loads_the_paginated_wiki_location_catalogue() {
        let locations = load().unwrap();
        assert!(locations.len() > 200);
        for expected in ["Orison", "Area18", "Everus Harbor"] {
            assert!(locations.iter().any(|(stored, _)| stored == expected));
        }
    }
}
