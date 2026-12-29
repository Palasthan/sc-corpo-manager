use crate::{inventory, storage};
use serde::Serialize;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
pub struct ImportState(Arc<Mutex<Option<ImportSession>>>);

struct ImportSession {
    catalog: inventory::Catalog,
    pending: BTreeSet<String>,
}

#[derive(Clone, Serialize)]
pub struct Recipe {
    pub key: String,
    pub name: String,
    pub category: String,
}

#[derive(Clone, Serialize)]
pub struct PendingRecipe {
    pub key: String,
    pub name: String,
    pub source: String,
    pub line: usize,
}

#[derive(Clone, Serialize)]
pub struct Analysis {
    pub catalog: Vec<Recipe>,
    pub recipes: Vec<String>,
    pub pending: Vec<PendingRecipe>,
    pub files_read: usize,
    pub unknown: usize,
    pub unread: Vec<String>,
}

pub fn blueprint_folder() -> Result<String, String> {
    let root = storage::app_data_dir().map_err(|error| error.to_string())?;
    storage::load_profile(&root.join("profile.json"))
        .map(|profile| profile.map_or_else(String::new, |profile| profile.folder))
        .map_err(|error| format!("Impossible de lire le dossier mémorisé : {error}"))
}

pub fn validate_game_folder(folder: &str) -> Result<(), String> {
    let folder = folder.trim();
    if folder.is_empty() {
        return Err("Choisis le dossier de Star Citizen.".into());
    }
    if inventory::find_live(Path::new(folder))
        .is_ok_and(|live| inventory::current_log(&live).is_file())
    {
        Ok(())
    } else {
        Err(
            "Game.log introuvable. Vérifie le dossier ou lance Star Citizen une première fois."
                .into(),
        )
    }
}

pub fn save_blueprint_folder(folder: &str) -> Result<(), String> {
    let folder = folder.trim();
    validate_game_folder(folder)?;
    let root = storage::app_data_dir().map_err(|error| error.to_string())?;
    storage::save_profile(
        &root.join("profile.json"),
        &storage::Profile {
            folder: folder.into(),
        },
    )
    .map_err(|error| format!("Impossible de mémoriser le dossier : {error}"))
}

pub fn scan_blueprints(
    folder: Option<&str>,
    report: impl Fn(String),
    state: &ImportState,
) -> Result<Analysis, String> {
    let root = storage::app_data_dir().map_err(|error| error.to_string())?;
    let folder = folder.map(str::trim);
    let live = folder
        .map(|path| inventory::find_live(Path::new(path)))
        .transpose()?;
    report("Chargement du référentiel de recettes…".into());
    let cache = root.join("blueprint-categories.json");
    let label_cache = root.join("blueprint-labels.json");
    let catalog = inventory::load_catalog(&cache);
    if catalog.names.is_empty() {
        return Err("Référentiel indisponible. Vérifie la connexion au Wiki et réessaie.".into());
    }
    let scan = match live {
        Some(live) => {
            let associations =
                inventory::load_recipe_associations(&root.join("blueprint-aliases.json"));
            inventory::scan_with_lazy_labels(
                &live,
                &catalog,
                || inventory::load_catalog_labels(&label_cache, &catalog, false),
                None,
                &associations,
                &report,
            )?
        }
        None => inventory::Scan::default(),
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
    };
    *state
        .0
        .lock()
        .map_err(|_| "Session d’analyse indisponible.")? = Some(ImportSession {
        catalog,
        pending: scan.unidentified.into_keys().collect(),
    });
    Ok(analysis)
}

pub use crate::inventory::CachedRecipe;

pub fn cached_recipe(name: &str) -> Result<Option<CachedRecipe>, String> {
    let Ok(root) = storage::app_data_dir() else {
        return Ok(None);
    };
    let path = root.join("blueprint-categories.json");
    let mut catalog = storage::read_json::<inventory::Catalog>(&path)
        .ok()
        .flatten()
        .filter(|c| !c.recipes.is_empty())
        .unwrap_or_else(|| inventory::load_catalog(&path));
    let key = recipe_key(name);
    if catalog.ambiguous_recipes.contains(&key) {
        return Err(
            "Plusieurs recettes portent ce nom. Sélectionne la fiche dans l’onglet Wiki.".into(),
        );
    }
    Ok(catalog.recipes.remove(&key))
}

