use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use reqwest::Url;
use reqwest::blocking::Client;
use serde::de::{DeserializeSeed, IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use unicode_normalization::UnicodeNormalization;

use crate::resources::{for_each_fallback_entry, notification_templates};
use crate::storage::read_json;
pub use crate::storage::write_json as write_cache;

const NOTIFICATION_KEY: &str = "crafting_hud_notification_received_blueprint";
const BLUEPRINTS_URL: &str = "https://api.star-citizen.wiki/api/blueprints?page%5Bsize%5D=200";
const LABELS_URL: &str =
    "https://raw.githubusercontent.com/StarCitizenWiki/scunpacked-data/master/labels.json";
const COMPONENT_CLASSES: [&str; 5] = [
    "civilian",
    "competition",
    "industrial",
    "military",
    "stealth",
];

static NOTICE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"<SHUDEvent_OnNotification> Added notification "(.*):\s*" \[\d+\] to queue\."#)
        .unwrap()
});
static ECHO: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"<UpdateNotificationItem>|^<[^>]+>\s+".*" \[\d+\]\s*$"#).unwrap()
});
pub(crate) static HUD_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)</?EM\d+>").unwrap());
static EQUIPMENT_PREFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^\[(?:([A-Z]+)-)?S\d+(?:-([A-Z]))?\]\s+").unwrap());
static BLUEPRINT_SUFFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\s*\[BP\]\s*$").unwrap());
static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)%(?:1\$)?l?s").unwrap());

pub type Labels = BTreeMap<String, String>;
pub type Associations = BTreeMap<String, String>;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Catalog {
    pub names: BTreeMap<String, String>,
    pub categories: BTreeMap<String, String>,
    #[serde(default)]
    pub item_ids: BTreeMap<String, String>,
    // Blueprint UUIDs are distinct from the UUIDs of the items they produce.
    #[serde(default)]
    pub recipes: BTreeMap<String, CachedRecipe>,
    #[serde(default)]
    pub ambiguous_recipes: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedRecipe {
    pub uuid: String,
    pub ingredients: Option<Vec<Value>>,
}

impl Catalog {
    pub fn canonical_key<'a>(&'a self, key: &str) -> Option<&'a str> {
        if let Some((key, _)) = self.names.get_key_value(key) {
            return Some(key);
        }
        // Category aliases are generated from the Wiki's component type and grade.
        if !self.categories.contains_key(key) {
            return None;
        }
        let (qualified, grade) = key.rsplit_once(' ')?;
        let (base, class) = qualified.rsplit_once(' ')?;
        if !COMPONENT_CLASSES.contains(&class) || !matches!(grade, "a" | "b" | "c" | "d") {
            return None;
        }
        self.names.get_key_value(base).map(|(key, _)| key.as_str())
    }
}

#[derive(Deserialize)]
struct CatalogPage {
    data: Vec<Blueprint>,
    links: PageLinks,
}

#[derive(Deserialize)]
struct PageLinks {
    next: Option<String>,
}

#[derive(Deserialize)]
struct Blueprint {
    uuid: Option<String>,
    #[serde(default)]
    ingredients: Value,
    ingredient_count: Option<usize>,
    output_name: Option<String>,
    output_item_uuid: Option<String>,
    output: Option<OutputItem>,
}

#[derive(Deserialize)]
struct OutputItem {
    type_label: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    grade: Option<Value>,
}

fn clean_label(text: &str, max: usize, required: bool) -> Result<String, String> {
    let normalized: String = text.trim().nfc().collect();
    if (required && normalized.is_empty()) || normalized.encode_utf16().count() > max {
        return Err(format!(
            "Saisis un texte valide de {max} caractères maximum."
        ));
    }
    if normalized
        .chars()
        .any(|c| c.is_control() || c == '\u{fffd}')
    {
        return Err("Le texte contient un caractère invalide.".into());
    }
    Ok(normalized)
}

pub fn recipe_key(name: &str) -> String {
    let without_suffix = recipe_name(name);
    let lower = without_suffix.to_lowercase();
    lower
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .nfc()
        .collect()
}

fn recipe_name(name: &str) -> std::borrow::Cow<'_, str> {
    if name.trim_end().ends_with(']') {
        BLUEPRINT_SUFFIX.replace(name, "")
    } else {
        name.into()
    }
}

fn register_category(index: &mut BTreeMap<String, String>, key: String, category: &str) {
    let value = index.entry(key).or_insert_with(|| category.to_owned());
    if value != category {
        value.clear();
    }
}

