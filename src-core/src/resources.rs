use flate2::read::GzDecoder;
use std::io::{self, BufRead, BufReader, Read};

include!(concat!(env!("OUT_DIR"), "/notification_templates.rs"));

const COMMODITIES_ARCHIVE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/commodities.gz"));
const FALLBACK_ARCHIVE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/blueprint_fallback.gz"));

const MAX_COMMODITY_BLOCK_BYTES: usize = 8 * 1024 * 1024;

pub fn notification_templates() -> &'static [&'static str] {
    NOTIFICATION_TEMPLATES
}

pub fn read_bundled_commodities() -> io::Result<(Vec<u8>, Vec<u8>)> {
    let mut input = GzDecoder::new(COMMODITIES_ARCHIVE);
    let english = read_length_prefixed(&mut input)?;
    let bundled = read_length_prefixed(&mut input)?;
    Ok((english, bundled))
}

pub fn for_each_fallback_entry(mut visit: impl FnMut(&str, &[u8])) -> io::Result<()> {
    let mut reader = BufReader::with_capacity(64 * 1024, GzDecoder::new(FALLBACK_ARCHIVE));
    let mut line = Vec::with_capacity(256);
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        let slice = line.strip_suffix(b"\n").unwrap_or(&line);
        let slice = slice.strip_suffix(b"\r").unwrap_or(slice);
        if let Some(split) = slice.iter().position(|&byte| byte == b'=')
            && let Ok(key) = std::str::from_utf8(&slice[..split])
        {
            visit(key.trim(), &slice[split + 1..]);
        }
    }
    Ok(())
}

fn read_length_prefixed(input: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut len_bytes = [0u8; 4];
    input.read_exact(&mut len_bytes)?;
    let len = u32::from_le_bytes(len_bytes) as usize;
    if len > MAX_COMMODITY_BLOCK_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Taille de ressource invalide",
        ));
    }
    let mut data = vec![0u8; len];
    input.read_exact(&mut data)?;
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::{
        COMMODITIES_ARCHIVE, FALLBACK_ARCHIVE, for_each_fallback_entry, notification_templates,
        read_bundled_commodities,
    };
    use std::{
        collections::BTreeSet,
        fs,
        io::{BufRead, BufReader},
        path::Path,
    };

    #[test]
    fn packaged_resources_extract_templates_commodities_and_blueprint_entries() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/globals");
        let mut expected_templates = BTreeSet::new();
        let mut expected_english_commodities = BTreeSet::new();
        let mut expected_bundled_commodities = BTreeSet::new();
        let mut sample_item_keys = BTreeSet::new();

        if root.is_dir() {
            for entry in fs::read_dir(&root).unwrap() {
                let entry = entry.unwrap();
                if !entry.file_type().unwrap().is_dir() {
                    continue;
                }
                let Some(path) = fs::read_dir(entry.path())
                    .unwrap()
                    .filter_map(Result::ok)
                    .find(|file| {
                        file.file_type().is_ok_and(|kind| kind.is_file())
                            && file
                                .file_name()
                                .to_string_lossy()
                                .eq_ignore_ascii_case("global.ini")
                    })
                    .map(|file| file.path())
                else {
                    continue;
                };
                let is_english = entry.file_name().eq_ignore_ascii_case("english");
                let mut reader = BufReader::new(fs::File::open(&path).unwrap());
                let mut line = Vec::new();
                let mut first = true;
                while reader.read_until(b'\n', &mut line).unwrap() > 0 {
                    let mut slice = line.as_slice();
                    if first {
                        slice = slice.strip_prefix(b"\xef\xbb\xbf").unwrap_or(slice);
                        first = false;
                    }
                    let slice = slice.strip_suffix(b"\n").unwrap_or(slice);
                    let slice = slice.strip_suffix(b"\r").unwrap_or(slice);
                    if let Some(split) = slice.iter().position(|&b| b == b'=')
                        && let Ok(key) = std::str::from_utf8(&slice[..split])
                        && let Ok(val) = std::str::from_utf8(&slice[split + 1..])
                    {
                        let key = key.trim();
                        let base = key.split(',').next().unwrap_or("").trim();
                        if base.eq_ignore_ascii_case("crafting_hud_notification_received_blueprint")
                            && !val.trim().is_empty()
                        {
                            expected_templates.insert(val.to_owned());
                        }
                        let base_lower = base.to_ascii_lowercase();
                        if base_lower.starts_with("items_commodities_")
                            && !base_lower.contains("_desc")
                            && !val.trim().is_empty()
                        {
                            let pair = (key.to_owned(), val.to_owned());
                            if is_english {
                                expected_english_commodities.insert(pair);
                            } else {
                                expected_bundled_commodities.insert(pair);
                            }
                        }
                        if key.starts_with("item_Name")
                            && !val.is_empty()
                            && val.len() <= 240
                            && sample_item_keys.len() < 100
                        {
                            sample_item_keys.insert((key.to_owned(), val.to_owned()));
                        }
                    }
                    line.clear();
                }
            }
        }

        let actual_templates: BTreeSet<String> = notification_templates()
            .iter()
            .map(|&s| s.to_owned())
            .collect();
        assert_eq!(actual_templates, expected_templates);

        let (english_comm, bundled_comm) = read_bundled_commodities().unwrap();
        let parse_pairs = |bytes: &[u8]| -> BTreeSet<(String, String)> {
            std::str::from_utf8(bytes)
                .unwrap()
                .lines()
                .filter_map(|l| l.split_once('='))
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect()
        };
        assert_eq!(parse_pairs(&english_comm), expected_english_commodities);
        assert_eq!(parse_pairs(&bundled_comm), expected_bundled_commodities);

        let mut found_samples = BTreeSet::new();
        for_each_fallback_entry(|key, value| {
            if let Ok(value) = std::str::from_utf8(value) {
                let pair = (key.to_owned(), value.to_owned());
                if sample_item_keys.contains(&pair) {
                    found_samples.insert(pair);
                }
            }
        })
        .unwrap();
        assert_eq!(found_samples, sample_item_keys);

        // Sanity check: extracted archives stay tiny compared to the 27.88 MiB raw archive.
        assert!(COMMODITIES_ARCHIVE.len() < 256 * 1024);
        assert!(FALLBACK_ARCHIVE.len() < 2 * 1024 * 1024);
    }
}

pub fn read_presence_resources() -> io::Result<String> {
    let mut text = String::new();
    GzDecoder::new(&include_bytes!(concat!(env!("OUT_DIR"), "/presence_l10n.gz"))[..])
        .read_to_string(&mut text)?;
    Ok(text)
}

#[test]
fn presence_archive_contains_templates_and_canonical_names() {
    let data = read_presence_resources().unwrap();
    for expected in [
        "pattern:hud_law_enteredjurisdiction=",
        "canonical:jurisdictions_name_002=Crusader Industries",
        "translation:jurisdictions_name_",
        "location:stanton2_orison=Orison",
    ] {
        assert!(data.contains(expected), "{expected}");
    }
}
