use flate2::read::GzDecoder;
use std::io::{self, Read};

const ARCHIVE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/globals.gz"));

pub fn bundled_globals() -> io::Result<impl Iterator<Item = io::Result<(String, Vec<u8>)>>> {
    let mut input = GzDecoder::new(ARCHIVE);
    let mut count = [0; 4];
    input.read_exact(&mut count)?;
    Ok((0..u32::from_le_bytes(count)).map(move |_| read_entry(&mut input)))
}

fn read_entry(input: &mut impl Read) -> io::Result<(String, Vec<u8>)> {
    let (mut name_len, mut data_len) = ([0; 4], [0; 8]);
    input.read_exact(&mut name_len)?;
    input.read_exact(&mut data_len)?;
    let name_len = u32::from_le_bytes(name_len) as usize;
    let data_len = u64::from_le_bytes(data_len);
    if name_len > 4096 || data_len > 64 * 1024 * 1024 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Taille de ressource invalide",
        ));
    }
    let mut name = vec![0; name_len];
    let mut data = vec![0; data_len as usize];
    input.read_exact(&mut name)?;
    input.read_exact(&mut data)?;
    let name =
        String::from_utf8(name).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    Ok((name, data))
}

#[cfg(test)]
mod tests {
    use super::bundled_globals;
    use std::{collections::BTreeSet, fs, path::Path};

    #[test]
    fn packaged_files_match_the_source_bytes() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/resources/globals");
        let expected: BTreeSet<_> = fs::read_dir(&root)
            .unwrap()
            .filter_map(|entry| {
                let entry = entry.unwrap();
                entry
                    .path()
                    .join("global.ini")
                    .is_file()
                    .then(|| entry.file_name())
            })
            .collect();
        let mut found = BTreeSet::new();
        for entry in bundled_globals().unwrap() {
            let (name, data) = entry.unwrap();
            assert_eq!(
                data,
                fs::read(root.join(&name).join("global.ini")).unwrap(),
                "{name}"
            );
            assert!(found.insert(name.into()));
        }
        assert_eq!(expected, found);
    }
}