fn catalog_from_pages(
    mut get_page: impl FnMut(&Url) -> Result<CatalogPage, String>,
) -> Result<Catalog, String> {
    let mut catalog = Catalog::default();
    let mut component_aliases = BTreeMap::new();
    let mut visited = HashSet::new();
    let mut next = Some(BLUEPRINTS_URL.to_owned());
    while let Some(raw) = next.take() {
        let mut url = Url::parse(&raw).map_err(|error| error.to_string())?;
        // Some Wiki links contain both the current and next page[number].
        // Retain the final occurrence before checking for cycles and requesting the page.
        let page_numbers: Vec<_> = url
            .query_pairs()
            .filter(|(k, _)| k == "page[number]")
            .map(|(_, v)| v.into_owned())
            .collect();
        if page_numbers.len() > 1 {
            let other: Vec<_> = url
                .query_pairs()
                .into_owned()
                .filter(|(k, _)| k != "page[number]")
                .collect();
            url.query_pairs_mut()
                .clear()
                .extend_pairs(other)
                .append_pair("page[number]", page_numbers.last().unwrap());
        }
        if url.scheme() != "https"
            || url.host_str() != Some("api.star-citizen.wiki")
            || url.path() != "/api/blueprints"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.port().is_some()
            || !visited.insert(url.clone())
        {
            return Err("Pagination invalide dans le référentiel.".into());
        }
        let page = get_page(&url)?;
        for item in page.data {
            let Some(name) = item.output_name.as_deref().filter(|name| !name.is_empty()) else {
                continue;
            };
            let name = clean_label(&recipe_name(name), 240, true)?;
            let key = recipe_key(&name);
            let canonical = catalog.names.entry(key.clone()).or_insert(name);
            if let Some(uuid) = item.uuid.filter(|id| !id.is_empty())
                && !catalog.ambiguous_recipes.contains(&key)
            {
                if catalog
                    .recipes
                    .get(&key)
                    .is_some_and(|known| known.uuid != uuid)
                {
                    // A name alone cannot identify two distinct blueprints.
                    catalog.recipes.remove(&key);
                    catalog.ambiguous_recipes.insert(key.clone());
                } else {
                    let ingredients = match item.ingredients {
                        Value::Array(rows)
                            if item.ingredient_count.is_none_or(|n| n == rows.len())
                                && rows.iter().all(|row| row["name"].is_string()) =>
                        {
                            Some(rows)
                        }
                        _ => None,
                    };
                    catalog
                        .recipes
                        .insert(key.clone(), CachedRecipe { uuid, ingredients });
                }
            }
            if let Some(item_id) = item.output_item_uuid.filter(|value| !value.is_empty()) {
                catalog.item_ids.insert(item_id, canonical.clone());
            }
            let Some(output) = item.output else { continue };
            let Some(category) = output
                .type_label
                .as_deref()
                .filter(|value| !value.is_empty())
            else {
                continue;
            };
            let category = clean_label(category, 120, true)?;
            register_category(&mut catalog.categories, key.clone(), &category);
            if matches!(
                output.kind.as_deref(),
                Some("Cooler" | "PowerPlant" | "QuantumDrive" | "Radar" | "Shield")
            ) {
                let grade = output
                    .grade
                    .as_ref()
                    .and_then(|value| value.as_u64().or_else(|| value.as_str()?.parse().ok()));
                if let Some(grade @ 1..=4) = grade {
                    let letter = char::from(b'a' + (grade as u8 - 1));
                    for class in COMPONENT_CLASSES {
                        register_category(
                            &mut component_aliases,
                            format!("{key} {class} {letter}"),
                            &category,
                        );
                    }
                }
            }
        }
        next = page.links.next.filter(|url| !url.is_empty());
    }
    if catalog.names.is_empty() {
        return Err("Le référentiel de blueprints est vide.".into());
    }
    component_aliases.append(&mut catalog.categories);
    catalog.categories = component_aliases;
    Ok(catalog)
}

pub(crate) fn wiki_client() -> Result<Client, reqwest::Error> {
    Client::builder()
        .timeout(Duration::from_secs(5))
        .user_agent("OrgaBlueprint/2.0")
        .build()
}

fn fetch_catalog() -> Result<Catalog, String> {
    let client = wiki_client().map_err(|error| error.to_string())?;
    catalog_from_pages(|url| {
        client
            .get(url.clone())
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .and_then(reqwest::blocking::Response::error_for_status)
            .and_then(reqwest::blocking::Response::json)
            .map_err(|error| error.to_string())
    })
}

fn load_catalog_from(cache: &Path, fetch: impl FnOnce() -> Result<Catalog, String>) -> Catalog {
    if let Ok(catalog) = fetch() {
        let _ = write_cache(cache, &catalog);
        return catalog;
    }
    read_json::<Catalog>(cache)
        .ok()
        .flatten()
        .or_else(|| {
            read_json::<BTreeMap<String, String>>(cache)
                .ok()
                .flatten()
                .map(|categories| Catalog {
                    categories,
                    ..Catalog::default()
                })
        })
        .unwrap_or_default()
}

pub fn load_catalog(cache: &Path) -> Catalog {
    load_catalog_from(cache, fetch_catalog)
}

struct StringMapVisitor;

impl<'de> Visitor<'de> for StringMapVisitor {
    type Value = Labels;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("un objet JSON de chaînes")
    }

    fn visit_map<M>(self, mut map: M) -> Result<Self::Value, M::Error>
    where
        M: MapAccess<'de>,
    {
        let mut labels = Labels::new();
        while let Some(key) = map.next_key::<String>()? {
            if let Ok(Some(value)) = map.next_value::<OptionalString>().map(|v| v.0) {
                labels.insert(key, value);
            }
        }
        Ok(labels)
    }
}

struct OptionalString(Option<String>);

impl<'de> Deserialize<'de> for OptionalString {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct OptionalStringVisitor;

        impl<'de> Visitor<'de> for OptionalStringVisitor {
            type Value = OptionalString;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("une valeur JSON quelconque")
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E> {
                Ok(OptionalString(Some(value.to_owned())))
            }

            fn visit_string<E>(self, value: String) -> Result<Self::Value, E> {
                Ok(OptionalString(Some(value)))
            }

            fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
                Ok(OptionalString(None))
            }

            fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
                Ok(OptionalString(None))
            }

            fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
                Ok(OptionalString(None))
            }

            fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
                Ok(OptionalString(None))
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(OptionalString(None))
            }

            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(OptionalString(None))
            }

            fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
            where
                A: serde::de::SeqAccess<'de>,
            {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(OptionalString(None))
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(OptionalString(None))
            }
        }

        deserializer.deserialize_any(OptionalStringVisitor)
    }
}

struct CatalogLabelsSeed<'a> {
    catalog: &'a Catalog,
}

impl<'de> DeserializeSeed<'de> for CatalogLabelsSeed<'_> {
    type Value = (Labels, usize);

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for CatalogLabelsSeed<'_> {
    type Value = (Labels, usize);

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("un objet JSON de libellés")
    }

    fn visit_map<M>(self, mut map: M) -> Result<Self::Value, M::Error>
    where
        M: MapAccess<'de>,
    {
        let mut matched = Labels::new();
        let mut total_strings = 0usize;
        while let Some(key) = map.next_key::<String>()? {
            if let Some(value) = map.next_value::<OptionalString>()?.0 {
                total_strings += 1;
                if value.len() <= 1000 && self.catalog.names.contains_key(&recipe_key(&value)) {
                    matched.insert(key, value);
                }
            }
        }
        Ok((matched, total_strings))
    }
}

