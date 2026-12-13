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
struct WikiItem {
    uuid: String,
    name: String,
    slug: Option<String>,
    classification_label: Option<String>,
    classification: Option<String>,
    type_label: Option<String>,
    size: Option<u32>,
    grade: Option<String>,
    #[serde(rename = "class")]
    item_class: Option<String>,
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

pub fn load_catalog() -> Result<Vec<CatalogItem>, String> {
    let client = wiki_client()?;
    let mut items = Vec::new();
    let mut page = 1;
    loop {
        let mut url = api_url("/api/items");
        url.query_pairs_mut()
            .append_pair("sort", "name")
            .append_pair("filter[category]", "vehicle-components")
            .append_pair("page[size]", "50")
            .append_pair("page[number]", &page.to_string());
        let response: WikiPage = get(&client, url)?;
        if response.data.is_empty() && page < response.meta.last_page {
            return Err("Le catalogue des composants est incomplet. Réessaie.".into());
        }
        items.extend(response.data);
        if page >= response.meta.last_page {
            break;
        }
        page += 1;
    }
    let items = catalog_items(items);
    if items.is_empty() {
        return Err("Le Wiki n’a renvoyé aucun composant. Réessaie.".into());
    }
    Ok(items)
}

fn catalog_items(mut items: Vec<WikiItem>) -> Vec<CatalogItem> {
    let mut seen = HashSet::new();
    items.retain(|item| {
        !item.name.trim().is_empty()
            && uuid::Uuid::parse_str(&item.uuid).is_ok()
            && seen.insert(item.uuid.clone())
    });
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
                    item_uuid: item.uuid,
                    name: item.name,
                    classification: item
                        .classification_label
                        .filter(present)
                        .or_else(|| item.type_label.filter(present))
                        .or_else(|| item.classification.filter(present)),
                    size: item.size,
                    grade: item.grade.filter(present),
                    item_class: item.item_class.filter(present),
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
    fn loads_multiple_pages_of_vehicle_components() {
        let items = load_catalog().unwrap();
        assert!(items.len() > 50);
        for classification in ["Shield", "Quantum Drive", "Cooler"] {
            assert!(
                items
                    .iter()
                    .any(|item| item.component.classification.as_deref() == Some(classification))
            );
        }
    }

    #[test]
    fn wiki_components_keep_homonyms_and_use_the_classification_label() {
        let rows = serde_json::from_value(json!([
            {"uuid": ITEM, "name": "Aither", "slug": "aither", "type_label": "Engine",
             "classification_label": "Quantum Drive", "size": 2, "grade": "C", "class": "Civilian"},
            {"uuid": ITEM, "name": "Aither"},
            {"uuid": VARIANT, "name": "Aither", "slug": "aither-2", "type_label": "Quantum Drive"},
        ]))
        .unwrap();
        let catalog = catalog_items(rows);
        assert_eq!(catalog.len(), 2);
        assert_eq!(catalog[0].label, "Aither · aither");
        assert_eq!(catalog[1].label, "Aither · aither-2");
        assert_eq!(
            catalog[0].component.classification.as_deref(),
            Some("Quantum Drive")
        );
        assert_eq!(catalog[0].component.grade.as_deref(), Some("C"));
        assert_eq!(catalog[0].component.item_class.as_deref(), Some("Civilian"));
        assert_eq!(catalog[1].component.size, None);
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
