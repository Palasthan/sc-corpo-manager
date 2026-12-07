use std::{collections::HashSet, thread};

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

pub fn list_commodity_ids(
    client: &Client,
    pages: Option<usize>,
) -> Result<Vec<CommodityId>, String> {
    let mut commodities = Vec::new();
    let mut seen = HashSet::new();
    let mut page = 1;
    while pages.is_none_or(|limit| page <= limit) {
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
    data: MarketData,
}

#[derive(Deserialize)]
struct MarketData {
    uuid: String,
    name: String,
    uex_prices: Option<UexPrices>,
}

#[derive(Deserialize)]
struct UexPrices {
    purchase: Option<Vec<Purchase>>,
}

#[derive(Deserialize)]
struct Purchase {
    terminal_code: Option<String>,
    terminal_name: Option<String>,
    price_buy: Option<f64>,
    price_sell: Option<f64>,
    starmap_location: Option<Location>,
}

#[derive(Deserialize)]
struct Location {
    name: Option<String>,
}

#[derive(Clone)]
pub struct TerminalPrice {
    pub terminal_code: String,
    pub terminal_name: String,
    pub price_buy: f64,
    pub price_sell: f64,
    pub location: String,
}

pub struct Market {
    pub uuid: String,
    pub name: String,
    pub terminals: Vec<TerminalPrice>,
}

impl Market {
    pub fn best_sell(&self) -> Option<&TerminalPrice> {
        self.terminals
            .iter()
            .filter(|row| row.price_buy > 0.0)
            .reduce(|a, b| if b.price_buy > a.price_buy { b } else { a })
    }

    pub fn best_buy(&self) -> Option<&TerminalPrice> {
        self.terminals
            .iter()
            .filter(|row| row.price_sell > 0.0)
            .reduce(|a, b| if b.price_sell < a.price_sell { b } else { a })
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
    let terminals = data
        .uex_prices
        .and_then(|prices| prices.purchase)
        .unwrap_or_default()
        .into_iter()
        .map(|row| TerminalPrice {
            terminal_code: row.terminal_code.unwrap_or_default(),
            terminal_name: row.terminal_name.unwrap_or_default(),
            price_buy: row.price_buy.unwrap_or_default(),
            price_sell: row.price_sell.unwrap_or_default(),
            location: row
                .starmap_location
                .and_then(|location| location.name)
                .unwrap_or_default(),
        })
        .collect();
    Ok(Market {
        uuid: data.uuid,
        name: data.name,
        terminals,
    })
}

pub fn fetch_markets(
    client: &Client,
    ids: &[String],
    mut progress: impl FnMut(usize, usize),
) -> Result<Vec<Market>, String> {
    let mut markets = Vec::new();
    let mut first_error = None;
    let mut done = 0;
    for chunk in ids.chunks(12) {
        let rows = thread::scope(|scope| {
            let tasks: Vec<_> = chunk
                .iter()
                .map(|id| scope.spawn(move || get_market(client, id)))
                .collect();
            tasks
                .into_iter()
                .map(|task| {
                    task.join()
                        .unwrap_or_else(|_| Err("Chargement des prix interrompu.".into()))
                })
                .collect::<Vec<_>>()
        });
        for row in rows {
            match row {
                Ok(market) => markets.push(market),
                Err(error) => {
                    first_error.get_or_insert(error);
                }
            }
        }
        done += chunk.len();
        progress(done, ids.len());
    }
    if markets.is_empty()
        && let Some(error) = first_error
    {
        return Err(error);
    }
    Ok(markets)
}

pub struct Route {
    pub name: String,
    pub from: TerminalPrice,
    pub to: TerminalPrice,
    pub profit: f64,
    pub margin: f64,
}

pub fn compute_routes(markets: &[Market]) -> Vec<Route> {
    let mut routes: Vec<_> = markets
        .iter()
        .filter_map(|market| {
            let (from, to) = market.best_buy().zip(market.best_sell())?;
            let profit = to.price_buy - from.price_sell;
            if from.terminal_code == to.terminal_code || profit <= 0.0 {
                return None;
            }
            Some(Route {
                name: market.name.clone(),
                from: from.clone(),
                to: to.clone(),
                profit,
                margin: profit / from.price_sell * 100.0,
            })
        })
        .collect();
    routes.sort_by(|a, b| b.profit.total_cmp(&a.profit));
    routes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_the_prices_from_the_players_perspective() {
        let terminal = |code: &str, buy, sell| TerminalPrice {
            terminal_code: code.into(),
            terminal_name: code.into(),
            price_buy: buy,
            price_sell: sell,
            location: String::new(),
        };
        let markets = [Market {
            uuid: "ore".into(),
            name: "Gold".into(),
            terminals: vec![
                terminal("SELL-HERE", 300.0, 0.0),
                terminal("BUY-HERE", 0.0, 200.0),
                terminal("MID", 260.0, 250.0),
            ],
        }];
        let routes = compute_routes(&markets);
        assert_eq!(routes[0].from.terminal_code, "BUY-HERE");
        assert_eq!(routes[0].to.terminal_code, "SELL-HERE");
        assert_eq!(routes[0].profit, 100.0);
        assert_eq!(routes[0].margin, 50.0);
    }
}
