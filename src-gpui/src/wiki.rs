use std::{sync::OnceLock, time::Duration};

use reqwest::{Url, blocking::Client};
use serde::{Deserialize, de::DeserializeOwned};

static WIKI_CLIENT: OnceLock<Result<Client, String>> = OnceLock::new();

pub fn api_url(path: &str) -> Url {
    let mut url = Url::parse("https://api.star-citizen.wiki").expect("Valid Wiki base URL");
    url.set_path(path);
    url
}

pub fn wiki_client() -> Result<Client, String> {
    WIKI_CLIENT
        .get_or_init(|| {
            Client::builder()
                .https_only(true)
                .timeout(Duration::from_secs(12))
                .pool_idle_timeout(Duration::from_secs(30))
                .pool_max_idle_per_host(4)
                .build()
                .map_err(|_| "Impossible d’initialiser la connexion au Wiki.".into())
        })
        .clone()
}

pub fn get<T: DeserializeOwned>(client: &Client, url: Url) -> Result<T, String> {
    let response = client
        .get(url)
        .send()
        .map_err(|_| "Impossible de joindre le Wiki Star Citizen.")?;
    if !response.status().is_success() {
        return Err(format!(
            "Le Wiki Star Citizen a renvoyé HTTP {}.",
            response.status().as_u16()
        ));
    }
    response
        .json()
        .map_err(|_| "Le Wiki Star Citizen a renvoyé une réponse illisible.".into())
}

#[derive(Deserialize)]
struct Page<T> {
    data: Vec<T>,
    meta: PageMeta,
}

#[derive(Deserialize)]
struct PageMeta {
    current_page: usize,
    last_page: usize,
}

/// Keep filters fixed and build each page URL afresh. Wiki pagination links can
/// repeat the page number, and the server may cap the requested page size.
pub fn list<T: DeserializeOwned>(client: &Client, url: Url) -> Result<Vec<T>, String> {
    let mut items = Vec::new();
    for number in 1..=100 {
        let mut page = url.clone();
        page.query_pairs_mut()
            .append_pair("page[size]", "100")
            .append_pair("page[number]", &number.to_string());
        let response: Page<T> = get(client, page)?;
        if response.meta.current_page != number
            || response.data.is_empty() && number < response.meta.last_page
        {
            return Err("Le catalogue du Wiki est incomplet.".into());
        }
        items.extend(response.data);
        if number >= response.meta.last_page {
            return Ok(items);
        }
    }
    Err("Pagination du Wiki invalide.".into())
}

pub fn is_rsi_url(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
        && url.host_str().is_some_and(|host| {
            host == "robertsspaceindustries.com" || host.ends_with(".robertsspaceindustries.com")
        })
}
