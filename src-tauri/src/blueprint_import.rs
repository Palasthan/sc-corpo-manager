use crate::{inventory, storage};
use serde::Serialize;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Arc, Mutex};
use tauri::ipc::Channel;

#[derive(Default)]
pub struct ImportState(Arc<Mutex<Option<ImportSession>>>);

struct ImportSession {
    catalog: inventory::Catalog,
    pending: BTreeSet<String>,
}

#[derive(Serialize)]
struct Recipe {
    key: String,
    name: String,
    category: String,
}

#[derive(Serialize)]
struct PendingRecipe {
    key: String,
    name: String,
    source: String,
    line: usize,
}

#[derive(Serialize)]
pub struct Analysis {
    catalog: Vec<Recipe>,
    recipes: Vec<String>,
    pending: Vec<PendingRecipe>,
    files_read: usize,
    unknown: usize,
    unread: Vec<String>,
    profile_warning: Option<String>,
}

#[tauri::command]
pub fn blueprint_folder() -> Result<String, String> {
    let root = storage::app_data_dir().map_err(|error| error.to_string())?;
    storage::load_profile(&root.join("profile.json"))
        .map(|profile| profile.map_or_else(String::new, |profile| profile.folder))
        .map_err(|error| format!("Impossible de lire le dossier mémorisé : {error}"))
}

#[tauri::command]
pub async fn choose_blueprint_folder(folder: String) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut dialog = rfd::FileDialog::new().set_title("Choisir le dossier Star Citizen");
        let path = Path::new(&folder);
        if path.is_dir() {
            dialog = dialog.set_directory(path);
        }
        dialog
            .pick_folder()
            .map(|path| path.to_string_lossy().into_owned())
    })
    .await
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn scan_blueprints(
    folder: Option<String>,
    progress: Channel<String>,
    state: tauri::State<'_, ImportState>,
) -> Result<Analysis, String> {
    let session = Arc::clone(&state.0);
    tauri::async_runtime::spawn_blocking(move || {
        let root = storage::app_data_dir().map_err(|error| error.to_string())?;
        let folder = folder.as_deref().map(str::trim);
        let live = folder
            .map(|path| inventory::find_live(Path::new(path)))
            .transpose()?;
        let report = |text: String| {
            let _ = progress.send(text);
        };
        report("Chargement du référentiel de recettes…".into());
        let cache = root.join("blueprint-categories.json");
        let label_cache = root.join("blueprint-labels.json");
        let (catalog, labels) = std::thread::scope(|scope| {
            let catalog = scope.spawn(|| inventory::load_catalog(&cache));
            let labels = live
                .as_ref()
                .map(|_| scope.spawn(|| inventory::load_english_labels(&label_cache)));
            Ok::<_, String>((
                catalog
                    .join()
                    .map_err(|_| "Le chargement du référentiel a échoué.")?,
                labels
                    .map(|worker| worker.join())
                    .transpose()
                    .map_err(|_| "Le chargement des traductions a échoué.")?,
            ))
        })?;
        if catalog.names.is_empty() {
            return Err(
                "Référentiel indisponible. Vérifie la connexion au Wiki et réessaie.".into(),
            );
        }
        let mut profile_warning = None;
        let scan = match (live, labels) {
            (Some(live), Some(labels)) => {
                let associations =
                    inventory::load_recipe_associations(&root.join("blueprint-aliases.json"));
                let scan = inventory::scan(&live, &catalog, &labels, None, &associations, &report)?;
                if let Some(folder) = folder {
                    profile_warning = storage::save_profile(
                        &root.join("profile.json"),
                        &storage::Profile {
                            folder: folder.into(),
                        },
                    )
                    .err()
                    .map(|error| format!("Impossible de mémoriser le dossier : {error}"));
                }
                scan
            }
            _ => inventory::Scan::default(),
        };
        let analysis = Analysis {
            catalog: catalog
                .names
                .iter()
                .map(|(key, name)| Recipe {
                    key: key.clone(),
                    name: name.clone(),
                    category: catalog.categories.get(key).cloned().unwrap_or_default(),
                })
                .collect(),
            recipes: canonical_selection(&catalog, &scan.recipes)?,
            pending: scan
                .unidentified
                .iter()
                .map(|(key, entry)| PendingRecipe {
                    key: key.clone(),
                    name: entry.name.clone(),
                    source: entry.source.to_string_lossy().into_owned(),
                    line: entry.line,
                })
                .collect(),
            files_read: scan.files_read,
            unknown: scan.unknown,
            unread: scan.unread,
            profile_warning,
        };
        *session
            .lock()
            .map_err(|_| "Session d’analyse indisponible.")? = Some(ImportSession {
            catalog,
            pending: scan.unidentified.into_keys().collect(),
        });
        Ok(analysis)
    })
    .await
    .map_err(|error| error.to_string())?
}

