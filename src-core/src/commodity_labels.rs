use std::{collections::HashMap, fs, path::Path};

use unicode_normalization::UnicodeNormalization;

use crate::{
    blueprint_import::blueprint_folder,
    inventory::{find_live, ini_entries, resource_paths},
    resources::bundled_globals,
};

pub fn label_key(value: &str) -> String {
    value.trim().nfc().collect::<String>().to_lowercase()
}

/// Returns normalized search labels in catalog order. Installed translations
/// take precedence over bundled translations for the same label.
pub fn commodity_aliases(names: &[&str]) -> Vec<Vec<String>> {
    let installed = blueprint_folder()
        .ok()
        .filter(|folder| !folder.trim().is_empty())
        .and_then(|folder| find_live(Path::new(&folder)).ok());
    let local = installed
        .into_iter()
        .flat_map(|live| resource_paths(&live.join("data").join("Localization")))
        .filter_map(|path| fs::read(path).ok())
        .flat_map(|data| commodity_entries(&data).collect::<Vec<_>>())
        .collect();
    let mut english = Vec::new();
    let mut bundled = Vec::new();
    if let Ok(globals) = bundled_globals() {
        for (language, data) in globals.map_while(Result::ok) {
            if language.eq_ignore_ascii_case("english") {
                english.extend(commodity_entries(&data));
            } else {
                bundled.extend(commodity_entries(&data));
            }
        }
    }
    resolve_aliases(names, english, local, bundled)
}

fn commodity_entries(data: &[u8]) -> impl Iterator<Item = (String, String)> {
    const PREFIX: &str = "items_commodities_";
    ini_entries(data).filter_map(|(key, value)| {
        let key = key.split(',').next()?.trim();
        if !key
            .get(..PREFIX.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(PREFIX))
        {
            return None;
        }
        let label = label_key(std::str::from_utf8(value).ok()?);
        (!label.is_empty()).then(|| (key.to_ascii_lowercase(), label))
    })
}

#[cfg(test)]
mod tests {
    use super::{commodity_entries, resolve_aliases};

    #[test]
    fn installed_labels_win_and_bundled_labels_fill_gaps() {
        let english = b"items_commodities_iron,P=Iron\r\nitems_commodities_iron_ore=Iron (Ore)\n";
        let local = b"\xef\xbb\xbfITEMS_COMMODITIES_IRON,P=Local\r\nitems_commodities_iron_ore=Conflict\nitems_commodities_iron=Conflict\n";
        let bundled = b"items_commodities_iron_ore=Local\nitems_commodities_iron_ore=Ironstone\nitems_commodities_iron_ore=Conflict\n";
        let aliases = resolve_aliases(
            &["Iron", "Iron (Ore)"],
            commodity_entries(english).collect(),
            commodity_entries(local).collect(),
            commodity_entries(bundled).collect(),
        );
        assert_eq!(aliases, [vec!["local"], vec!["ironstone"]]);
    }
}

fn index_labels(
    entries: Vec<(String, String)>,
    known: &HashMap<String, usize>,
) -> HashMap<String, Option<usize>> {
    let mut aliases = HashMap::new();
    for (key, label) in entries {
        if let Some(&index) = known.get(&key) {
            let entry = aliases.entry(label).or_insert(Some(index));
            if *entry != Some(index) {
                *entry = None;
            }
        }
    }
    aliases
}

fn resolve_aliases(
    names: &[&str],
    english: Vec<(String, String)>,
    local: Vec<(String, String)>,
    bundled: Vec<(String, String)>,
) -> Vec<Vec<String>> {
    let mut canonical = HashMap::new();
    for (index, name) in names.iter().enumerate() {
        canonical
            .entry(label_key(name))
            .and_modify(|entry| *entry = None)
            .or_insert(Some(index));
    }
    let known = english
        .into_iter()
        .filter_map(|(key, label)| {
            canonical
                .get(&label)
                .copied()
                .flatten()
                .map(|index| (key, index))
        })
        .collect();
    let mut aliases = index_labels(local, &known);
    for (alias, index) in index_labels(bundled, &known) {
        aliases.entry(alias).or_insert(index);
    }
    let mut by_commodity = vec![Vec::new(); names.len()];
    for (label, index) in aliases {
        if let Some(index) = index {
            by_commodity[index].push(label);
        }
    }
    by_commodity
}
