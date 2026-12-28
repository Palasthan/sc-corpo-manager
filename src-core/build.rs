use flate2::{Compression, write::GzEncoder};
use std::{
    collections::BTreeSet,
    env, fs,
    io::{self, BufRead, BufReader, BufWriter, Write},
    path::PathBuf,
};

const NOTIFICATION_KEY: &str = "crafting_hud_notification_received_blueprint";
const COMMODITY_PREFIX: &str = "items_commodities_";
const MAX_FALLBACK_VALUE_BYTES: usize = 240;

fn main() -> io::Result<()> {
    let source = PathBuf::from("assets/globals");
    println!("cargo:rerun-if-changed={}", source.display());
    let mut paths = Vec::new();
    if source.is_dir() {
        for entry in fs::read_dir(&source)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let dir = entry.path();
            println!("cargo:rerun-if-changed={}", dir.display());
            if let Some(ini) = find_global_ini(&dir)? {
                println!("cargo:rerun-if-changed={}", ini.display());
                paths.push(ini);
            }
        }
    }
    paths.sort();
    let mut presence = BTreeSet::new();

    let mut notifications = BTreeSet::new();
    let mut english_commodities = BTreeSet::new();
    let mut bundled_commodities = BTreeSet::new();
    let mut fallback_entries = BTreeSet::new();
    let mut reputation_labels = String::new();

    let mut line = Vec::with_capacity(512);
    for path in &paths {
        let language = path
            .parent()
            .and_then(|parent| parent.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let is_english = language.eq_ignore_ascii_case("english");

        let mut reader = BufReader::with_capacity(64 * 1024, fs::File::open(path)?);
        let mut first_line = true;
        loop {
            line.clear();
            if reader.read_until(b'\n', &mut line)? == 0 {
                break;
            }
            let mut slice = line.as_slice();
            if first_line {
                slice = slice.strip_prefix(b"\xef\xbb\xbf").unwrap_or(slice);
                first_line = false;
            }
            let slice = slice.strip_suffix(b"\n").unwrap_or(slice);
            let slice = slice.strip_suffix(b"\r").unwrap_or(slice);
            let Some(split) = slice.iter().position(|&byte| byte == b'=') else {
                continue;
            };
            let Ok(raw_key) = std::str::from_utf8(&slice[..split]) else {
                continue;
            };
            let key = raw_key.trim();
            if key.is_empty() {
                continue;
            }
            let raw_value = &slice[split + 1..];
            let Ok(value) = std::str::from_utf8(raw_value) else {
                continue;
            };

            let base_key = key.split(',').next().unwrap_or("").trim();
            if base_key.eq_ignore_ascii_case(NOTIFICATION_KEY) {
                if !value.trim().is_empty() {
                    notifications.insert(value.to_owned());
                }
                continue;
            }

            let key_lower = key.to_ascii_lowercase();
            let base_lower = base_key.to_ascii_lowercase();
            if is_english
                && (base_lower.ends_with("_repui_name")
                    || base_lower.starts_with("repscope_")
                    || base_lower.starts_with("repstanding_"))
                && value.len() <= 120
            {
                reputation_labels.push_str(&format!("{base_lower}={value}\n"));
            }
            let kind = if base_lower == "hud_law_enteredjurisdiction" {
                "pattern"
            } else if base_lower == "hints_actorstatusdownedenter" {
                "downed"
            } else if matches!(
                base_lower.as_str(),
                "refinery_ui_jobcomplete" | "refinery_ui_multiplejobscomplete"
            ) {
                "refinery"
            } else if base_lower.starts_with("jurisdictions_name_") {
                if is_english {
                    "canonical"
                } else {
                    "translation"
                }
            } else if is_english
                && value.len() <= 120
                && ["rr_", "stanton", "pyro", "nyx", "delamar_", "outpost_"]
                    .iter()
                    .any(|p| base_lower.starts_with(p))
                && !base_lower.contains("_desc")
                && ![
                    "_clinic",
                    "_hab",
                    "_lobby",
                    "_hangar",
                    "_shop",
                    "_store",
                    "_food",
                    "_bar",
                    "_armory",
                    "_clothing",
                    "_galleria",
                    "_admin",
                    "_cargo",
                    "_refinery",
                ]
                .iter()
                .any(|p| base_lower.ends_with(p))
            {
                "location"
            } else {
                ""
            };
            if !kind.is_empty() && !value.trim().is_empty() {
                presence.insert((format!("{kind}:{base_lower}"), value.trim().to_owned()));
            }
            if base_lower.starts_with(COMMODITY_PREFIX)
                && !base_lower.contains("_desc")
                && !value.trim().is_empty()
            {
                let pair = (key.to_owned(), value.to_owned());
                if is_english {
                    english_commodities.insert(pair);
                } else {
                    bundled_commodities.insert(pair);
                }
            }

            if !value.is_empty()
                && value.len() <= MAX_FALLBACK_VALUE_BYTES
                && !key_lower.contains("_desc")
                && is_blueprint_fallback_key(&key_lower)
            {
                fallback_entries.insert((key.to_owned(), value.to_owned()));
            }
        }
    }

    let target = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR fourni par Cargo"));
    fs::write(target.join("reputation.ini"), reputation_labels)?;

    // 1. Notification templates (~5 strings, plain static slice).
    let mut templates_rs = String::from("pub const NOTIFICATION_TEMPLATES: &[&str] = &[\n");
    for template in &notifications {
        templates_rs.push_str(&format!("    {template:?},\n"));
    }
    templates_rs.push_str("];\n");
    fs::write(target.join("notification_templates.rs"), templates_rs)?;

    let mut archive = GzEncoder::new(
        fs::File::create(target.join("presence_l10n.gz"))?,
        Compression::best(),
    );
    archive.write_all(&encode_ini_entries(&presence))?;
    archive.finish()?;

    // 2. Deduplicated commodity labels (english + other languages), gzipped.
    let english_bytes = encode_ini_entries(&english_commodities);
    let bundled_bytes = encode_ini_entries(&bundled_commodities);
    {
        let output = BufWriter::new(fs::File::create(target.join("commodities.gz"))?);
        let mut archive = GzEncoder::new(output, Compression::best());
        archive.write_all(&(english_bytes.len() as u32).to_le_bytes())?;
        archive.write_all(&english_bytes)?;
        archive.write_all(&(bundled_bytes.len() as u32).to_le_bytes())?;
        archive.write_all(&bundled_bytes)?;
        archive.finish()?.flush()?;
    }

    // 3. Deduplicated blueprint fallback entries, streamed on 3rd-resort lookup only.
    {
        let output = BufWriter::new(fs::File::create(target.join("blueprint_fallback.gz"))?);
        let mut archive = GzEncoder::new(output, Compression::best());
        for (key, value) in &fallback_entries {
            archive.write_all(key.as_bytes())?;
            archive.write_all(b"=")?;
            archive.write_all(value.as_bytes())?;
            archive.write_all(b"\n")?;
        }
        archive.finish()?.flush()?;
    }

    Ok(())
}

