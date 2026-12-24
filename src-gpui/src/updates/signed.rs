//! Shared trust boundary for the legacy bridge and Velopack.
use reqwest::{blocking::Client, redirect::Policy};
use ring::{digest, signature};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    fs::File,
    io::{Read, Write},
    path::Path,
    time::Duration,
};
use velopack::VelopackAssetFeed;

pub const REPO: &str = "Palasthan/sc-corpo-manager";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const APP: &str = match option_env!("CORPO_PACK_ID") {
    Some(id) => id,
    None => "CorpoManager",
};
pub const KEY: Option<&str> = option_env!("CORPO_UPDATE_PUBLIC_KEY");
pub const LIMIT: u64 = 512 * 1024 * 1024;
pub const CATALOG: &str = "corpo-velopack.json";
pub const SIG: &str = "corpo-velopack.sig";
#[derive(Deserialize)]
pub struct Catalog {
    pub version: String,
    pub base: Option<String>,
    pub installer: String,
    pub size: u64,
    pub sha256: String,
    pub feed: VelopackAssetFeed,
    pub files: BTreeMap<String, String>,
}

pub fn client() -> reqwest::Result<Client> {
    Client::builder()
        .user_agent(concat!("CorpoManager/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .redirect(Policy::custom(|r| {
            if r.previous().len() < 5
                && r.url().scheme() == "https"
                && matches!(
                    r.url().host_str(),
                    Some(
                        "github.com"
                            | "release-assets.githubusercontent.com"
                            | "objects.githubusercontent.com"
                    )
                )
            {
                r.follow()
            } else {
                r.stop()
            }
        }))
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(20))
        .build()
}
pub fn read_small(response: reqwest::blocking::Response, limit: u64) -> Result<Vec<u8>, ()> {
    let mut bytes = Vec::new();
    response
        .error_for_status()
        .map_err(|_| ())?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| ())?;
    if bytes.len() as u64 > limit {
        return Err(());
    }
    Ok(bytes)
}
fn asset(version: &str, name: &str) -> String {
    format!("https://github.com/{REPO}/releases/download/v{version}/{name}")
}
pub fn metadata(version: &str) -> Result<(Vec<u8>, Vec<u8>), ()> {
    let c = client().map_err(|_| ())?;
    let get = |name, limit| read_small(c.get(asset(version, name)).send().map_err(|_| ())?, limit);
    Ok((get(CATALOG, 4 * 1024 * 1024)?, get(SIG, 64)?))
}
pub fn verify(bytes: &[u8], sig: &[u8], version: &str) -> Result<Catalog, ()> {
    let key = hex::decode(KEY.ok_or(())?).map_err(|_| ())?;
    authenticate(&key, bytes, sig, version)
}
fn valid_hash(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}
fn authenticate(key: &[u8], bytes: &[u8], sig: &[u8], version: &str) -> Result<Catalog, ()> {
    signature::UnparsedPublicKey::new(&signature::ED25519, key)
        .verify(bytes, sig)
        .map_err(|_| ())?;
    let c: Catalog = serde_json::from_slice(bytes).map_err(|_| ())?;
    let v = semver::Version::parse(version).map_err(|_| ())?;
    if !v.pre.is_empty()
        || !v.build.is_empty()
        || c.version != version
        || c.installer != format!("{APP}-win-Setup.exe")
        || !(1..=LIMIT).contains(&c.size)
        || !valid_hash(&c.sha256)
        || c.files.is_empty()
        || !c.files.values().all(|h| valid_hash(h))
    {
        return Err(());
    }
    let mut full = 0;
    for a in &c.feed.Assets {
        let kind = a.Type.to_ascii_lowercase();
        if kind == "full" {
            full += 1
        }
        if !matches!(kind.as_str(), "full" | "delta")
            || a.Version != version
            || a.PackageId != APP
            || a.FileName != format!("{APP}-{version}-{kind}.nupkg")
            || !(1..=LIMIT).contains(&a.Size)
            || !valid_hash(&a.SHA256)
        {
            return Err(());
        }
    }
    if full != 1 || c.feed.Assets.len() > 2 {
        return Err(());
    }
    Ok(c)
}
pub fn hash(mut reader: impl Read) -> Result<String, ()> {
    let mut h = digest::Context::new(&digest::SHA256);
    let mut buf = [0; 65536];
    loop {
        let n = reader.read(&mut buf).map_err(|_| ())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finish()))
}
pub fn download(
    version: &str,
    name: &str,
    size: u64,
    sha: &str,
    path: &Path,
    progress: impl Fn(u8),
) -> Result<(), ()> {
    let mut res = client()
        .map_err(|_| ())?
        .get(asset(version, name))
        .timeout(Duration::from_secs(600))
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|_| ())?;
    let mut out = File::create(path).map_err(|_| ())?;
    let mut total = 0;
    let mut h = digest::Context::new(&digest::SHA256);
    let mut buf = [0; 65536];
    let mut last = 0;
    loop {
        let n = res.read(&mut buf).map_err(|_| ())?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > size {
            return Err(());
        }
        h.update(&buf[..n]);
        out.write_all(&buf[..n]).map_err(|_| ())?;
        let pct = (total * 100 / size) as u8;
        if pct != last {
            progress(pct);
            last = pct;
        }
    }
    if total != size || !sha.eq_ignore_ascii_case(&hex::encode(h.finish())) {
        return Err(());
    }
    out.sync_all().map_err(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::KeyPair;
    #[test]
    fn catalog_is_bound_to_signature_version_and_package() {
        let key = signature::Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let h = "a".repeat(64);
        let mut doc = serde_json::json!({
            "version":"2.0.0", "installer":format!("{APP}-win-Setup.exe"),
            "size":12, "sha256":h, "files":{"foo":h},
            "feed":{"Assets":[{
                "PackageId":APP, "Version":"2.0.0", "Type":"Full",
                "FileName":format!("{APP}-2.0.0-full.nupkg"), "Size":12, "SHA256":h
            }]}
        });
        let check = |doc: &serde_json::Value, v: &str| {
            let data = doc.to_string();
            let bytes = data.as_bytes();
            authenticate(
                key.public_key().as_ref(),
                bytes,
                key.sign(bytes).as_ref(),
                v,
            )
            .is_ok()
        };
        assert!(check(&doc, "2.0.0"));
        assert!(!check(&doc, "1.9.9"));
        assert!(
            authenticate(
                key.public_key().as_ref(),
                doc.to_string().as_bytes(),
                &[0; 64],
                "2.0.0"
            )
            .is_err()
        );
        doc["feed"]["Assets"][0]["FileName"] = "../foo".into();
        assert!(!check(&doc, "2.0.0"));
    }
}
