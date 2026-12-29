use std::{
    collections::BTreeSet,
    sync::{Arc, OnceLock},
};

use gpui_kit::RenderImage;
use reqwest::Url;
use serde_json::Value;

use crate::{
    image_cache::{self, ImageSpec},
    wiki::{api_url, get, is_rsi_url, wiki_client},
};

#[derive(Clone)]
pub struct Vehicle {
    pub name: String,
    pub manufacturer: String,
    pub size: String,
    pub crew: String,
    pub cargo: String,
    pub category: Option<String>,
    pub capacity_scu: Option<f64>,
    pub msrp: String,
    pub wiki: Option<Url>,
    pub rsi: Option<Url>,
    thumbnail: Option<Url>,
}

// The paginated index already includes every field displayed in the fleet.
struct Model {
    vehicle: Vehicle,
    aliases: Vec<String>,
}

static MODELS: OnceLock<Vec<Model>> = OnceLock::new();

fn models() -> Result<&'static [Model], String> {
    if let Some(models) = MODELS.get() {
        return Ok(models);
    }
    let client = wiki_client()?;
    let mut models = Vec::new();
    for number in 1..=100 {
        let mut url = api_url("/api/vehicles");
        url.query_pairs_mut()
            .append_pair("page[size]", "100")
            .append_pair("page[number]", &number.to_string());
        let page: Value = get(&client, url)?;
        let rows = page["data"]
            .as_array()
            .filter(|rows| !rows.is_empty())
            .ok_or("Liste de vaisseaux indisponible sur le Wiki.")?;
        models.extend(rows.iter().filter_map(|row| {
            let name = row["name"].as_str()?;
            Some(Model {
                vehicle: decode_vehicle(row, name),
                aliases: ["game_name", "slug", "class_name"]
                    .into_iter()
                    .filter_map(|key| row[key].as_str().map(str::to_owned))
                    .collect(),
            })
        }));
        if page["meta"]["last_page"]
            .as_u64()
            .is_some_and(|last| number >= last)
        {
            return Ok(MODELS.get_or_init(|| models));
        }
    }
    Err("Pagination des vaisseaux invalide.".into())
}

