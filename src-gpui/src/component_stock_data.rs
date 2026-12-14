use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    backend::{ApiError, Authenticated},
    expense_queue::PendingEntry,
    wiki::{api_url, get, wiki_client},
};

pub const TABLE: &str = "component_stock";

#[derive(Clone, Deserialize, Serialize)]
pub struct Component {
    pub item_uuid: String,
    pub name: String,
    pub classification: Option<String>,
    pub size: Option<u32>,
    pub grade: Option<String>,
    #[serde(rename = "class")]
    pub item_class: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct ComponentDeposit {
    pub id: String,
    pub location: String,
    #[serde(flatten)]
    pub component: Component,
}

impl PendingEntry for ComponentDeposit {
    const DIRECTORY: &'static str = "pending-stock-components";
    const ID_PREFIX: &'static str = "cmp_";

    fn id(&self) -> &str {
        &self.id
    }
}

#[derive(Clone, Deserialize)]
pub struct ComponentLot {
    #[serde(flatten)]
    pub deposit: ComponentDeposit,
    pub owner_id: String,
    pub owner: String,
    pub revision: u64,
}

#[derive(Clone)]
pub struct CatalogItem {
    pub component: Component,
    pub label: String,
}

#[derive(Deserialize)]
pub struct WikiItem {
    uuid: String,
    name: String,
    slug: Option<String>,
    classification_label: Option<String>,
    classification: Option<String>,
    type_label: Option<String>,
    vehicle_weapon: Option<WikiWeapon>,
    size: Option<u32>,
    grade: Option<String>,
    #[serde(rename = "class")]
    item_class: Option<String>,
}

#[derive(Deserialize)]
struct WikiWeapon {
    #[serde(rename = "type")]
    kind: Option<String>,
}

#[derive(Clone, Copy)]
pub enum CatalogSource {
    Components,
    Weapons,
}

impl CatalogSource {
    pub const ALL: [Self; 2] = [Self::Components, Self::Weapons];

    pub fn label(self) -> &'static str {
        match self {
            Self::Components => "Composants",
            Self::Weapons => "Armes de vaisseau",
        }
    }

    fn path(self) -> &'static str {
        match self {
            Self::Components => "/api/items",
            Self::Weapons => "/api/vehicle-weapons",
        }
    }
}

#[derive(Deserialize)]
struct WikiPage {
    data: Vec<WikiItem>,
    meta: WikiPageMeta,
}

#[derive(Deserialize)]
struct WikiPageMeta {
    last_page: usize,
}

pub fn load_catalog(source: CatalogSource) -> Result<Vec<WikiItem>, String> {
    let client = wiki_client()?;
    let mut items = Vec::new();
    let mut page = 1;
    loop {
        let mut url = api_url(source.path());
        {
            let mut query = url.query_pairs_mut();
            query
                .append_pair("sort", "name")
                .append_pair("page[size]", "50")
                .append_pair("page[number]", &page.to_string());
            if matches!(source, CatalogSource::Components) {
                query.append_pair("filter[category]", "vehicle-components");
            }
        }
        let response: WikiPage = get(&client, url)?;
        if response.data.is_empty() && page < response.meta.last_page {
            return Err("Le catalogue du Wiki est incomplet.".into());
        }
        items.extend(response.data);
        if page >= response.meta.last_page {
            break;
        }
        page += 1;
    }
    items.retain(WikiItem::is_selectable);
    if items.is_empty() {
        return Err("Le catalogue du Wiki est vide.".into());
    }
    Ok(items)
}

impl WikiItem {
    fn is_selectable(&self) -> bool {
        !self.name.trim().is_empty() && uuid::Uuid::parse_str(&self.uuid).is_ok()
    }
}

