use std::{sync::OnceLock, time::Duration};

use reqwest::{Url, blocking::Client};
use serde::de::DeserializeOwned;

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

pub fn is_rsi_url(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
        && url.host_str().is_some_and(|host| {
            host == "robertsspaceindustries.com" || host.ends_with(".robertsspaceindustries.com")
        })
}