fn read_filtered_labels(reader: impl io::Read, catalog: &Catalog) -> io::Result<(Labels, usize)> {
    let mut reader = BufReader::with_capacity(64 * 1024, reader);
    // Skip an optional UTF-8 BOM without loading the full file into memory.
    let buf = reader.fill_buf()?;
    if buf.starts_with(b"\xef\xbb\xbf") {
        reader.consume(3);
    }
    let mut de = serde_json::Deserializer::from_reader(reader);
    CatalogLabelsSeed { catalog }
        .deserialize(&mut de)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn read_all_string_labels(reader: impl io::Read) -> io::Result<Labels> {
    let mut reader = BufReader::with_capacity(64 * 1024, reader);
    let buf = reader.fill_buf()?;
    if buf.starts_with(b"\xef\xbb\xbf") {
        reader.consume(3);
    }
    let mut de = serde_json::Deserializer::from_reader(reader);
    de.deserialize_map(StringMapVisitor)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn cache_is_recent(path: &Path) -> bool {
    path.metadata()
        .ok()
        .and_then(|meta| meta.modified().ok())
        .and_then(|modified| modified.elapsed().ok())
        .is_some_and(|age| age < Duration::from_secs(24 * 3600))
}

fn download_labels_to_temp(cache: &Path) -> Option<tempfile::NamedTempFile> {
    let directory = cache
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(directory).ok()?;
    let mut response = wiki_client()
        .and_then(|client| client.get(LABELS_URL).send())
        .and_then(reqwest::blocking::Response::error_for_status)
        .ok()?;
    let mut temporary = tempfile::NamedTempFile::new_in(directory).ok()?;
    io::copy(&mut response, &mut temporary).ok()?;
    temporary.seek(SeekFrom::Start(0)).ok()?;
    Some(temporary)
}

pub fn load_recipe_associations(path: &Path) -> Associations {
    File::open(path)
        .ok()
        .and_then(|file| read_all_string_labels(file).ok())
        .unwrap_or_default()
}

pub(crate) fn load_catalog_labels(
    cache: &Path,
    catalog: &Catalog,
    prefer_recent_cache: bool,
) -> Labels {
    if catalog.names.is_empty() {
        return Labels::new();
    }
    if prefer_recent_cache
        && cache_is_recent(cache)
        && let Ok(file) = File::open(cache)
        && let Ok((labels, total)) = read_filtered_labels(file, catalog)
        && total > 0
    {
        return labels;
    }
    if let Some(mut temporary) = download_labels_to_temp(cache)
        && let Ok((labels, total)) = read_filtered_labels(temporary.as_file_mut(), catalog)
        && total > 0
    {
        let _ = temporary.persist(cache);
        return labels;
    }
    File::open(cache)
        .ok()
        .and_then(|file| read_filtered_labels(file, catalog).ok())
        .map(|(labels, _)| labels)
        .unwrap_or_default()
}

#[derive(Clone, Copy)]
enum Candidate<'a> {
    Unique(&'a str),
    Ambiguous,
}

type TranslationIndex<'a> = HashMap<String, Candidate<'a>>;
type Templates = BTreeSet<(String, String)>;

fn localized_key(name: &str) -> String {
    recipe_key(EQUIPMENT_PREFIX.replace(name, "").as_ref()).replace('-', "")
}

pub(crate) fn notification_text_pattern(text: &str) -> String {
    let mut output = String::new();
    let mut start = 0;
    let mut whitespace = false;
    for (index, character) in text.char_indices() {
        if character.is_whitespace() && !whitespace {
            output.push_str(&regex::escape(&text[start..index]));
            output.push_str(r"\s+");
        }
        if !character.is_whitespace() && whitespace {
            start = index;
        }
        whitespace = character.is_whitespace();
    }
    if !whitespace {
        output.push_str(&regex::escape(&text[start..]));
    }
    output
}

fn known_label_keys<'a>(labels: &Labels, catalog: &'a Catalog) -> HashMap<String, &'a str> {
    labels
        .iter()
        .filter(|(_, label)| label.len() <= 1000)
        .filter_map(|(key, label)| {
            catalog
                .names
                .get(&recipe_key(label))
                .map(|canonical| (key.clone(), canonical.as_str()))
        })
        .collect()
}

pub(crate) fn resource_paths(directory: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<_> = fs::read_dir(directory)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path().join("global.ini"))
        .filter(|path| path.is_file())
        .collect();
    paths.sort_unstable();
    paths
}

pub(crate) fn ini_entries(data: &[u8]) -> impl Iterator<Item = (&str, &[u8])> {
    data.strip_prefix(b"\xef\xbb\xbf")
        .unwrap_or(data)
        .split(|&b| b == b'\n')
        .filter_map(|line| {
            let split = line.iter().position(|&byte| byte == b'=')?;
            let key = std::str::from_utf8(&line[..split]).ok()?.trim();
            let value = &line[split + 1..];
            Some((key, value.strip_suffix(b"\r").unwrap_or(value)))
        })
}

pub(crate) fn for_each_ini_file_entry(
    path: &Path,
    mut visit: impl FnMut(&str, &[u8]),
) -> io::Result<()> {
    let mut reader = BufReader::with_capacity(64 * 1024, File::open(path)?);
    let mut line = Vec::with_capacity(512);
    let mut first = true;
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        let mut slice = line.as_slice();
        if first {
            slice = slice.strip_prefix(b"\xef\xbb\xbf").unwrap_or(slice);
            first = false;
        }
        let slice = slice.strip_suffix(b"\n").unwrap_or(slice);
        let slice = slice.strip_suffix(b"\r").unwrap_or(slice);
        if let Some(split) = slice.iter().position(|&byte| byte == b'=')
            && let Ok(key) = std::str::from_utf8(&slice[..split])
        {
            visit(key.trim(), &slice[split + 1..]);
        }
    }
    Ok(())
}