pub fn catalog_items<'a>(items: impl IntoIterator<Item = &'a WikiItem>) -> Vec<CatalogItem> {
    let mut seen = HashSet::new();
    let items: Vec<_> = items
        .into_iter()
        .filter(|item| seen.insert(item.uuid.as_str()))
        .collect();
    let mut names = HashMap::new();
    for item in &items {
        *names.entry(item.name.to_lowercase()).or_insert(0) += 1;
    }
    let present = |value: &String| !value.trim().is_empty();
    items
        .into_iter()
        .map(|item| {
            let label = if names[&item.name.to_lowercase()] > 1 {
                let variant = item.slug.as_deref().unwrap_or(&item.uuid);
                format!("{} · {variant}", item.name)
            } else {
                item.name.clone()
            };
            CatalogItem {
                label,
                component: Component {
                    item_uuid: item.uuid.clone(),
                    name: item.name.clone(),
                    classification: [
                        item.vehicle_weapon
                            .as_ref()
                            .and_then(|weapon| weapon.kind.as_ref()),
                        item.classification_label.as_ref(),
                        item.type_label.as_ref(),
                        item.classification.as_ref(),
                    ]
                    .into_iter()
                    .flatten()
                    .find(|value| present(value))
                    .cloned(),
                    size: item.size,
                    grade: item.grade.as_ref().filter(|value| present(value)).cloned(),
                    item_class: item
                        .item_class
                        .as_ref()
                        .filter(|value| present(value))
                        .cloned(),
                },
            }
        })
        .collect()
}

pub enum ComponentUpdate {
    Saved(ComponentLot),
    Removed(String),
}

pub enum ComponentChange {
    Edit(ComponentDeposit, u64),
    Delete(String, u64),
}

impl ComponentChange {
    pub fn send(self, api: &Authenticated) -> Result<ComponentUpdate, ApiError> {
        match self {
            Self::Edit(deposit, revision) => {
                let response = api.call(json!({
                    "action": "component_stock_edit", "id": deposit.id,
                    "expectedRevision": revision, "data": deposit,
                }))?;
                saved(response.item, &deposit.id)
            }
            Self::Delete(id, revision) => {
                let response = api.call(json!({
                    "action": "component_stock_delete", "id": id, "expectedRevision": revision,
                }))?;
                if response.removed_id.as_deref() != Some(&id) {
                    return Err(invalid_response());
                }
                Ok(ComponentUpdate::Removed(id))
            }
        }
    }
}

fn invalid_response() -> ApiError {
    ApiError::Backend("Le classeur a renvoyé une réponse incomplète pour les composants.".into())
}

fn saved(item: Value, id: &str) -> Result<ComponentUpdate, ApiError> {
    let lot: ComponentLot = serde_json::from_value(item).map_err(|_| invalid_response())?;
    if lot.deposit.id != id {
        return Err(invalid_response());
    }
    Ok(ComponentUpdate::Saved(lot))
}

#[derive(Deserialize)]
struct DepositResult {
    id: String,
    ok: bool,
    item: Option<Value>,
    #[serde(rename = "removedId")]
    removed_id: Option<String>,
    error: Option<String>,
}