fn find_global_ini(dir: &std::path::Path) -> io::Result<Option<PathBuf>> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_file()
            && entry
                .file_name()
                .to_string_lossy()
                .eq_ignore_ascii_case("global.ini")
        {
            return Ok(Some(entry.path()));
        }
    }
    Ok(None)
}

fn encode_ini_entries(entries: &BTreeSet<(String, String)>) -> Vec<u8> {
    let mut buffer = Vec::new();
    for (key, value) in entries {
        buffer.extend_from_slice(key.as_bytes());
        buffer.push(b'=');
        buffer.extend_from_slice(value.as_bytes());
        buffer.push(b'\n');
    }
    buffer
}

fn is_blueprint_fallback_key(key_lower: &str) -> bool {
    const INCLUDE_PREFIXES: &[&str] = &[
        "item_",
        "ph-item",
        "items_",
        "vehicle_",
        "weapon_",
        "salvage_",
        "crafting_",
        "blueprint_",
    ];
    if INCLUDE_PREFIXES
        .iter()
        .any(|prefix| key_lower.starts_with(prefix))
    {
        return true;
    }
    const EXCLUDE_PREFIXES: &[&str] = &[
        "human_",
        "port_",
        "area_",
        "dlg_",
        "pu_",
        "mission_",
        "ui_",
        "hud_",
        "shop_",
        "ea_",
        "dfm_",
        "dxsm_",
        "dxsh_",
        "mobiglas_",
        "hints_",
        "chat_",
        "pause_",
        "input_",
    ];
    key_lower.contains("_name")
        && !EXCLUDE_PREFIXES
            .iter()
            .any(|prefix| key_lower.starts_with(prefix))
}
