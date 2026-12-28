use crate::inventory::{find_live, for_each_ini_file_entry, ini_entries, resource_paths};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

const ENGLISH: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/reputation.ini"));

#[derive(Default, Clone)]
pub struct Labels {
    by_key: HashMap<String, String>,
    files: Vec<(PathBuf, Option<SystemTime>)>,
    values: HashMap<String, Vec<(String, String)>>,
}

impl Labels {
    pub fn refresh(&mut self, folder: &Path) -> bool {
        let Ok(live) = find_live(folder) else {
            return false;
        };
        let cfg = live.join("user.cfg");
        let language = fs::read_to_string(&cfg)
            .ok()
            .and_then(|s| {
                s.lines().find_map(|line| {
                    let (k, v) = line.split_once('=')?;
                    k.trim_start_matches('\u{feff}')
                        .trim()
                        .eq_ignore_ascii_case("g_language")
                        .then(|| {
                            v.split_whitespace()
                                .next()
                                .unwrap_or("")
                                .trim_matches('"')
                                .to_lowercase()
                        })
                })
            })
            .unwrap_or_else(|| "english".into());
        let mut paths = resource_paths(&live.join("data").join("Localization"));
        paths.sort_by_key(|p| {
            !p.parent()
                .and_then(Path::file_name)
                .is_some_and(|s| s.to_string_lossy().eq_ignore_ascii_case(&language))
        });
        let files: Vec<_> = paths
            .into_iter()
            .map(|p| {
                let time = fs::metadata(&p).and_then(|m| m.modified()).ok();
                (p, time)
            })
            .collect();
        if self.files == files {
            return false;
        }
        let english: HashMap<_, _> = ini_entries(ENGLISH)
            .filter_map(|(k, v)| Some((k, std::str::from_utf8(v).ok()?.trim())))
            .collect();
        let mut values: HashMap<String, Vec<(String, String)>> = HashMap::new();
        let mut by_key = HashMap::new();
        for (path, _) in &files {
            let _ = for_each_ini_file_entry(path, |key, raw| {
                let key = key
                    .split(',')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase();
                let english_name = english.get(key.as_str());
                if english_name.is_none()
                    && !key.contains("_repui_")
                    && !key.starts_with("repscope_")
                    && !key.starts_with("repstanding_")
                    && !matches!(
                        key.as_str(),
                        "mg_battaglia_contractor" | "nyx1" | "racingrep_guild_displayname"
                    )
                {
                    return;
                }
                let Ok(text) = std::str::from_utf8(raw) else {
                    return;
                };
                let mut inside = false;
                let clean: String = text
                    .chars()
                    .filter(|ch| match ch {
                        '<' => {
                            inside = true;
                            false
                        }
                        '>' => {
                            inside = false;
                            false
                        }
                        _ => !inside,
                    })
                    .collect();
                let value = clean.trim();
                if !value.is_empty() && value.len() <= 256 {
                    by_key
                        .entry(key.clone())
                        .or_insert_with(|| value.to_owned());
                    let Some(name) = english_name else { return };
                    values
                        .entry(name.to_lowercase())
                        .or_default()
                        .push((key, value.to_owned()));
                }
            });
        }
        self.files = files;
        self.by_key = by_key;
        self.values = values;
        true
    }

    pub fn localized<'a>(&'a self, english: &'a str, scope: &str, key: Option<&str>) -> &'a str {
        key.and_then(|k| {
            self.by_key
                .get(&k.trim_start_matches('@').to_ascii_lowercase())
        })
        .map(String::as_str)
        .unwrap_or_else(|| self.display(english, scope))
    }

    pub fn display<'a>(&'a self, english: &'a str, scope: &str) -> &'a str {
        let Some(entries) = self.values.get(&english.to_lowercase()) else {
            return english;
        };
        let hint = match scope {
            "Hauling" => "transportguild",
            "FactionReputation" | "Guild" => "contractor",
            "BountyHunter" | "BountyHunter_BountyHuntersGuild" => "bounty",
            _ => scope,
        }
        .to_ascii_lowercase();
        let mut candidates = entries
            .iter()
            .filter(|(k, _)| k.ends_with("_repui_name") == scope.is_empty());
        candidates
            .clone()
            .find(|(k, _)| !hint.is_empty() && k.contains(&hint))
            .or_else(|| candidates.next())
            .map(|(_, value)| value.as_str())
            .unwrap_or(english)
    }

    pub fn matches(&self, english: &str, query: &str) -> bool {
        english.to_lowercase().contains(query)
            || self
                .values
                .get(&english.to_lowercase())
                .is_some_and(|entries| {
                    entries
                        .iter()
                        .any(|(_, v)| v.to_lowercase().contains(query))
                })
    }
}

#[test]
fn customized_names_keep_their_keys_and_other_languages_are_searchable() {
    let root = tempfile::tempdir().unwrap();
    let live = root.path().join("LIVE");
    for (lang, value) in [("english", "HD"), ("french", "<EM4>Ma faction</EM4>")] {
        let dir = live.join("data/Localization").join(lang);
        fs::create_dir_all(&dir).unwrap();
        let contents = format!(
            "\u{feff}HURSTON_RepUI_Name,P={value}\r\nRepScope_Technician_Rank0=Novice\nRepScope_Contractor_Rank0=Postulant\n"
        );
        fs::write(dir.join("global.ini"), contents).unwrap();
    }
    fs::write(live.join("user.cfg"), "g_language = \"french\"").unwrap();
    let mut labels = Labels::default();
    assert!(labels.refresh(root.path()));
    assert!(!labels.refresh(root.path()));
    assert_eq!(labels.display("Hurston Dynamics", ""), "Ma faction");
    assert_eq!(
        labels.localized("Old organization name", "", Some("@Hurston_RepUI_Name")),
        "Ma faction"
    );
    assert_eq!(
        labels.localized("Applicant", "Guild", Some("@RepScope_Technician_Rank0")),
        "Novice"
    );
    assert!(labels.matches("Hurston Dynamics", "hd"));
    assert_eq!(labels.display("Applicant", "Technician"), "Novice");
    assert_eq!(
        labels.display("Applicant", "FactionReputation"),
        "Postulant"
    );
    assert_eq!(labels.display("No translation", ""), "No translation");
    fs::write(
        live.join("user.cfg"),
        "\u{feff}g_language = english -- changed",
    )
    .unwrap();
    assert!(labels.refresh(root.path()));
    assert_eq!(labels.display("Hurston Dynamics", ""), "HD");
    assert!(labels.matches("Hurston Dynamics", "ma faction"));
}