pub(crate) fn push_notification_template(raw_value: &str, templates: &mut Templates) {
    let cleaned = HUD_TAG.replace_all(raw_value, "");
    if let Some(slot) = PLACEHOLDER.find(&cleaned) {
        let prefix = cleaned[..slot.start()].trim_start();
        let suffix = cleaned[slot.end()..].trim_end();
        if !prefix.trim().is_empty() || !suffix.trim().is_empty() {
            templates.insert((prefix.to_owned(), suffix.to_owned()));
        }
    }
}

fn record_translation<'a>(
    key: &str,
    value: &[u8],
    known_keys: &HashMap<String, &'a str>,
    index: &mut TranslationIndex<'a>,
) {
    if let Some(&name) = known_keys.get(key) {
        let normalized = localized_key(&String::from_utf8_lossy(value));
        let candidate = index.entry(normalized).or_insert(Candidate::Unique(name));
        if matches!(candidate, Candidate::Unique(previous) if *previous != name) {
            *candidate = Candidate::Ambiguous;
        }
    }
}

pub(crate) struct NotificationMatcher {
    markers: Regex,
    patterns: Vec<Regex>,
}

pub(crate) fn read_notification_matcher(
    root: &Path,
    resources: Option<&Path>,
) -> Result<NotificationMatcher, String> {
    let mut templates: Templates = [
        ("Received Blueprint: ", ""),
        ("Received Blueprint: ", " [BP]"),
        ("Plan de fabrication reçu: ", ""),
        ("Plan Reçu : ", ""),
        ("Schémas reçu : ", ""),
    ]
    .into_iter()
    .map(|(prefix, suffix)| (prefix.to_owned(), suffix.to_owned()))
    .collect();

    let mut scan_templates = |path: &Path| {
        let _ = for_each_ini_file_entry(path, |key, value| {
            if key
                .split(',')
                .next()
                .unwrap_or("")
                .trim()
                .eq_ignore_ascii_case(NOTIFICATION_KEY)
            {
                push_notification_template(&String::from_utf8_lossy(value), &mut templates);
            }
        });
    };

    for path in resource_paths(&root.join("data").join("Localization")) {
        scan_templates(&path);
    }
    if let Some(directory) = resources {
        for path in resource_paths(directory) {
            scan_templates(&path);
        }
    } else {
        for template in notification_templates() {
            push_notification_template(template, &mut templates);
        }
    }

    let markers: BTreeSet<_> = templates
        .iter()
        .map(|(prefix, suffix)| {
            notification_text_pattern(if prefix.trim().is_empty() {
                suffix.trim()
            } else {
                prefix.trim()
            })
        })
        .collect();
    let markers = Regex::new(&markers.into_iter().collect::<Vec<_>>().join("|"))
        .map_err(|error| error.to_string())?;
    let mut ordered_templates: Vec<_> = templates.into_iter().collect();
    ordered_templates
        .sort_by_key(|(prefix, suffix)| std::cmp::Reverse(prefix.len() + suffix.len()));
    let patterns = ordered_templates
        .into_iter()
        .map(|(prefix, suffix)| {
            Regex::new(&format!(
                r"\A{}(?P<name>.+?){}\z",
                notification_text_pattern(&prefix),
                notification_text_pattern(&suffix)
            ))
        })
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;

    Ok(NotificationMatcher { markers, patterns })
}

pub(crate) fn exact_catalog_match(name: &str, catalog: &Catalog) -> Option<String> {
    let key = recipe_key(name);
    if let Some(canonical) = catalog.names.get(&key) {
        return Some(canonical.to_owned());
    }
    if catalog.categories.contains_key(&key) {
        return Some(name.to_owned());
    }
    None
}

fn qualify_component(name: &str, candidate: &str, catalog: &Catalog) -> String {
    if let Some(prefix) = EQUIPMENT_PREFIX.captures(name)
        && let (Some(class), Some(grade)) = (prefix.get(1), prefix.get(2))
    {
        let class = match class.as_str().to_ascii_lowercase().as_str() {
            "civ" => Some("Civilian"),
            "comp" => Some("Competition"),
            "ind" => Some("Industrial"),
            "mil" => Some("Military"),
            "ste" | "stl" => Some("Stealth"),
            _ => None,
        };
        if let Some(class) = class {
            let qualified = format!(
                "{candidate} {class} {}",
                grade.as_str().to_ascii_uppercase()
            );
            if catalog.categories.contains_key(&recipe_key(&qualified)) {
                return qualified;
            }
        }
    }
    candidate.to_owned()
}

pub(crate) struct LazyResolver<'a, F> {
    root: &'a Path,
    catalog: &'a Catalog,
    resources: Option<&'a Path>,
    load_labels: Option<F>,
    known_keys: Option<HashMap<String, &'a str>>,
    local_paths: Option<Vec<PathBuf>>,
    local: Option<TranslationIndex<'a>>,
    fallback: Option<TranslationIndex<'a>>,
}

impl<'a, F: FnOnce() -> Labels> LazyResolver<'a, F> {
    pub(crate) fn new(
        root: &'a Path,
        catalog: &'a Catalog,
        resources: Option<&'a Path>,
        load_labels: F,
    ) -> Self {
        Self {
            root,
            catalog,
            resources,
            load_labels: Some(load_labels),
            known_keys: None,
            local_paths: None,
            local: None,
            fallback: None,
        }
    }

    fn local_ini_paths(&mut self) -> &[PathBuf] {
        self.local_paths
            .get_or_insert_with(|| resource_paths(&self.root.join("data").join("Localization")))
    }