pub fn recipe_key(name: &str) -> String {
    inventory::recipe_key(name)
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

pub fn associate_blueprint(source: &str, target: &str, state: &ImportState) -> Result<(), String> {
    let mut guard = state
        .0
        .lock()
        .map_err(|_| "Session d’analyse indisponible.")?;
    let session = guard
        .as_mut()
        .ok_or("Lance d’abord l’analyse des journaux.")?;
    if !session.pending.contains(source) {
        return Err("Cette recette ne figure plus parmi les recettes à identifier.".into());
    }
    save_association(source, target, &session.catalog)?;
    session.pending.remove(source);
    Ok(())
}

pub fn save_association(
    source: &str,
    target: &str,
    catalog: &inventory::Catalog,
) -> Result<(), String> {
    static WRITER: Mutex<()> = Mutex::new(());
    let _writer = WRITER.lock().map_err(|_| "Associations indisponibles.")?;
    let name = catalog
        .names
        .get(target)
        .ok_or("Choisis une recette du référentiel.")?;
    let canonical = catalog
        .item_ids
        .iter()
        .find_map(|(id, item)| (item == name).then_some(id.as_str()))
        .unwrap_or(target);
    let root = storage::app_data_dir().map_err(|error| error.to_string())?;
    let path = root.join("blueprint-aliases.json");
    let mut associations = inventory::load_recipe_associations(&path);
    associations.insert(source.to_owned(), canonical.to_owned());
    inventory::write_cache(&path, &associations)
        .map_err(|error| format!("Impossible de mémoriser l’association : {error}"))?;
    Ok(())
}

pub fn prepare_blueprint_import(
    keys: &[String],
    state: &ImportState,
) -> Result<serde_json::Value, String> {
    let guard = state
        .0
        .lock()
        .map_err(|_| "Session d’analyse indisponible.")?;
    let session = guard.as_ref().ok_or("Charge d’abord le référentiel.")?;
    prepare_payload(&session.catalog, keys)
}

pub fn prepare_payload(
    catalog: &inventory::Catalog,
    keys: &[String],
) -> Result<serde_json::Value, String> {
    let recipes = keys
        .iter()
        .map(|key| {
            let name = catalog
                .names
                .get(key)
                .ok_or("Une recette sélectionnée ne fait plus partie de l’analyse. Relance l’analyse des journaux.")?;
            let category = catalog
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
    fn game_setup_requires_a_current_log_and_accepts_installation_roots() {
        let installation = tempfile::tempdir().unwrap();
        let game = installation.path().join("StarCitizen");
        let live = game.join("LIVE");
        assert!(validate_game_folder("  ").is_err());
        assert!(validate_game_folder(live.to_str().unwrap()).is_err());
        std::fs::create_dir_all(live.join("logbackups")).unwrap();
        std::fs::create_dir(game.join("logbackups")).unwrap();
        std::fs::write(live.join("logbackups/old.log"), "").unwrap();
        assert!(validate_game_folder(game.to_str().unwrap()).is_err());
        for filename in ["Game.log", "game.log"] {
            let log = live.join(filename);
            std::fs::write(&log, "").unwrap();
            for path in [installation.path(), game.as_path(), live.as_path()] {
                validate_game_folder(path.to_str().unwrap()).unwrap();
            }
            std::fs::remove_file(log).unwrap();
        }
        assert!(validate_game_folder(live.to_str().unwrap()).is_err());
    }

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
            prepare_payload(&session.catalog, &selection).unwrap(),
            json!({
                "version": 2, "blueprints": [{ "name": "Surveyor", "category": "Radar" }],
            })
        );
        assert!(prepare_payload(&session.catalog, &["undetected variant".into()]).is_err());
    }
}