pub fn send_deposits(
    api: &Authenticated,
    deposits: Vec<ComponentDeposit>,
) -> Result<Vec<(String, Result<ComponentUpdate, ApiError>)>, ApiError> {
    let response = api.call(json!({
        "action": "component_stock_deposit_many",
        "deposits": deposits.iter().map(|deposit| json!({"id": deposit.id, "data": deposit})).collect::<Vec<_>>(),
    }))?;
    let results: Vec<DepositResult> =
        serde_json::from_value(response.results).map_err(|_| invalid_response())?;
    if results.len() != deposits.len() {
        return Err(invalid_response());
    }
    let mut results: HashMap<_, _> = results
        .into_iter()
        .map(|row| (row.id.clone(), row))
        .collect();
    deposits
        .into_iter()
        .map(|deposit| {
            let result = results.remove(&deposit.id).ok_or_else(invalid_response)?;
            let update = match (result.ok, result.item, result.removed_id) {
                (true, Some(item), None) => saved(item, &deposit.id),
                (true, None, Some(id)) if id == deposit.id => Ok(ComponentUpdate::Removed(id)),
                (true, _, _) => Err(invalid_response()),
                (false, _, _) => Err(ApiError::Backend(
                    result.error.unwrap_or_else(|| "Dépôt refusé.".into()),
                )),
            };
            Ok((deposit.id, update))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::tests::fixture;

    const ITEM: &str = "00000000-0000-4000-8000-000000000001";
    const VARIANT: &str = "00000000-0000-4000-8000-000000000002";

    #[test]
    #[ignore = "requires access to the public Star Citizen Wiki"]
    fn loads_multiple_pages_of_vehicle_components_and_weapons() {
        let components = load_catalog(CatalogSource::Components).unwrap();
        let weapons = load_catalog(CatalogSource::Weapons).unwrap();
        assert!(components.len() > 50);
        assert!(weapons.len() > 50);
        let items = catalog_items(components.iter().chain(&weapons));
        assert!(items.len() > 50);
        for classification in [
            "Shield",
            "Quantum Drive",
            "Cooler",
            "Ballistic Cannon",
            "Rocket Pod",
        ] {
            assert!(
                items
                    .iter()
                    .any(|item| item.component.classification.as_deref() == Some(classification))
            );
        }
    }

    #[test]
    fn wiki_components_keep_homonyms_and_use_the_classification_label() {
        let rows: Vec<WikiItem> = serde_json::from_value(json!([
            {"uuid": ITEM, "name": "Aither", "slug": "aither", "type_label": "Engine",
             "classification_label": "Quantum Drive", "size": 2, "grade": "C", "class": "Civilian"},
            {"uuid": ITEM, "name": "Aither"},
            {"uuid": VARIANT, "name": "Aither", "slug": "aither-2", "type_label": "Quantum Drive"},
            {"uuid": "00000000-0000-4000-8000-000000000003", "name": "Jericho",
             "classification_label": "Rocket", "size": 3, "vehicle_weapon":{"type":"Rocket Pod"}},
            {"uuid": "00000000-0000-4000-8000-000000000004", "name": "Deathroll S2 Gatling",
             "classification_label": "Gun", "vehicle_weapon":{"type":""}},
        ]))
        .unwrap();
        let catalog = catalog_items(&rows);
        assert_eq!(catalog.len(), 4);
        assert_eq!(catalog[0].label, "Aither · aither");
        assert_eq!(catalog[1].label, "Aither · aither-2");
        assert_eq!(
            catalog[0].component.classification.as_deref(),
            Some("Quantum Drive")
        );
        assert_eq!(catalog[0].component.grade.as_deref(), Some("C"));
        assert_eq!(catalog[0].component.item_class.as_deref(), Some("Civilian"));
        assert_eq!(catalog[1].component.size, None);
        assert_eq!(
            catalog[2].component.classification.as_deref(),
            Some("Rocket Pod")
        );
        assert_eq!(catalog[3].component.classification.as_deref(), Some("Gun"));
    }

    #[test]
    fn deposit_response_correlates_saved_and_deleted_rows_by_id() {
        let deposit = |id| -> ComponentDeposit {
            serde_json::from_value(json!({
                "id": id, "item_uuid": ITEM, "name": "Aither", "location": "Orison", "size": 2,
            }))
            .unwrap()
        };
        let first = deposit("cmp_first");
        let second = deposit("cmp_second");
        let mut saved_lot = serde_json::to_value(&first).unwrap();
        saved_lot["owner_id"] = json!("member-1");
        saved_lot["owner"] = json!("Ada");
        saved_lot["revision"] = json!(1);
        let (api, server) = fixture(vec![json!({"ok": true, "results": [
            {"id": second.id, "ok": true, "item": null, "removedId": second.id},
            {"id": first.id, "ok": true, "item": saved_lot},
        ]})]);
        let responses = send_deposits(&api, vec![first, second])
            .map_err(ApiError::message)
            .unwrap();
        assert!(matches!(&responses[0].1, Ok(ComponentUpdate::Saved(lot)) if lot.owner == "Ada"));
        assert!(matches!(&responses[1].1, Ok(ComponentUpdate::Removed(id)) if id == "cmp_second"));
        let calls = server.join().unwrap();
        assert_eq!(calls[0]["action"], "component_stock_deposit_many");
        assert_eq!(calls[0]["deposits"][0]["data"]["item_uuid"], ITEM);
        assert_eq!(calls[0]["deposits"][1]["id"], "cmp_second");
    }
}