    fn ensure_known_keys(&mut self) -> &HashMap<String, &'a str> {
        if self.known_keys.is_none() {
            let labels = self
                .load_labels
                .take()
                .map(|load| load())
                .unwrap_or_default();
            self.known_keys = Some(known_label_keys(&labels, self.catalog));
        }
        self.known_keys.as_ref().unwrap()
    }

    fn ensure_local(&mut self) -> &TranslationIndex<'a> {
        if self.local.is_none() {
            let paths = self.local_ini_paths().to_vec();
            let mut index = HashMap::new();
            if !paths.is_empty() {
                let known_keys = self.ensure_known_keys();
                if !known_keys.is_empty() {
                    for path in paths {
                        let _ = for_each_ini_file_entry(&path, |key, value| {
                            record_translation(key, value, known_keys, &mut index);
                        });
                    }
                }
            }
            self.local = Some(index);
        }
        self.local.as_ref().unwrap()
    }

    fn ensure_fallback(&mut self) -> Result<&TranslationIndex<'a>, String> {
        if self.fallback.is_none() {
            let resources = self.resources;
            let mut index = HashMap::new();
            let known_keys = self.ensure_known_keys();
            if !known_keys.is_empty() {
                if let Some(directory) = resources {
                    for path in resource_paths(directory) {
                        let _ = for_each_ini_file_entry(&path, |key, value| {
                            record_translation(key, value, known_keys, &mut index);
                        });
                    }
                } else {
                    for_each_fallback_entry(|key, value| {
                        record_translation(key, value, known_keys, &mut index);
                    })
                    .map_err(|error| error.to_string())?;
                }
            }
            self.fallback = Some(index);
        }
        Ok(self.fallback.as_ref().unwrap())
    }

    fn canonical_recipe(&mut self, name: &str) -> Result<Option<String>, String> {
        // 1st resort: direct Wiki catalog match.
        if let Some(exact) = exact_catalog_match(name, self.catalog) {
            return Ok(Some(exact));
        }

        let base = EQUIPMENT_PREFIX.replace(name, "");
        let lookup = localized_key(name);
        let direct = self
            .catalog
            .names
            .get(&recipe_key(&base))
            .map(String::as_str);

        // 2nd resort: local game global.ini + equipment-prefix stripped direct match.
        let local_match = if direct.is_some() && self.local_ini_paths().is_empty() {
            None
        } else {
            self.ensure_local().get(&lookup).copied()
        };
        let candidate = match (local_match, direct) {
            (Some(Candidate::Ambiguous), _) => return Ok(None),
            (Some(Candidate::Unique(found)), Some(direct)) if found != direct => return Ok(None),
            (Some(Candidate::Unique(found)), _) => found,
            (None, Some(direct)) => direct,
            // 3rd resort: bundled extracted global.ini fallback loaded only on demand.
            (None, None) => match self.ensure_fallback()?.get(&lookup).copied() {
                Some(Candidate::Unique(found)) => found,
                Some(Candidate::Ambiguous) | None => return Ok(None),
            },
        };

        Ok(Some(qualify_component(name, candidate, self.catalog)))
    }

    pub(crate) fn resolve(
        &mut self,
        name: &str,
        associations: &Associations,
    ) -> Result<Option<String>, String> {
        if let Some(found) = self.canonical_recipe(name)? {
            return Ok(Some(found));
        }
        Ok(associations.get(&recipe_key(name)).and_then(|target| {
            self.catalog
                .item_ids
                .get(target)
                .or_else(|| self.catalog.names.get(target))
                .cloned()
        }))
    }
}

pub(crate) fn resolve_recipe_lazy(
    root: &Path,
    name: &str,
    catalog: &Catalog,
    associations: &Associations,
    load_labels: impl FnOnce() -> Labels,
) -> Option<String> {
    let mut resolver = LazyResolver::new(root, catalog, None, load_labels);
    resolver.resolve(name, associations).ok().flatten()
}

pub(crate) fn current_log(root: &Path) -> PathBuf {
    let lowercase = root.join("game.log");
    let uppercase = root.join("Game.log");
    if !lowercase.is_file() && uppercase.is_file() {
        uppercase
    } else {
        lowercase
    }
}

pub fn find_live(folder: &Path) -> Result<PathBuf, String> {
    let candidates = [
        folder.to_owned(),
        folder.join("LIVE"),
        folder.join("StarCitizen").join("LIVE"),
    ];
    if let Some(live) = candidates.iter().find(|path| current_log(path).is_file()) {
        return Ok(live.clone());
    }
    candidates
        .into_iter()
        .find(|path| {
            path.join("logbackups").is_dir()
                || (path.is_dir()
                    && path
                        .file_name()
                        .is_some_and(|name| name.eq_ignore_ascii_case("LIVE")))
        })
        .ok_or_else(|| {
            "Choisis StarCitizen ou son dossier LIVE, qui contient game.log ou logbackups.".into()
        })
}

#[derive(Debug)]
pub struct UnidentifiedRecipe {
    pub name: String,
    pub source: PathBuf,
    pub line: usize,
}

#[derive(Debug, Default)]
pub struct Scan {
    pub recipes: Vec<String>,
    pub unread: Vec<String>,
    pub files_read: usize,
    pub unknown: usize,
    pub unidentified: BTreeMap<String, UnidentifiedRecipe>,
}

pub(crate) fn notification(
    bytes: &[u8],
    matcher: &NotificationMatcher,
) -> Result<Option<String>, ()> {
    let contents = String::from_utf8_lossy(bytes);
    let line = contents.trim_start_matches('\u{feff}');
    if !matcher.markers.is_match(line) || ECHO.is_match(line) {
        return Ok(None);
    }
    let name = line
        .ends_with('\n')
        .then(|| NOTICE.captures(line))
        .flatten()
        .and_then(|notice| {
            let message = HUD_TAG.replace_all(notice.get(1)?.as_str(), "");
            let matched = matcher
                .patterns
                .iter()
                .find_map(|pattern| pattern.captures(message.trim()))?;
            clean_label(&recipe_name(matched.name("name")?.as_str()), 240, true).ok()
        });
    name.map(Some).ok_or(())
}

fn read_log(
    path: &Path,
    matcher: &NotificationMatcher,
    unknown: &mut usize,
    acquisitions: &mut Vec<UnidentifiedRecipe>,
) -> std::io::Result<()> {
    let mut reader = BufReader::with_capacity(64 * 1024, File::open(path)?);
    let mut buffer = Vec::new();
    let mut line_number = 0;
    loop {
        buffer.clear();
        if reader.read_until(b'\n', &mut buffer)? == 0 {
            break;
        }
        line_number += 1;
        match notification(&buffer, matcher) {
            Ok(Some(name)) => acquisitions.push(UnidentifiedRecipe {
                name,
                source: path.to_owned(),
                line: line_number,
            }),
            Ok(None) => {}
            Err(()) => *unknown += 1,
        }
    }
    Ok(())
}

