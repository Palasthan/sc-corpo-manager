use std::collections::HashSet;

use reqwest::blocking::Client;
use serde::Deserialize;

use crate::wiki;

#[derive(Clone, Deserialize)]
pub struct CommodityId {
    pub uuid: String,
    pub name: String,
    pub methods: Option<Vec<String>>,
    #[serde(skip)]
    pub aliases: Vec<String>,
}

#[derive(Deserialize)]
struct CommodityPage {
    #[serde(default)]
    data: Vec<CommodityId>,
    meta: Option<PageMeta>,
}

#[derive(Deserialize)]
struct PageMeta {
    last_page: usize,
}

pub fn list_commodity_ids(client: &Client) -> Result<Vec<CommodityId>, String> {
    let mut commodities = Vec::new();
    let mut seen = HashSet::new();
    let mut page = 1;
    loop {
        let mut url = wiki::api_url("/api/commodities");
        url.query_pairs_mut()
            .append_pair("page[number]", &page.to_string())
            .append_pair("page[size]", "50");
        let result: CommodityPage = wiki::get(client, url)?;
        if result.data.is_empty() {
            break;
        }
        commodities.extend(result.data.into_iter().filter(|item| {
            !item.uuid.is_empty() && !item.name.trim().is_empty() && seen.insert(item.uuid.clone())
        }));
        if result.meta.is_none_or(|meta| page >= meta.last_page) {
            break;
        }
        page += 1;
    }
    Ok(commodities)
}

#[derive(Deserialize)]
struct MarketResponse {
    data: Market,
}

#[derive(Deserialize)]
pub struct Market {
    uex_prices: Option<UexPrices>,
}

#[derive(Deserialize)]
struct UexPrices {
    purchase: Option<Vec<Purchase>>,
}

#[derive(Deserialize)]
struct Purchase {
    price_buy: Option<f64>,
}

impl Market {
    pub fn best_sell_price(&self) -> Option<f64> {
        self.uex_prices
            .as_ref()?
            .purchase
            .as_ref()?
            .iter()
            .filter_map(|row| row.price_buy)
            .filter(|price| *price > 0.0)
            .max_by(f64::total_cmp)
    }
}

fn market_url(commodity: &str) -> reqwest::Url {
    let mut url = wiki::api_url("/api/commodities");
    url.path_segments_mut()
        .expect("Wiki URL has a base")
        .push(commodity);
    url
}

pub fn get_market(client: &Client, commodity: &str) -> Result<Market, String> {
    let MarketResponse { data } = wiki::get(client, market_url(commodity))?;
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires access to the public Star Citizen Wiki"]
    fn live_market_lists_all_pages_and_salvage_prices() {
        let client = wiki::wiki_client().unwrap();
        assert!(list_commodity_ids(&client).unwrap().len() > 100);
        for commodity in ["recycled-material-composite", "construction-materials"] {
            assert!(
                get_market(&client, commodity)
                    .unwrap()
                    .best_sell_price()
                    .is_some()
            );
        }
    }

    #[test]
    fn selects_the_highest_price_a_terminal_pays_the_player() {
        let response: MarketResponse = serde_json::from_value(serde_json::json!({
            "data": {"uex_prices": {"purchase": [
                {"price_buy": 300.0, "price_sell": 0.0},
                {"price_buy": 0.0, "price_sell": 400.0},
                {"price_buy": 260.0, "price_sell": 250.0}
            ]}}
        }))
        .unwrap();
        assert_eq!(response.data.best_sell_price(), Some(300.0));
    }
}