pub fn names() -> Result<Vec<String>, String> {
    Ok(models()?
        .iter()
        .map(|m| m.vehicle.name.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect())
}

fn indexed_model(name: &str) -> Option<Vehicle> {
    let list = models().ok()?;
    list.iter()
        .find(|m| m.vehicle.name.eq_ignore_ascii_case(name))
        .or_else(|| {
            list.iter().find(|m| {
                m.aliases
                    .iter()
                    .any(|alias| alias.eq_ignore_ascii_case(name))
            })
        })
        .map(|m| m.vehicle.clone())
}

pub fn find(model: &str) -> Result<Option<Vehicle>, String> {
    if let Some(vehicle) = indexed_model(model.trim()) {
        return Ok(Some(vehicle));
    }
    let client = wiki_client()?;
    let mut search = api_url("/api/search");
    search
        .query_pairs_mut()
        .append_pair("filter[query]", model.trim());
    let response: Value = get(&client, search)?;
    let groups = response["data"]
        .as_array()
        .ok_or("Résultats de recherche vaisseau indisponibles.")?;
    let path = groups
        .iter()
        .find(|group| group["type"] == "vehicles")
        .and_then(|group| group["results"][0]["api_url"].as_str())
        .and_then(|address| Url::parse(address).ok());
    let Some(path) = path.filter(|url| url.path().starts_with("/api/vehicles/")) else {
        return Ok(None);
    };
    let detail: Value = get(&client, api_url(path.path()))?;
    Ok(detail["data"]
        .as_object()
        .map(|_| decode_vehicle(&detail["data"], model)))
}

pub fn find_by_name(model: &str) -> Result<Option<Vehicle>, String> {
    let model = model.trim();
    if let Some(vehicle) = indexed_model(model) {
        return Ok(Some(vehicle));
    }
    let client = wiki_client()?;
    let mut url = api_url("/api/vehicles");
    url.path_segments_mut()
        .expect("Valid Wiki base URL")
        .push(model);
    let response: Value = get(&client, url)?;
    let data = &response["data"];
    Ok(["name", "game_name", "slug", "class_name"]
        .iter()
        .filter_map(|&key| data[key].as_str())
        .any(|identifier| identifier.eq_ignore_ascii_case(model))
        .then(|| decode_vehicle(data, model)))
}

pub fn thumbnail(vehicle: &Vehicle) -> Option<Arc<RenderImage>> {
    image_cache::load(vehicle.thumbnail.clone()?, ImageSpec::SHIP_PREVIEW)
}

fn decode_vehicle(value: &Value, model: &str) -> Vehicle {
    let size = field(&value["size"]).or_else(|| field(&value["size_class"]));
    Vehicle {
        name: value["name"].as_str().unwrap_or(model).to_owned(),
        manufacturer: field(&value["manufacturer"]["name"]).unwrap_or_else(unavailable),
        size: size.unwrap_or_else(unavailable),
        crew: field(&value["crew"]).unwrap_or_else(unavailable),
        cargo: field(&value["cargo_capacity"])
            .map_or_else(unavailable, |cargo| format!("{cargo} SCU")),
        category: french_category(value),
        capacity_scu: value["cargo_capacity"].as_f64().filter(|&scu| scu >= 0.0),
        msrp: field(&value["msrp"]).map_or_else(unavailable, |price| format!("${price}")),
        wiki: secure_url(&value["web_url"]).filter(|url| {
            host_matches(url, "star-citizen.wiki") || host_matches(url, "starcitizen.tools")
        }),
        rsi: secure_url(&value["pledge_url"]).filter(is_rsi_url),
        thumbnail: secure_url(&value["images"][0]["thumbnail_url"]),
    }
}

fn french_category(value: &Value) -> Option<String> {
    let category = value["type"]["fr_FR"]
        .as_str()
        .filter(|category| !category.trim().is_empty());
    match category {
        Some("Industrial") => Some("Industriel".into()),
        Some(category) => Some(category.to_owned()),
        None => match value["career"].as_str()? {
            "Combat" => Some("Combat".into()),
            "Competition" => Some("Compétition".into()),
            "Exploration" => Some("Exploration".into()),
            "Generalist" | "Multi-Role" => Some("Polyvalent".into()),
            "Industrial" => Some("Industriel".into()),
            "Support" => Some("Soutien".into()),
            "Transporter" => Some("Transporteur".into()),
            _ => None,
        },
    }
}

fn host_matches(url: &Url, domain: &str) -> bool {
    url.host_str().is_some_and(|host| {
        host == domain
            || host
                .strip_suffix(domain)
                .is_some_and(|prefix| prefix.ends_with('.'))
    })
}

fn secure_url(value: &Value) -> Option<Url> {
    Url::parse(value.as_str()?).ok().filter(|url| {
        url.scheme() == "https" && url.username().is_empty() && url.password().is_none()
    })
}

fn field(value: &Value) -> Option<String> {
    match value {
        Value::String(value) if !value.is_empty() => Some(value.clone()),
        Value::Number(value) => Some(value.to_string()),
        Value::Object(value) => ["fr_FR", "en_EN", "label", "name"].iter().find_map(|name| {
            value.get(*name).and_then(|field| match field {
                Value::String(value) if !value.is_empty() => Some(value.clone()),
                Value::Number(number) => Some(number.to_string()),
                _ => None,
            })
        }),
        _ => None,
    }
}

fn unavailable() -> String {
    "—".into()
}

#[cfg(test)]
mod tests {
    use super::{decode_vehicle, is_rsi_url};
    use reqwest::Url;
    use serde_json::json;

    #[test]
    #[ignore = "requires access to the public Star Citizen Wiki"]
    fn live_fleet_resolves_display_and_game_names_from_the_index() {
        assert!(super::names().unwrap().len() > 100);
        assert_eq!(
            super::find_by_name("Cutlass Black").unwrap().unwrap().name,
            "Cutlass Black"
        );
        assert_eq!(
            super::find("Anvil Carrack").unwrap().unwrap().name,
            "Carrack"
        );
    }

    #[test]
    fn vehicle_detail_accepts_localized_fields_and_validates_rsi_links() {
        let vehicle = decode_vehicle(
            &json!({
                "name": "Nomad", "manufacturer": {"name": {"fr_FR": "Consolidated Outland"}},
                "size_class": "Petit", "crew": 1, "cargo_capacity": 24, "msrp": 80,
                "type": {"en_EN": "Transporter", "fr_FR": "Transporteur"},
                "pledge_url": "https://robertsspaceindustries.com/pledge/ships/nomad/Nomad",
            }),
            "fallback",
        );
        assert_eq!(
            (
                vehicle.name.as_str(),
                vehicle.manufacturer.as_str(),
                vehicle.size.as_str(),
                vehicle.cargo.as_str()
            ),
            ("Nomad", "Consolidated Outland", "Petit", "24 SCU")
        );
        assert!(vehicle.rsi.is_some());
        assert_eq!(vehicle.category.as_deref(), Some("Transporteur"));
        assert_eq!(vehicle.capacity_scu, Some(24.0));
        for url in [
            "http://robertsspaceindustries.com/",
            "https://fake-robertsspaceindustries.com/",
            "https://robertsspaceindustries.com.other.test/",
            "https://user@robertsspaceindustries.com/",
        ] {
            assert!(!is_rsi_url(&Url::parse(url).unwrap()));
        }
    }

    #[test]
    fn vehicle_category_falls_back_to_career_and_zero_cargo_is_available() {
        let vehicle = decode_vehicle(
            &json!({"type": null, "career": "Competition", "cargo_capacity": 0}),
            "Dragonfly Star Kitten",
        );
        assert_eq!(vehicle.category.as_deref(), Some("Compétition"));
        assert_eq!(vehicle.capacity_scu, Some(0.0));
    }
}