#[cfg(test)]
fn scan(
    folder: &Path,
    catalog: &Catalog,
    english_labels: &Labels,
    resources: Option<&Path>,
    associations: &Associations,
    progress: impl FnMut(String),
) -> Result<Scan, String> {
    scan_with_lazy_labels(
        folder,
        catalog,
        || english_labels.clone(),
        resources,
        associations,
        progress,
    )
}

pub(crate) fn scan_with_lazy_labels(
    folder: &Path,
    catalog: &Catalog,
    load_labels: impl FnOnce() -> Labels,
    resources: Option<&Path>,
    associations: &Associations,
    mut progress: impl FnMut(String),
) -> Result<Scan, String> {
    let root = find_live(folder)?;
    let mut result = Scan::default();
    progress("Lecture des fichiers de traduction…".into());
    let matcher = read_notification_matcher(&root, resources)?;
    let mut sources = vec![current_log(&root)];
    let backups = root.join("logbackups");
    if backups.is_dir() {
        match fs::read_dir(backups) {
            Ok(entries) => {
                for entry in entries {
                    let Ok(entry) = entry else {
                        if !result.unread.iter().any(|name| name == "logbackups") {
                            result.unread.push("logbackups".into());
                        }
                        continue;
                    };
                    let path = entry.path();
                    if path
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("log"))
                        && path.is_file()
                    {
                        sources.push(path);
                    }
                }
                sources[1..].sort_unstable();
            }
            Err(_) => result.unread.push("logbackups".into()),
        }
    }

    let mut acquisitions = Vec::new();
    let total = sources.len();
    for (index, path) in sources.iter().enumerate() {
        let number = index + 1;
        if number == 1 || number % 10 == 0 {
            progress(format!("Lecture des journaux ({number}/{total})…"));
        }
        if read_log(path, &matcher, &mut result.unknown, &mut acquisitions).is_ok() {
            result.files_read += 1;
        } else {
            result.unread.push(
                path.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
            );
        }
    }

    progress("Identification des recettes et de leurs catégories…".into());
    let mut resolver = LazyResolver::new(&root, catalog, resources, load_labels);
    let mut seen = HashSet::new();
    for acquisition in acquisitions {
        let key = recipe_key(&acquisition.name);
        let canonical = resolver.resolve(&acquisition.name, associations)?;
        if let Some(name) = canonical {
            if seen.insert(recipe_key(&name)) {
                result.recipes.push(name);
            }
        } else {
            result.unidentified.entry(key).or_insert(acquisition);
        }
    }
    Ok(result)
}

#[derive(Serialize)]
struct Payload {
    version: u8,
    blueprints: Vec<PayloadRecipe>,
}

#[derive(Serialize)]
struct PayloadRecipe {
    name: String,
    category: String,
}