fn canonical_selection(
    catalog: &inventory::Catalog,
    detected: &[String],
) -> Result<Vec<String>, String> {
    let mut seen = BTreeSet::new();
    let mut keys = Vec::new();
    for name in detected {
        let key = catalog.canonical_key(&inventory::recipe_key(name))
            .ok_or_else(|| format!("Nom Wiki introuvable pour « {name} ». Recharge le référentiel et relance l’analyse."))?;
        if seen.insert(key) {
            keys.push(key.to_owned());
        }
    }
    Ok(keys)
}

#[tauri::command]
pub fn associate_blueprint(
    source: String,
    target: String,
    state: tauri::State<'_, ImportState>,
) -> Result<(), String> {
    let mut guard = state
        .0
        .lock()
        .map_err(|_| "Session d’analyse indisponible.")?;
    let session = guard
        .as_mut()
        .ok_or("Lance d’abord l’analyse des journaux.")?;
    if !session.pending.contains(&source) {
        return Err("Cette recette ne figure plus parmi les recettes à identifier.".into());
    }
    let name = session
        .catalog
        .names
        .get(&target)
        .ok_or("Choisis une recette du référentiel.")?;
    let canonical = session
        .catalog
        .item_ids
        .iter()
        .find_map(|(id, item)| (item == name).then_some(id.as_str()))
        .unwrap_or(&target);
    let root = storage::app_data_dir().map_err(|error| error.to_string())?;
    let path = root.join("blueprint-aliases.json");
    let mut associations = inventory::load_recipe_associations(&path);
    associations.insert(source.clone(), canonical.to_owned());
    inventory::write_cache(&path, &associations)
        .map_err(|error| format!("Impossible de mémoriser l’association : {error}"))?;
    session.pending.remove(&source);
    Ok(())
}

#[tauri::command]
pub fn prepare_blueprint_import(
    keys: Vec<String>,
    state: tauri::State<'_, ImportState>,
) -> Result<serde_json::Value, String> {
    let guard = state
        .0
        .lock()
        .map_err(|_| "Session d’analyse indisponible.")?;
    let session = guard.as_ref().ok_or("Charge d’abord le référentiel.")?;
    prepare_payload(session, &keys)
}

fn prepare_payload(session: &ImportSession, keys: &[String]) -> Result<serde_json::Value, String> {
    let recipes = keys
        .iter()
        .map(|key| {
            let name = session
                .catalog
                .names
                .get(key)
                .ok_or("Une recette sélectionnée ne fait plus partie de l’analyse. Relance l’analyse des journaux.")?;
            let category = session
                .catalog
                .categories
                .get(key)
                .map_or("", String::as_str);
            Ok((name.as_str(), category))
        })
        .collect::<Result<Vec<_>, &str>>()?;
    let payload = inventory::payload(recipes)?;
    serde_json::from_str(&payload).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn imports_the_wiki_name_once_for_base_recipe_and_detected_grade_variants() {
        let name = "Surveyor Civilian A";
        let key = inventory::recipe_key(name);
        let mut catalog = inventory::Catalog::default();
        catalog.names.insert("surveyor".into(), "Surveyor".into());
        catalog.categories.insert("surveyor".into(), "Radar".into());
        catalog.categories.insert(key, "Radar".into());
        let selection = canonical_selection(&catalog, &[name.into(), "Surveyor".into()]).unwrap();
        assert!(canonical_selection(&catalog, &["Surveyor Civilian D".into()]).is_err());
        let session = ImportSession {
            catalog,
            pending: BTreeSet::new(),
        };
        assert_eq!(
            prepare_payload(&session, &selection).unwrap(),
            json!({
                "version": 2, "blueprints": [{ "name": "Surveyor", "category": "Radar" }],
            })
        );
        assert!(prepare_payload(&session, &["undetected variant".into()]).is_err());
    }
}
