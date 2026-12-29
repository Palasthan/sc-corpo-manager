use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, LazyLock, Mutex},
    thread,
};

use corpo_core::blueprint_import::{self, CachedRecipe};
use gpui_kit::RenderImage;
use reqwest::{Url, blocking::Client};
use serde_json::Value;
use uuid::Uuid;

use crate::{
    blueprint_quality::QualityData,
    image_cache::{self, ImageSpec},
    wiki::{api_url, get, wiki_client},
};

pub(super) struct Entry {
    pub id: Uuid,
    pub name: String,
    pub category: Option<String>,
    pub craft_time: Option<String>,
    pub ingredient_count: usize,
}

pub(super) struct Page {
    pub rows: Vec<Entry>,
    pub total: Option<usize>,
    pub has_next: bool,
}

pub(super) struct Recipe {
    pub name: String,
    pub notice: Option<&'static str>,
    pub game_version: Option<String>,
    pub craft_time: Option<String>,
    pub image: Option<Arc<RenderImage>>,
    pub url: Option<Url>,
    pub available_by_default: bool,
    pub missions: Vec<Mission>,
    pub ingredients: Vec<Ingredient>,
    pub quality: QualityData,
    pub base_stats: BTreeMap<String, (f64, &'static str)>,
}

impl Recipe {
    pub(super) fn take_images(&mut self) -> Vec<Arc<RenderImage>> {
        let mut images = Vec::new();
        if let Some(image) = self.image.take() {
            images.push(image);
        }
        for ingredient in &mut self.ingredients {
            if let Some(image) = ingredient.image.take() {
                images.push(image);
            }
        }
        images
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct Mission {
    pub uuid: Option<Uuid>,
    pub title: String,
    pub scope: Option<String>,
    pub chance: Option<f64>,
    pub url: Option<Url>,
    pub systems: Vec<String>,
    pub giver: Option<String>,
    pub cooldown_seconds: Option<u64>,
    pub conditions: Option<Conditions>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Standing {
    pub name: String,
    pub points: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Requirement {
    Unknown,
    Unspecified,
    Ranked {
        min: Option<Standing>,
        max: Option<Standing>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Conditions {
    pub faction_id: Option<Uuid>,
    pub faction: Option<String>,
    pub reputation_scope: Option<String>,
    pub reputation: Requirement,
    pub prerequisites: bool,
    pub once: bool,
    pub illegal: bool,
    pub unshareable: bool,
    pub unreleased: bool,
}

impl Requirement {
    fn parse(row: &Value) -> Self {
        let bound = |key: &str, label: &str| -> Option<Option<Standing>> {
            let value = row.get(key)?;
            if value.is_null() && row[label].is_null() {
                return Some(None);
            }
            Some(Some(Standing {
                name: string(&value["name"]).or_else(|| string(&row[label]))?,
                points: value["min_reputation"].as_i64()?,
            }))
        };
        match (
            bound("min_standing", "min_standing_name"),
            bound("max_standing", "max_standing_name"),
        ) {
            (Some(None), Some(None)) => Self::Unspecified,
            (Some(Some(min)), Some(Some(max))) if min.points > max.points => Self::Unknown,
            (Some(min), Some(max)) => Self::Ranked { min, max },
            _ => Self::Unknown,
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct Ingredient {
    pub source_id: Option<Uuid>,
    pub name: String,
    pub quantity: Option<f64>,
    pub quantity_scu: Option<f64>,
    pub image: Option<Arc<RenderImage>>,
    pub tags: Vec<String>,
    pub methods: Vec<String>,
    pub locations: Vec<Location>,
}

#[derive(Clone)]
pub(super) struct Location {
    pub name: String,
    pub system: Option<String>,
    pub kind: Option<String>,
    pub chance: Option<f64>,
    pub quality_min: Option<f64>,
    pub quality_max: Option<f64>,
}

pub(super) fn page(number: usize) -> Result<Page, String> {
    let client = wiki_client()?;
    let mut url = api_url("/api/blueprints");
    url.query_pairs_mut()
        .append_pair("page[size]", "100")
        .append_pair("page[number]", &number.to_string());
    let response: Value = get(&client, url)?;
    let data = response["data"]
        .as_array()
        .ok_or("Catalogue de blueprints indisponible sur le Wiki.")?;
    let rows = data
        .iter()
        .filter_map(|row| {
            Some(Entry {
                id: id(&row["uuid"])?,
                name: string(&row["output_name"])?,
                category: string(&row["output"]["type_label"])
                    .or_else(|| string(&row["output"]["sub_type"])),
                craft_time: string(&row["craft_time_label"]),
                ingredient_count: usize_field(&row["ingredient_count"])
                    .unwrap_or_else(|| rows(&row["ingredients"]).len()),
            })
        })
        .collect();
    Ok(Page {
        rows,
        total: usize_field(&response["meta"]["total"]),
        has_next: usize_field(&response["meta"]["last_page"]).map_or_else(
            || response["links"]["next"].is_string(),
            |last| number < last,
        ),
    })
}

pub(super) fn catalog_recipe_preview(name: &str, summary: CachedRecipe) -> Option<Recipe> {
    let ingredients = summary.ingredients?;
    Some(Recipe {
        name: name.to_owned(),
        notice: Some("Matériaux du catalogue local."),
        ingredients: ingredients.iter().map(Ingredient::from_wiki).collect(),
        game_version: None,
        craft_time: None,
        image: None,
        url: None,
        available_by_default: false,
        missions: Vec::new(),
        quality: QualityData::default(),
        base_stats: BTreeMap::new(),
    })
}

pub(super) fn recipe(name: &str, recipe_id: Option<Uuid>) -> Result<Option<Recipe>, String> {
    if recipe_id.is_none()
        && let Some(summary) = blueprint_import::cached_recipe(name)?
        && let Ok(uuid) = summary.uuid.parse()
    {
        let detail = fetch_recipe(name, Some(uuid));
        if matches!(&detail, Ok(Some(recipe)) if recipe.notice.is_none() && !recipe.ingredients.is_empty())
        {
            return detail;
        }
        if let Some(preview) = catalog_recipe_preview(name, summary) {
            return Ok(Some(preview));
        }
        if detail.is_ok() {
            return detail;
        }
    }
    fetch_recipe(name, recipe_id)
}

fn fetch_recipe(name: &str, recipe_id: Option<Uuid>) -> Result<Option<Recipe>, String> {
    let client = wiki_client()?;
    let url = match recipe_id {
        Some(id) => api_url(&format!("/api/blueprints/{id}")),
        None => match find_recipe(name, |url| get(&client, url))? {
            Some(url) => url,
            None => return Ok(None),
        },
    };
    let mut with_missions = url.clone();
    with_missions
        .query_pairs_mut()
        .append_pair("include", "unlocking_missions");
    let response: Value = get(&client, with_missions).or_else(|_| get(&client, url))?;
    let data = &response["data"];
    let output_name = string(&data["output_name"])
        .ok_or("Le Wiki Star Citizen a renvoyé une fiche de fabrication incomplète.")?;
    if normalized(&blueprint_import::recipe_key(&output_name))
        != normalized(&blueprint_import::recipe_key(name))
    {
        return Err("La fiche du Wiki correspond à une autre variante.".into());
    }
    let quality = QualityData::from_wiki(&data["aspects"], &data["tiers"]);
    let (image, base_stats, ingredients) = thread::scope(|scope| {
        let output_task = scope.spawn(|| {
            id(&data["output_item_uuid"])
                .and_then(|id| item_for_version(&client, id, data["game_version"].as_str()))
                .map(|item| {
                    let stats = quality
                        .slots
                        .iter()
                        .flat_map(|slot| &slot.modifiers)
                        .filter_map(|modifier| {
                            Some((modifier.key().to_owned(), modifier.base_value(&item)?))
                        })
                        .collect();
                    (image(&item, ImageSpec::THUMBNAIL), stats)
                })
        });
        let ingredients: Vec<_> = rows(&data["ingredients"])
            .iter()
            .map(|row| scope.spawn(|| ingredient(&client, row)))
            .collect();
        let (image, stats) = output_task.join().ok().flatten().unwrap_or_default();
        (
            image,
            stats,
            ingredients
                .into_iter()
                .filter_map(|task| task.join().ok())
                .collect::<Vec<_>>(),
        )
    });
    Ok(Some(Recipe {
        name: output_name,
        notice: usize_field(&data["ingredient_count"])
            .filter(|&count| count > ingredients.len())
            .map(|_| "La liste des matériaux fournie par le Wiki est incomplète."),
        game_version: string(&data["game_version"]),
        craft_time: string(&data["craft_time_label"]),
        image,
        url: string(&data["web_url"]).and_then(|url| wiki_link(&url)),
        available_by_default: data["is_available_by_default"].as_bool().unwrap_or(false),
        missions: rows(&data["unlocking_missions"])
            .iter()
            .map(unlocking_mission)
            .collect(),
        ingredients,
        quality,
        base_stats,
    }))
}

fn unlocking_mission(mission: &Value) -> Mission {
    Mission {
        uuid: id(&mission["uuid"]).or_else(|| linked_id(&mission["web_url"], "/missions/")),
        title: string(&mission["title"])
            .or_else(|| string(&mission["debug_name"]))
            .unwrap_or_else(|| "Mission".into()),
        scope: string(&mission["reward_scope"]),
        chance: mission["chance"].as_f64(),
        url: string(&mission["web_url"]).and_then(|url| wiki_link(&url)),
        ..Default::default()
    }
}

#[derive(Clone)]
struct MissionDetails {
    systems: Vec<String>,
    giver: Option<String>,
    scope: Option<String>,
    cooldown: Option<u64>,
    conditions: Conditions,
}

impl MissionDetails {
    fn parse(row: &Value) -> Self {
        let giver = string(&row["mission_giver"]).or_else(|| string(&row["faction"]["name"]));
        // The list can have null standings even when the detail has a requirement
        // on a specific faction and reputation track.
        let prerequisite = &row["reputation_prerequisite"];
        let faction = string(&prerequisite["faction"]);
        let faction_id = id(&prerequisite["faction_uuid"]);
        let explicit = faction.is_some() || faction_id.is_some();
        let conditions = Conditions {
            faction_id: if explicit {
                faction_id
            } else {
                id(&row["faction"]["uuid"])
            },
            faction: if explicit {
                faction
            } else {
                string(&row["faction"]["name"]).or_else(|| giver.clone())
            },
            reputation_scope: string(&prerequisite["scope"]),
            reputation: Requirement::parse(if prerequisite.is_null() {
                row
            } else {
                prerequisite
            }),
            prerequisites: row["has_prerequisites"] == true
                || !rows(&row["prerequisite_groups"]).is_empty(),
            once: row["once_only"] == true,
            illegal: row["illegal"] == true,
            unshareable: row["shareable"] == false,
            unreleased: row["released"] == false || row["not_for_release"] == true,
        };
        Self {
            systems: rows(&row["star_systems"])
                .iter()
                .filter_map(string)
                .collect(),
            giver,
            scope: string(&row["reward_scope"]).or_else(|| string(&row["mission_type"])),
            cooldown: row["cooldown"]["personal_seconds"]
                .as_u64()
                .or_else(|| row["cooldown_seconds"].as_u64()),
            conditions,
        }
    }
}

// Several blueprints share a contract. Keep only the fields used by the card,
// for the lifetime of the client and only for a specific game version.
type MissionCache = Mutex<HashMap<(Uuid, String), MissionDetails>>;

pub(super) fn enrich_missions(name: &str, version: Option<&str>, missions: &mut [Mission]) {
    static CACHE: LazyLock<MissionCache> = LazyLock::new(MissionCache::default);
    if let Ok(client) = wiki_client() {
        fill_missions(name, version, missions, &CACHE, |url| get(&client, url));
    }
}

fn fill_missions(
    name: &str,
    version: Option<&str>,
    missions: &mut [Mission],
    cache: &MissionCache,
    mut request: impl FnMut(Url) -> Result<Value, String>,
) {
    let mut remaining: HashSet<_> = missions.iter().filter_map(|m| m.uuid).collect();
    let mut details = HashMap::new();
    if let Some(version) = version {
        let cache = cache.lock().unwrap();
        remaining.retain(|uuid| {
            if let Some(detail) = cache.get(&(*uuid, version.to_owned())) {
                details.insert(*uuid, detail.clone());
                return false;
            }
            true
        });
    }
    // For a single contract the detailed endpoint costs just one request too.
    let mut missing = if remaining.len() == 1 {
        std::mem::take(&mut remaining)
    } else {
        HashSet::new()
    };
    let mut url = api_url("/api/missions");
    url.query_pairs_mut()
        .append_pair("filter[blueprint_name]", name)
        .append_pair("filter[grouped]", "false")
        .append_pair("page[size]", "100");
    if let Some(version) = version {
        url.query_pairs_mut().append_pair("version", version);
    }
    let page_url = |page: usize| {
        let mut url = url.clone();
        url.query_pairs_mut()
            .append_pair("page[number]", &page.to_string());
        url
    };
    for page in 1.. {
        if remaining.is_empty() {
            break;
        }
        let Ok(response) = request(page_url(page)) else {
            break;
        };
        let last = usize_field(&response["meta"]["last_page"]).unwrap_or(page);
        for row in rows(&response["data"]) {
            if let Some(uuid) = id(&row["uuid"])
                && remaining.remove(&uuid)
            {
                let info = MissionDetails::parse(row);
                if !matches!(info.conditions.reputation, Requirement::Ranked { .. }) {
                    missing.insert(uuid);
                }
                details.insert(uuid, info);
            }
        }
        if page >= last {
            break;
        }
    }
    // If the filtered index fails, the blueprint still supplies exact mission IDs.
    missing.extend(remaining);
    for uuid in missing {
        let mut url = api_url(&format!("/api/missions/{uuid}"));
        if let Some(version) = version {
            url.query_pairs_mut().append_pair("version", version);
        }
        let response = request(url).ok();
        let Some(row) = response
            .as_ref()
            .map(|r| &r["data"])
            .filter(|row| id(&row["uuid"]) == Some(uuid))
        else {
            if let Some(info) = details.get_mut(&uuid) {
                info.conditions.reputation = Requirement::Unknown;
            }
            continue;
        };
        let mut info = MissionDetails::parse(row);
        if let Some(summary) = details.get(&uuid) {
            info.conditions.prerequisites |= summary.conditions.prerequisites;
        }
        if let Some(version) = version
            && info.conditions.reputation != Requirement::Unknown
        {
            cache
                .lock()
                .unwrap()
                .insert((uuid, version.to_owned()), info.clone());
        }
        details.insert(uuid, info);
    }
    for mission in missions {
        let Some(info) = mission.uuid.and_then(|uuid| details.get(&uuid)) else {
            continue;
        };
        mission.systems.clone_from(&info.systems);
        mission.giver.clone_from(&info.giver);
        mission.conditions = Some(info.conditions.clone());
        if mission.scope.is_none() {
            mission.scope.clone_from(&info.scope);
        }
        mission.cooldown_seconds = info.cooldown;
    }
}

const QUOTES: [char; 8] = ['"', '\'', '«', '»', '“', '”', '‘', '’'];

fn catalog_recipe(
    query: &str,
    target: &str,
    request: &mut impl FnMut(Url) -> Result<Value, String>,
) -> Result<Option<Url>, String> {
    let mut url = api_url("/api/blueprints");
    url.query_pairs_mut()
        .append_pair("filter[query]", query)
        .append_pair("page[size]", "100");
    let response = request(url)?;
    let entries = response["data"]
        .as_array()
        .ok_or("Catalogue de blueprints indisponible sur le Wiki.")?;
    Ok(entries.iter().find_map(|row| {
        if normalized(row["output_name"].as_str()?) != target {
            return None;
        }
        let id = id(&row["uuid"])?;
        Some(api_url(&format!("/api/blueprints/{id}")))
    }))
}

fn find_recipe(
    name: &str,
    mut request: impl FnMut(Url) -> Result<Value, String>,
) -> Result<Option<Url>, String> {
    let name = name.trim();
    let target = normalized(name);
    let exact = catalog_recipe(name, &target, &mut request);
    if let Ok(Some(url)) = exact {
        return Ok(Some(url));
    }
    // /api/search rejects quotes (422). A shorter catalog query also handles
    // different quote styles and non-breaking spaces in the Wiki's output name.
    if name.contains(QUOTES) {
        let fragment = name.split(QUOTES).map(str::trim).find(|s| !s.is_empty());
        return match fragment {
            Some(query) => catalog_recipe(query, &target, &mut request),
            None => exact,
        };
    }
    let response = request(search_url(name))?;
    let groups = response["data"]
        .as_array()
        .ok_or("Le Wiki Star Citizen a renvoyé une réponse de recherche illisible.")?;
    Ok(groups
        .iter()
        .filter(|group| group["type"] == "blueprints")
        .flat_map(|group| rows(&group["results"]))
        .find_map(|row| {
            let result = row["name"].as_str()?;
            (normalized(result) == target)
                .then(|| recipe_url(&row["api_url"]))
                .flatten()
        }))
}

fn search(client: &Client, name: &str) -> Result<Value, String> {
    get(client, search_url(name))
}

fn search_url(name: &str) -> Url {
    let mut url = api_url("/api/search");
    url.query_pairs_mut().append_pair("filter[query]", name);
    url
}

fn recipe_url(value: &Value) -> Option<Url> {
    let url = wiki_link(value.as_str()?)?;
    let identifier = url.path().strip_prefix("/api/blueprints/")?;
    let detail = api_url(url.path());
    (url.origin() == detail.origin()
        && !identifier.is_empty()
        && identifier
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')))
    .then_some(detail)
}

impl Ingredient {
    pub(super) fn from_wiki(row: &Value) -> Self {
        Self {
            source_id: id(&row["resource_type_uuid"]).or_else(|| id(&row["item_uuid"])),
            name: string(&row["name"]).unwrap_or_else(|| "Matériau".into()),
            quantity: row["quantity"].as_f64(),
            quantity_scu: row["quantity_scu"].as_f64(),
            ..Self::default()
        }
    }
}

fn ingredient(client: &Client, row: &Value) -> Ingredient {
    let mut detail = Ingredient::from_wiki(row);
    if row["kind"] == "item" {
        if let Some(item) = id(&row["item_uuid"]).and_then(|id| item(client, id)) {
            detail.image = image(&item, ImageSpec::ICON);
            detail.tags = rows(&item["entity_tag_map"])
                .iter()
                .filter_map(|tag| string(&tag["name"]))
                .collect();
        }
    } else if let Some(id) = linked_id(&row["link"], "/api/commodities/")
        && let Ok(response) = get::<Value>(client, api_url(&format!("/api/commodities/{id}")))
    {
        let commodity = &response["data"];
        detail.methods = rows(&commodity["methods"])
            .iter()
            .filter_map(string)
            .collect();
        detail.locations = rows(&commodity["locations"])
            .iter()
            .filter_map(|location| {
                Some(Location {
                    name: string(&location["name"])?,
                    system: string(&location["system"]),
                    kind: string(&location["type"]),
                    chance: location["relative_probability_percent"].as_f64(),
                    quality_min: location["quality_min"].as_f64(),
                    quality_max: location["quality_max"].as_f64(),
                })
            })
            .collect();
        detail.locations.sort_by(|left, right| {
            right
                .chance
                .unwrap_or(0.0)
                .total_cmp(&left.chance.unwrap_or(0.0))
        });
        detail.image = image(commodity, ImageSpec::ICON).or_else(|| {
            let matches = search(client, commodity["name"].as_str()?).ok()?;
            let id = rows(&matches["data"])
                .iter()
                .flat_map(|group| rows(&group["results"]))
                .find_map(|hit| linked_id(&hit["api_url"], "/api/items/"))?;
            image(&item(client, id)?, ImageSpec::ICON)
        });
    }
    detail
}

fn item(client: &Client, id: Uuid) -> Option<Value> {
    item_for_version(client, id, None)
}

fn item_for_version(client: &Client, id: Uuid, version: Option<&str>) -> Option<Value> {
    let mut url = api_url(&format!("/api/items/{id}"));
    if let Some(version) = version {
        url.query_pairs_mut().append_pair("version", version);
    }
    let response: Value = get(client, url).ok()?;
    response.get("data").cloned()
}

fn image(data: &Value, spec: ImageSpec) -> Option<Arc<RenderImage>> {
    let address = data["images"][0]["thumbnail_url"].as_str()?;
    image_cache::load(wiki_link(address)?, spec)
}

pub(crate) fn wiki_link(address: &str) -> Option<Url> {
    let url = Url::parse(address).ok()?;
    (url.scheme() == "https"
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
        && url.host_str().is_some_and(|host| {
            ["star-citizen.wiki", "starcitizen.tools"]
                .iter()
                .any(|domain| {
                    host == *domain
                        || host
                            .strip_suffix(domain)
                            .is_some_and(|part| part.ends_with('.'))
                })
        }))
    .then_some(url)
}

fn linked_id(value: &Value, path: &str) -> Option<Uuid> {
    let url = wiki_link(value.as_str()?)?;
    Uuid::parse_str(url.path().strip_prefix(path)?).ok()
}

fn id(value: &Value) -> Option<Uuid> {
    Uuid::parse_str(value.as_str()?).ok()
}

fn string(value: &Value) -> Option<String> {
    let text = value.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn usize_field(value: &Value) -> Option<usize> {
    usize::try_from(value.as_u64()?).ok()
}

fn rows(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

pub(super) fn normalized(name: &str) -> String {
    name.replace(QUOTES, "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn adds_mission_metadata_by_uuid_across_pages_without_overwriting_blueprint_rewards() {
        let wanted = "d3375f81-dd66-491c-bb6c-7c3eb3915766";
        let mut missions = [
            unlocking_mission(&json!({
                "title": "Entry Level Courier", "reward_scope": "Hauling", "chance": 0.5,
                "web_url": api_url(&format!("/missions/{wanted}")).as_str()
            })),
            unlocking_mission(&json!({"uuid": Uuid::nil()})),
        ];
        fill_missions(
            "Colossus",
            Some("test-LIVE"),
            &mut missions,
            &MissionCache::default(),
            |url| {
                let query: HashMap<_, _> = url.query_pairs().collect();
                assert_eq!(query["filter[blueprint_name]"], "Colossus");
                assert_eq!(query["filter[grouped]"], "false");
                assert_eq!(query["version"], "test-LIVE");
                let row = if query["page[number]"] == "1" {
                    json!({"title": "Entry Level Courier", "uuid": Uuid::nil(), "mission_giver": "Other",
                    "min_standing":{"name":"Applicant","min_reputation":0},"max_standing":null})
                } else {
                    json!({"uuid": wanted, "mission_giver": "FTL Courier", "mission_type": "Courier",
                    "min_standing":{"name":"Jr. Contractor","min_reputation":350},
                    "max_standing":{"name":"Contractor","min_reputation":750},
                    "has_prerequisites":true, "once_only":true, "shareable":false,"released":false,
                    "star_systems": ["Nyx"], "cooldown": {"personal_seconds": 65, "abandoned_seconds": 1}})
                };
                Ok(json!({"data": [row], "meta": {"last_page": 2}}))
            },
        );
        let mission = &missions[0];
        assert_eq!(mission.systems, ["Nyx"]);
        assert_eq!(mission.giver.as_deref(), Some("FTL Courier"));
        assert_eq!(mission.scope.as_deref(), Some("Hauling"));
        assert_eq!(mission.cooldown_seconds, Some(65));
        assert_eq!(mission.chance, Some(0.5));
        let conditions = mission.conditions.as_ref().unwrap();
        assert_eq!(conditions.faction.as_deref(), Some("FTL Courier"));
        assert!(conditions.prerequisites && conditions.once);
        assert!(conditions.unshareable && conditions.unreleased);
        assert!(matches!(
            &conditions.reputation,
            Requirement::Ranked {
                min: Some(Standing { points: 350, .. }),
                max: Some(Standing { points: 750, .. })
            }
        ));
    }

    #[test]
    fn js400_reads_the_nested_intersec_rank_and_reuses_it_for_other_blueprints() {
        let uuid = Uuid::new_v4();
        let faction = Uuid::new_v4();
        let mission = unlocking_mission(&json!({
            "title":"Tactical Strike Group Needed",
            "web_url":api_url(&format!("/missions/{uuid}")).as_str(),
            "reward_scope":"Assassination"
        }));
        let mut missions = [mission.clone()];
        let cache = MissionCache::default();
        let mut calls = 0;
        fill_missions("JS-400", Some("test-LIVE"), &mut missions, &cache, |url| {
            calls += 1;
            assert_eq!(url.path(), format!("/api/missions/{uuid}"));
            assert_eq!(url.query(), Some("version=test-LIVE"));
            Ok(json!({"data":{
                "uuid":uuid,"min_standing":null,"max_standing":null,
                "faction":{"name":"Other","uuid":Uuid::nil()},
                "prerequisite_groups":[{"required_count":1}],
                "reputation_prerequisite":{
                    "faction":"InterSec Defense Solutions","faction_uuid":faction,
                    "scope":"FactionReputation",
                    "min_standing":{"name":"Sr. Contractor","min_reputation":1650},
                    "max_standing":{"name":"Elite Contractor","min_reputation":21150}
                }
            }}))
        });
        assert_eq!(calls, 1);
        let c = missions[0].conditions.as_ref().unwrap();
        assert!(c.prerequisites);
        assert_eq!(c.faction_id, Some(faction));
        assert_eq!(c.reputation_scope.as_deref(), Some("FactionReputation"));
        let labels = Default::default();
        let assessment = crate::reputations::access::Directory::new(&[], &[], &labels).assess(c);
        assert_eq!(assessment.organization, "InterSec Defense Solutions");
        assert_eq!(assessment.requirement, "Rang minimum · Sr. Contractor");
        let mut shared = [mission.clone()];
        fill_missions("JS-300", Some("test-LIVE"), &mut shared, &cache, |_| {
            panic!("cache miss")
        });
        assert_eq!(shared[0].conditions, missions[0].conditions);
        let mut other = [mission];
        fill_missions("JS-500", Some("other-LIVE"), &mut other, &cache, |_| {
            Err("offline".into())
        });
        assert!(other[0].conditions.is_none());
    }

    #[test]
    fn only_missing_standings_need_a_detail_request_after_the_grouped_search() {
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        let mut missions =
            [first, second, second].map(|uuid| unlocking_mission(&json!({"uuid":uuid})));
        let mut calls = 0;
        fill_missions(
            "Test",
            None,
            &mut missions,
            &MissionCache::default(),
            |url| {
                calls += 1;
                if url.path() == "/api/missions" {
                    return Ok(json!({"data":[
                        {"uuid":first,"min_standing":{"name":"Applicant","min_reputation":0},"max_standing":null},
                        {"uuid":second,"min_standing":null,"max_standing":null,"has_prerequisites":true}
                    ]}));
                }
                assert_eq!(url.path(), format!("/api/missions/{second}"));
                Ok(json!({"data":{"uuid":second,"reputation_prerequisite":{
                    "faction":"InterSec Defense Solutions",
                    "min_standing":{"name":"Sr. Contractor","min_reputation":1650},"max_standing":null
                }}}))
            },
        );
        assert_eq!(calls, 2);
        let c = missions[1].conditions.as_ref().unwrap();
        assert!(c.prerequisites);
        assert!(matches!(
            c.reputation,
            Requirement::Ranked {
                min: Some(Standing { points: 1650, .. }),
                ..
            }
        ));
        assert_eq!(missions[1].conditions, missions[2].conditions);
    }

    #[test]
    fn missing_mission_details_cannot_be_confused_with_no_rank_listed() {
        assert_eq!(Requirement::parse(&json!({})), Requirement::Unknown);
        assert_eq!(
            Requirement::parse(&json!({"min_standing":null,"max_standing":null})),
            Requirement::Unspecified
        );
        assert_eq!(
            Requirement::parse(&json!({"min_standing":{"name":"Applicant"},"max_standing":null})),
            Requirement::Unknown
        );
        assert_eq!(
            Requirement::parse(&json!({
                "min_standing":{"name":"Contractor","min_reputation":750},
                "max_standing":{"name":"Applicant","min_reputation":0}
            })),
            Requirement::Unknown
        );
        let uuid = Uuid::new_v4();
        let mut missions = [unlocking_mission(&json!({"uuid":uuid,"title":"Contract"}))];
        fill_missions(
            "Example",
            None,
            &mut missions,
            &MissionCache::default(),
            |_| Err("offline".into()),
        );
        assert!(missions[0].conditions.is_none());
        fill_missions(
            "Example",
            None,
            &mut missions,
            &MissionCache::default(),
            |_| {
                Ok(json!({"data":{
                    "uuid":uuid,"faction":{"name":"Covalex"},"mission_giver":"Covalex Independent Contractors",
                    "min_standing":null, "max_standing":null
                }}))
            },
        );
        assert_eq!(
            missions[0].conditions.as_ref().unwrap().faction.as_deref(),
            Some("Covalex")
        );
    }

    #[test]
    fn acquisition_preview_keeps_material_units_and_quantities_without_the_wiki() {
        let summary = CachedRecipe {
            uuid: "1bfb2db6-2be8-4960-ae41-202cd89019a1".into(),
            ingredients: Some(vec![
                json!({"name":"Ouratite", "quantity_scu":0.03}),
                json!({"name":"Component", "quantity":2}),
            ]),
        };
        let preview = catalog_recipe_preview("Testudo Helmet Earthshake", summary).unwrap();
        assert_eq!(preview.ingredients[0].name, "Ouratite");
        assert_eq!(preview.ingredients[0].quantity_scu, Some(0.03));
        assert_eq!(preview.ingredients[1].quantity, Some(2.0));
    }

    #[test]
    #[ignore = "requires access to the public Star Citizen Wiki"]
    fn live_catalog_resolves_testudo_without_name_search() {
        let state = blueprint_import::ImportState::default();
        assert!(
            std::path::Path::new(&std::env::var_os("LOCALAPPDATA").unwrap())
                .starts_with(std::env::temp_dir())
        );
        blueprint_import::scan_blueprints(None, |_| {}, &state).unwrap();
        let name = "Testudo Helmet Earthshake";
        let summary = blueprint_import::cached_recipe(name).unwrap().unwrap();
        let id = summary.uuid.parse().unwrap();
        let preview = catalog_recipe_preview(name, summary).unwrap();
        let detail = fetch_recipe(name, Some(id)).unwrap().unwrap();
        assert!(!preview.ingredients.is_empty());
        assert_eq!(preview.ingredients.len(), detail.ingredients.len());
        assert_eq!(detail.name, name);
    }

    #[test]
    fn quoted_recipe_uses_the_blueprint_query_and_checks_the_variant() {
        let name = r#"Arclight "Midnight" Pistol"#;
        let wanted = "494617be-9487-4919-93ae-d17c059d4639";
        let url = find_recipe(name, |url| {
            assert_eq!(url.path(), "/api/blueprints");
            let query: HashMap<_, _> = url.query_pairs().collect();
            assert_eq!(query["filter[query]"], name);
            Ok(json!({"data": [
                {"output_name": "Arclight Pistol", "uuid": Uuid::nil()},
                {"output_name": name, "uuid": wanted}
            ]}))
        })
        .unwrap();
        assert_eq!(url, Some(api_url(&format!("/api/blueprints/{wanted}"))));
    }

    #[test]
    fn quoted_recipe_retries_typography_variants_without_using_global_search() {
        let mut queries = Vec::new();
        let name = r#"P8-SC "Midnight" SMG"#;
        let url = find_recipe(name, |url| {
            assert_eq!(url.path(), "/api/blueprints");
            let query: HashMap<_, _> = url.query_pairs().collect();
            queries.push(query["filter[query]"].to_string());
            if queries.len() == 1 {
                return Ok(json!({"data": []}));
            }
            Ok(json!({"data": [
                {"output_name": "P8-SC “Warhawk” SMG", "uuid": Uuid::nil()},
                {"output_name": "P8-SC\u{a0}“Midnight” SMG", "uuid": "ac82c642-ce82-49da-b18c-fce3c820ba34"}
            ]}))
        }).unwrap();
        assert_eq!(queries, [name, "P8-SC"]);
        assert_eq!(
            url,
            Some(api_url(
                "/api/blueprints/ac82c642-ce82-49da-b18c-fce3c820ba34"
            ))
        );
        assert_eq!(
            find_recipe(name, |url| {
                assert_eq!(url.path(), "/api/blueprints");
                Ok(json!({"data": [{"output_name": "P8-SC SMG", "uuid": Uuid::nil()}]}))
            }),
            Ok(None)
        );
    }

    #[test]
    #[ignore = "requires access to the public Star Citizen Wiki"]
    fn live_quoted_blueprints_resolve_to_the_correct_detail() {
        for name in [
            r#"Arclight "Midnight" Pistol"#,
            r#"P8-SC "Midnight" SMG"#,
            "SW16BR1 “Buzzsaw” Repeater",
        ] {
            let detail = recipe(name, None).unwrap().expect(name);
            assert_eq!(normalized(&detail.name), normalized(name));
        }
    }

    #[test]
    fn resolves_the_exact_blueprint_search_result_with_a_slug() {
        let mut paths = Vec::new();
        let url = find_recipe(" Surveyor ", |url| {
            paths.push(url.path().to_owned());
            match url.path() {
                "/api/blueprints" => Ok(json!({"data": [{"output_name": "Omnisky III Cannon"}]})),
                "/api/search" => Ok(json!({"data": [
                    {"type": "items", "results": [{"name": "Surveyor", "api_url": "https://api.star-citizen.wiki/api/items/surveyor"}]},
                    {"type": "blueprints", "results": [
                        {"name": "Surveyor-Lite", "api_url": "https://api.star-citizen.wiki/api/blueprints/surveyor-lite"},
                        {"name": "Surveyor", "api_url": "https://api.star-citizen.wiki/api/blueprints/surveyor"}
                    ]}
                ]})),
                path => panic!("Requête inattendue vers {path}"),
            }
        })
        .unwrap()
        .unwrap();
        assert_eq!(paths, ["/api/blueprints", "/api/search"]);
        assert_eq!(url, api_url("/api/blueprints/surveyor"));
        assert!(recipe_url(&json!("https://starcitizen.tools/api/blueprints/surveyor")).is_none());
    }

    #[test]
    fn reports_a_search_failure_separately_from_an_empty_result() {
        assert_eq!(
            find_recipe("Surveyor", |url| match url.path() {
                "/api/blueprints" => Ok(json!({"data": []})),
                _ => Err("HTTP 503".into()),
            }),
            Err("HTTP 503".into())
        );
        assert_eq!(
            find_recipe("Surveyor", |_| Ok(json!({"data": []}))),
            Ok(None)
        );
    }
}
