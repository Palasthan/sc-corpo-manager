use std::{sync::Arc, thread};

use gpui_kit::Image;
use reqwest::{Url, blocking::Client};
use serde_json::Value;
use uuid::Uuid;

use crate::{
    vehicles::thumbnail_at,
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
    pub total: usize,
    pub has_next: bool,
}

pub(super) struct Recipe {
    pub name: String,
    pub craft_time: Option<String>,
    pub image: Option<Arc<Image>>,
    pub url: Option<Url>,
    pub available_by_default: bool,
    pub missions: Vec<Mission>,
    pub ingredients: Vec<Ingredient>,
}

pub(super) struct Mission {
    pub title: String,
    pub scope: Option<String>,
    pub chance: Option<f64>,
    pub url: Option<Url>,
}

#[derive(Default)]
pub(super) struct Ingredient {
    pub name: String,
    pub quantity: Option<f64>,
    pub quantity_scu: Option<f64>,
    pub image: Option<Arc<Image>>,
    pub tags: Vec<String>,
    pub methods: Vec<String>,
    pub locations: Vec<Location>,
}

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
        total: usize_field(&response["meta"]["total"]).unwrap_or(data.len()),
        has_next: usize_field(&response["meta"]["last_page"]).map_or_else(
            || response["links"]["next"].is_string(),
            |last| number < last,
        ),
    })
}

pub(super) fn recipe(name: &str, recipe_id: Option<Uuid>) -> Result<Option<Recipe>, String> {
    let client = wiki_client()?;
    let recipe_id = match recipe_id {
        Some(id) => id,
        None => match find_recipe(&client, name)? {
            Some(id) => id,
            None => return Ok(None),
        },
    };
    let url = api_url(&format!("/api/blueprints/{recipe_id}"));
    let mut with_missions = url.clone();
    with_missions
        .query_pairs_mut()
        .append_pair("include", "unlocking_missions");
    let response: Value = get(&client, with_missions).or_else(|_| get(&client, url))?;
    let data = &response["data"];
    let Some(output_name) = string(&data["output_name"]) else {
        return Ok(None);
    };
    let (image, ingredients) = thread::scope(|scope| {
        let image_task = scope.spawn(|| {
            id(&data["output_item_uuid"])
                .and_then(|id| item(&client, id))
                .and_then(|item| image(&item))
        });
        let ingredients: Vec<_> = rows(&data["ingredients"])
            .iter()
            .map(|row| scope.spawn(|| ingredient(&client, row)))
            .collect();
        (
            image_task.join().ok().flatten(),
            ingredients
                .into_iter()
                .filter_map(|task| task.join().ok())
                .collect(),
        )
    });
    Ok(Some(Recipe {
        name: output_name,
        craft_time: string(&data["craft_time_label"]),
        image,
        url: string(&data["web_url"]).and_then(|url| wiki_link(&url)),
        available_by_default: data["is_available_by_default"].as_bool().unwrap_or(false),
        missions: rows(&data["unlocking_missions"])
            .iter()
            .map(|mission| Mission {
                title: string(&mission["title"])
                    .or_else(|| string(&mission["debug_name"]))
                    .unwrap_or_else(|| "Mission".into()),
                scope: string(&mission["reward_scope"]),
                chance: mission["chance"].as_f64(),
                url: string(&mission["web_url"]).and_then(|url| wiki_link(&url)),
            })
            .collect(),
        ingredients,
    }))
}

fn find_recipe(client: &Client, name: &str) -> Result<Option<Uuid>, String> {
    let mut url = api_url("/api/blueprints");
    url.query_pairs_mut()
        .append_pair("filter[output_name]", name)
        .append_pair("page[size]", "10");
    let target = normalized(name);
    let direct = get::<Value>(client, url);
    if let Ok(response) = &direct
        && let Some(id) = rows(&response["data"]).iter().find_map(|row| {
            let result = row["output_name"].as_str()?;
            (normalized(result) == target)
                .then(|| id(&row["uuid"]))
                .flatten()
        })
    {
        return Ok(Some(id));
    }
    let response = match search(client, name) {
        Ok(response) => response,
        Err(_) if direct.is_ok() => return Ok(None),
        Err(error) => return Err(error),
    };
    Ok(rows(&response["data"])
        .iter()
        .filter(|group| group["type"] == "blueprints")
        .flat_map(|group| rows(&group["results"]))
        .find_map(|row| {
            let result = row["name"].as_str()?;
            (normalized(result) == target)
                .then(|| linked_id(&row["api_url"], "/api/blueprints/"))
                .flatten()
        }))
}

fn search(client: &Client, name: &str) -> Result<Value, String> {
    let mut url = api_url("/api/search");
    url.query_pairs_mut().append_pair("filter[query]", name);
    get(client, url)
}

fn ingredient(client: &Client, row: &Value) -> Ingredient {
    let mut detail = Ingredient {
        name: string(&row["name"]).unwrap_or_else(|| "Matériau".into()),
        quantity: row["quantity"].as_f64(),
        quantity_scu: row["quantity_scu"].as_f64(),
        ..Ingredient::default()
    };
    if row["kind"] == "item" {
        if let Some(item) = id(&row["item_uuid"]).and_then(|id| item(client, id)) {
            detail.image = image(&item);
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
        detail.image = image(commodity).or_else(|| {
            let matches = search(client, commodity["name"].as_str()?).ok()?;
            let id = rows(&matches["data"])
                .iter()
                .flat_map(|group| rows(&group["results"]))
                .find_map(|hit| linked_id(&hit["api_url"], "/api/items/"))?;
            image(&item(client, id)?)
        });
    }
    detail
}

fn item(client: &Client, id: Uuid) -> Option<Value> {
    let response: Value = get(client, api_url(&format!("/api/items/{id}"))).ok()?;
    response.get("data").cloned()
}

fn image(data: &Value) -> Option<Arc<Image>> {
    let address = data["images"][0]["thumbnail_url"].as_str()?;
    thumbnail_at(wiki_link(address)?)
}

fn wiki_link(address: &str) -> Option<Url> {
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
    name.replace(['"', '\'', '«', '»'], "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}