pub fn payload<'a>(
    recipes: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Result<String, String> {
    let mut entries: Vec<PayloadRecipe> = Vec::new();
    let mut positions = HashMap::<String, usize>::new();
    for (name, category) in recipes {
        let name = clean_label(&recipe_name(name), 240, true)?;
        let category = clean_label(category, 120, false)?;
        let key = recipe_key(&name);
        if let Some(&position) = positions.get(&key) {
            if !category.is_empty() && entries[position].category.is_empty() {
                entries[position] = PayloadRecipe { name, category };
            }
        } else {
            positions.insert(key, entries.len());
            entries.push(PayloadRecipe { name, category });
        }
    }
    if entries.is_empty() {
        return Err("Sélectionne au moins une recette.".into());
    }
    let data = serde_json::to_string(&Payload {
        version: 2,
        blueprints: entries,
    })
    .map_err(|error| error.to_string())?;
    if data.encode_utf16().count() > 48750 {
        return Err(
            "Sélection trop volumineuse. Envoie les recettes en plusieurs sélections.".into(),
        );
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::tempdir;

    fn catalog(names: &[&str]) -> Catalog {
        Catalog {
            names: names
                .iter()
                .map(|name| (recipe_key(name), (*name).to_owned()))
                .collect(),
            ..Catalog::default()
        }
    }

    fn notice(text: &str, number: usize) -> String {
        format!(
            "<time> [Notice] <SHUDEvent_OnNotification> Added notification \"{text}: \" [{number}] to queue.\n"
        )
    }

    #[test]
    fn bundled_translations_only_apply_when_no_local_match_exists() {
        let french = "Fresnel LMG à Énergie \"Molten\"";
        let molten = "Fresnel \"Molten\" Energy LMG";
        let catalog = catalog(&[molten, "Local label"]);
        let root = tempdir().unwrap();
        let local = root.path().join("data/Localization/fr");
        let bundled = root.path().join("bundled/old_fr");
        fs::create_dir_all(&local).unwrap();
        fs::create_dir_all(&bundled).unwrap();
        fs::write(
            bundled.join("global.ini"),
            format!("item_bundled={french}\n"),
        )
        .unwrap();
        fs::write(
            root.path().join("Game.log"),
            notice(&format!("Schémas reçu : {french}"), 1),
        )
        .unwrap();
        let english = Labels::from([
            ("item_bundled".into(), molten.into()),
            ("item_local".into(), "Local label".into()),
        ]);
        let resources = root.path().join("bundled");
        let run = || {
            scan(
                root.path(),
                &catalog,
                &english,
                Some(&resources),
                &Associations::new(),
                |_| {},
            )
            .unwrap()
        };
        assert_eq!(run().recipes, [molten]);
        fs::write(local.join("global.ini"), format!("item_local={french}\n")).unwrap();
        assert_eq!(run().recipes, ["Local label"]);
        fs::write(
            local.join("global.ini"),
            format!("item_local={french}\nitem_bundled={french}\n"),
        )
        .unwrap();
        let result = run();
        assert!(result.recipes.is_empty());
        assert_eq!(result.unidentified.len(), 1);
    }

    #[test]
    fn fixture_scan_uses_live_and_backups_then_deduplicates_and_builds_payload() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let names = ["Balise \"Aurore\"", "Module Argo", "Filtre boréal"];
        let result = scan(
            &fixtures,
            &catalog(&names),
            &Labels::new(),
            Some(&fixtures),
            &Associations::new(),
            |_| {},
        )
        .unwrap();
        assert_eq!(result.files_read, 3);
        assert_eq!(result.unknown, 1);
        assert_eq!(result.recipes, names);
        let recipes = result.recipes.iter().map(|name| (name.as_str(), ""));
        let data: Value = serde_json::from_str(
            &payload(recipes.chain([
                ("Module Argo [BP]", "Mining Modifier"),
                ("Module Argo Mk II", "Mining Modifier"),
            ]))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(data["version"], 2);
        assert_eq!(data.as_object().unwrap().len(), 2);
        assert_eq!(data["blueprints"].as_array().unwrap().len(), 4);
        assert_eq!(
            data["blueprints"][1],
            json!({"name": "Module Argo", "category": "Mining Modifier"})
        );
    }

    #[test]
    fn all_notification_labels_work_without_ini_and_echoes_are_skipped() {
        let folder = tempdir().unwrap();
        let mut log = String::new();
        let notices = [
            "<EM4>Received Blueprint: Recipe 1 [BP]</EM4>",
            "Received Blueprint: Recipe 2",
            "Plan de fabrication reçu: Recipe 3",
            "Plan Reçu : Recipe 4",
            "Schémas reçu : Recipe 5",
        ];
        for (index, text) in notices.into_iter().enumerate() {
            let number = index + 1;
            log.push_str(&notice(text, number));
            log.push_str(&format!("<time>    \"{text}: \" [{number}]\n"));
        }
        fs::write(folder.path().join("Game.log"), log).unwrap();
        let names = ["Recipe 1", "Recipe 2", "Recipe 3", "Recipe 4", "Recipe 5"];
        let result = scan(
            folder.path(),
            &catalog(&names),
            &Labels::new(),
            Some(folder.path()),
            &Associations::new(),
            |_| {},
        )
        .unwrap();
        assert_eq!(result.recipes, names);
        assert_eq!(result.unknown, 0);
        assert!(result.unidentified.is_empty());
    }

    #[test]
    fn catalog_follows_the_last_page_number_and_stops_on_a_repeated_page() {
        let next = "https://api.star-citizen.wiki/api/blueprints?page%5Bnumber%5D=2&page%5Bsize%5D=200&page%5Bnumber%5D=3";
        let mut requested = Vec::new();
        let result = catalog_from_pages(|url| {
            requested.push(url.to_string());
            serde_json::from_value(json!({"data": [], "links":{"next": next}}))
                .map_err(|e| e.to_string())
        });
        assert!(result.is_err());
        assert_eq!(
            requested,
            [
                BLUEPRINTS_URL,
                &format!("{BLUEPRINTS_URL}&page%5Bnumber%5D=3")
            ]
        );
    }

    #[test]
    fn cached_recipes_keep_variants_separate_and_reject_ambiguous_or_partial_data() {
        let catalog = catalog_from_pages(|_| {
            serde_json::from_value(json!({"data": [
                {"output_name":"Testudo Helmet Earthshake", "uuid":"helmet", "ingredient_count":1,
                 "ingredients":[{"name":"Ouratite","quantity_scu":0.03}]},
                {"output_name":"Testudo Helmet", "uuid":"base", "ingredient_count":2,"ingredients":[]},
                {"output_name":"Duplicate", "uuid":"a"},
                {"output_name":"Duplicate", "uuid":"b"},
                {"output_name":"Duplicate", "uuid":"c"}
            ], "links":{"next":null}})).map_err(|error| error.to_string())
        }).unwrap();
        let helmet = &catalog.recipes["testudo helmet earthshake"];
        assert_eq!(helmet.uuid, "helmet");
        assert_eq!(
            helmet.ingredients.as_ref().unwrap()[0]["quantity_scu"],
            0.03
        );
        assert!(catalog.recipes["testudo helmet"].ingredients.is_none());
        assert!(!catalog.recipes.contains_key("duplicate"));
        assert!(catalog.ambiguous_recipes.contains("duplicate"));
        assert!(catalog.names.contains_key("duplicate"));
    }

    #[test]
    fn catalog_reads_all_pages_and_understands_legacy_cache_on_query_failure() {
        let next = "https://api.star-citizen.wiki/api/blueprints?page%5Bnumber%5D=2";
        let mut requested = Vec::new();
        let catalog = catalog_from_pages(|url| {
            requested.push(url.as_str().to_owned());
            let data = if url.as_str() == BLUEPRINTS_URL {
                json!({"data": [{"output_name": "Bendix", "output": {"type_label": "Docking Collar"}}], "links": {"next": next}})
            } else {
                json!({"data": [{"output_name": "Surveyor", "uuid": "recipe-id", "output_item_uuid": "surveyor-id", "output": {"type": "Radar", "type_label": "Radar", "grade": "3"}}], "links": {"next": null}})
            };
            serde_json::from_value(data).map_err(|error| error.to_string())
        }).unwrap();
        assert_eq!(requested, [BLUEPRINTS_URL, next]);
        assert_eq!(catalog.names["surveyor"], "Surveyor");
        assert_eq!(catalog.item_ids["surveyor-id"], "Surveyor");
        assert_eq!(catalog.recipes["surveyor"].uuid, "recipe-id");
        assert_eq!(catalog.categories["surveyor industrial c"], "Radar");
        assert!(!catalog.categories.contains_key("surveyor industrial d"));
        let folder = tempdir().unwrap();
        let path = folder.path().join("catalog.json");
        assert_eq!(load_catalog_from(&path, || Ok(catalog.clone())), catalog);
        assert_eq!(load_catalog_from(&path, || Err("test".into())), catalog);
        fs::write(&path, r#"{"bendix":"Docking Collar"}"#).unwrap();
        assert_eq!(
            load_catalog_from(&path, || Err("test".into())).categories["bendix"],
            "Docking Collar"
        );
    }

    #[test]
    fn scan_supports_installed_templates_categories_and_saved_associations() {
        let folder = tempdir().unwrap();
        let root = folder.path();
        let translations = root.join("data/Localization");
        fs::create_dir_all(translations.join("one")).unwrap();
        fs::create_dir_all(translations.join("two")).unwrap();
        fs::write(translations.join("one/global.ini"), "\u{feff}crafting_hud_notification_received_blueprint,P=<EM4>%ls erhalten</EM4>\nitem_radar=Radar\nitem_pitman=[S1] Laser de minage Pitman\n").unwrap();
        fs::write(translations.join("two/global.ini"), "  CRAFTING_HUD_NOTIFICATION_RECEIVED_BLUEPRINT ,P =<EM4>Esquema recibido : %1$s [PL]</EM4>\n").unwrap();
        let log = [
            notice("<EM4>[IND-S2-C] Radar erhalten</EM4>", 1),
            notice("<EM4>Laser de minage Pitman erhalten</EM4>", 2),
            notice("<EM4>Objet inconnu erhalten</EM4>", 3),
            notice("Esquema recibido\u{a0}: Radar [PL]", 4),
        ]
        .concat();
        fs::write(root.join("Game.log"), log).unwrap();
        let mut catalog = catalog(&["Radar", "Pitman Mining Laser"]);
        catalog
            .categories
            .insert("radar industrial c".into(), "Radar".into());
        catalog.item_ids.insert("radar-id".into(), "Radar".into());
        let labels = Labels::from([
            ("item_radar".into(), "Radar".into()),
            ("item_pitman".into(), "Pitman Mining Laser".into()),
        ]);
        let run = |aliases: &Associations| {
            scan(root, &catalog, &labels, Some(root), aliases, |_| {}).unwrap()
        };
        let result = run(&Associations::new());
        assert_eq!(
            result.recipes,
            ["Radar Industrial C", "Pitman Mining Laser", "Radar"]
        );
        assert_eq!(result.unknown, 0);
        assert_eq!(result.unidentified.len(), 1);
        assert_eq!(result.unidentified["objet inconnu"].line, 3);
        let path = root.join("blueprint-aliases.json");
        write_cache(
            &path,
            &Associations::from([("objet inconnu".into(), "radar-id".into())]),
        )
        .unwrap();
        let resolved = run(&load_recipe_associations(&path));
        assert_eq!(resolved.recipes, result.recipes);
        assert!(resolved.unidentified.is_empty());
    }

    #[test]
    fn lazy_resolver_loads_labels_and_fallback_only_as_needed() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let french = "Fresnel LMG à Énergie \"Molten\"";
        let molten = "Fresnel \"Molten\" Energy LMG";
        let catalog = catalog(&[molten, "Local label"]);
        let root = tempdir().unwrap();
        let local = root.path().join("data/Localization/fr");
        let bundled = root.path().join("bundled/old_fr");
        fs::create_dir_all(&local).unwrap();
        fs::create_dir_all(&bundled).unwrap();
        fs::write(
            bundled.join("global.ini"),
            format!("item_bundled={french}\n"),
        )
        .unwrap();
        let english = Labels::from([
            ("item_bundled".into(), molten.into()),
            ("item_local".into(), "Local label".into()),
        ]);
        let resources = root.path().join("bundled");
        let associations = Associations::new();

        // 1st resort (Wiki exact match): never touches labels, local, or fallback.
        let loads = AtomicUsize::new(0);
        let mut resolver = LazyResolver::new(root.path(), &catalog, Some(&resources), || {
            loads.fetch_add(1, Ordering::Relaxed);
            english.clone()
        });
        assert_eq!(
            resolver.resolve(molten, &associations).unwrap().as_deref(),
            Some(molten)
        );
        assert_eq!(loads.load(Ordering::Relaxed), 0);
        assert!(resolver.local.is_none());
        assert!(resolver.fallback.is_none());

        // 2nd resort (local global.ini match): loads local, never loads fallback.
        fs::write(local.join("global.ini"), format!("item_local={french}\n")).unwrap();
        let loads = AtomicUsize::new(0);
        let mut resolver = LazyResolver::new(root.path(), &catalog, Some(&resources), || {
            loads.fetch_add(1, Ordering::Relaxed);
            english.clone()
        });
        assert_eq!(
            resolver.resolve(french, &associations).unwrap().as_deref(),
            Some("Local label")
        );
        assert_eq!(loads.load(Ordering::Relaxed), 1);
        assert!(resolver.local.is_some());
        assert!(resolver.fallback.is_none());

        // 3rd resort (bundled fallback): loads fallback only when both Wiki and local miss.
        fs::remove_file(local.join("global.ini")).unwrap();
        let loads = AtomicUsize::new(0);
        let mut resolver = LazyResolver::new(root.path(), &catalog, Some(&resources), || {
            loads.fetch_add(1, Ordering::Relaxed);
            english.clone()
        });
        assert_eq!(
            resolver.resolve(french, &associations).unwrap().as_deref(),
            Some(molten)
        );
        assert_eq!(loads.load(Ordering::Relaxed), 1);
        assert!(resolver.fallback.is_some());
    }

    #[test]
    fn streaming_labels_reader_filters_to_catalog_and_handles_bom_and_non_strings() {
        let catalog = catalog(&["Surveyor"]);
        let raw = "\u{feff}{\"item_keep\":\"Surveyor\",\"item_drop\":\"Unrelated\",\"nested\":{\"a\":1},\"num\":42,\"arr\":[1,2]}";
        let (labels, total) = read_filtered_labels(raw.as_bytes(), &catalog).unwrap();
        assert_eq!(total, 2);
        assert_eq!(
            labels,
            Labels::from([("item_keep".into(), "Surveyor".into())])
        );
    }
}
