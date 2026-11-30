use std::collections::BTreeSet;

use reqwest::Url;
use serde::Deserialize;

use crate::wiki::{api_url, get, is_rsi_url, wiki_client};

const PAGE_SIZE: usize = 30;

#[derive(Deserialize)]
pub struct Article {
    pub id: u64,
    pub title: String,
    pub channel: Option<String>,
    created_at_human: Option<String>,
    created_at: Option<String>,
}

impl Article {
    pub fn channel(&self) -> &str {
        self.channel.as_deref().unwrap_or("—")
    }

    pub fn date(&self) -> &str {
        self.created_at_human
            .as_deref()
            .or(self.created_at.as_deref())
            .unwrap_or("—")
    }

    pub fn matches(&self, query: &str) -> bool {
        query.is_empty()
            || self.title.to_lowercase().contains(query)
            || self.channel().to_lowercase().contains(query)
    }
}

#[derive(Deserialize)]
pub struct ArticleDetail {
    #[serde(flatten)]
    pub article: Article,
    pub category: Option<String>,
    translations: Option<Translations>,
    rsi_url: Option<String>,
}

impl ArticleDetail {
    pub fn text(&self) -> &str {
        self.translations
            .as_ref()
            .and_then(|texts| {
                texts
                    .french
                    .as_deref()
                    .filter(|text| !text.trim().is_empty())
                    .or(texts.english.as_deref())
            })
            .unwrap_or("")
    }

    pub fn rsi_url(&self) -> Option<Url> {
        Url::parse(self.rsi_url.as_deref()?).ok().filter(is_rsi_url)
    }
}

#[derive(Deserialize)]
struct Translations {
    #[serde(rename = "fr_FR")]
    french: Option<String>,
    #[serde(rename = "en_EN")]
    english: Option<String>,
}

pub struct NewsPage {
    pub articles: Vec<Article>,
    pub number: usize,
    pub total: usize,
    pub has_next: bool,
}

#[derive(Deserialize)]
struct Envelope<T> {
    data: T,
    meta: Option<PageMetadata>,
}

#[derive(Deserialize)]
struct PageMetadata {
    total: Option<usize>,
    current_page: Option<usize>,
    last_page: Option<usize>,
}

pub fn list(number: usize, channel: Option<&str>) -> Result<NewsPage, String> {
    let query = list_url(number, PAGE_SIZE, channel);
    get::<Envelope<Vec<Article>>>(&wiki_client()?, query)
        .map(|response| decode_page(response, number))
}

fn decode_page(response: Envelope<Vec<Article>>, requested_page: usize) -> NewsPage {
    let metadata = response.meta.as_ref();
    let number = metadata
        .and_then(|meta| meta.current_page)
        .filter(|page| *page > 0)
        .unwrap_or(requested_page);
    let total = metadata.and_then(|meta| meta.total);
    let last = metadata
        .and_then(|meta| meta.last_page)
        .or_else(|| total.map(|total| total.div_ceil(PAGE_SIZE)));
    let has_next = last.map_or_else(|| response.data.len() >= PAGE_SIZE, |last| number < last);
    NewsPage {
        total: total.unwrap_or(response.data.len()),
        articles: response.data,
        number,
        has_next,
    }
}

pub fn channels() -> Result<Vec<String>, String> {
    let response: Envelope<Vec<Article>> = get(&wiki_client()?, list_url(1, 200, None))?;
    Ok(response
        .data
        .into_iter()
        .filter_map(|article| article.channel)
        .filter(|channel| !channel.trim().is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect())
}

pub fn detail(id: u64) -> Result<ArticleDetail, String> {
    let response: Envelope<ArticleDetail> =
        get(&wiki_client()?, api_url(&format!("/api/comm-links/{id}")))?;
    Ok(response.data)
}

fn list_url(number: usize, size: usize, channel: Option<&str>) -> Url {
    let mut url = api_url("/api/comm-links");
    let mut query = url.query_pairs_mut();
    query
        .append_pair("page[number]", &number.to_string())
        .append_pair("page[size]", &size.to_string());
    if let Some(channel) = channel {
        query.append_pair("filter[channel]", channel);
    }
    drop(query);
    url
}

#[cfg(test)]
mod tests {
    use super::{Article, ArticleDetail, Envelope, channels, decode_page, detail, list, list_url};

    #[test]
    fn channel_queries_and_pagination_follow_the_wiki_contract() {
        let url = list_url(2, 30, Some("News & Updates"));
        assert_eq!(url.path(), "/api/comm-links");
        assert_eq!(
            url.query_pairs()
                .map(|(name, value)| (name.into_owned(), value.into_owned()))
                .collect::<Vec<_>>(),
            [
                ("page[number]".into(), "2".into()),
                ("page[size]".into(), "30".into()),
                ("filter[channel]".into(), "News & Updates".into()),
            ],
        );
        let response: Envelope<Vec<Article>> = serde_json::from_str(r#"{
            "data":[{"id":1,"title":"Inside Star Citizen","channel":"Transmission","created_at":"2026-11-22"}],
            "meta":{"total":31,"current_page":2,"last_page":2}
        }"#).unwrap();
        let page = decode_page(response, 2);
        assert_eq!((page.number, page.total, page.has_next), (2, 31, false));
        assert!(page.articles[0].matches("transmission"));
        assert_eq!(page.articles[0].date(), "2026-11-22");
    }

    #[test]
    fn detail_prefers_available_french_and_accepts_only_rsi_links() {
        let article = |french: &str, url: &str| {
            serde_json::from_value::<ArticleDetail>(serde_json::json!({
                "id": 1, "title": "Article", "translations": {"fr_FR": french, "en_EN": "English"},
                "rsi_url": url,
            }))
            .unwrap()
        };
        let detail = article(
            "Français",
            "https://robertsspaceindustries.com/en/comm-link/1",
        );
        assert_eq!(detail.text(), "Français");
        assert!(detail.rsi_url().is_some());
        let fallback = article("", "https://robertsspaceindustries.com.other.test/article");
        assert_eq!(fallback.text(), "English");
        assert!(fallback.rsi_url().is_none());
    }

    #[test]
    #[ignore = "requires access to the public Star Citizen Wiki"]
    fn live_wiki_channel_page_and_article_are_compatible() {
        let available_channels = channels().unwrap();
        assert!(
            available_channels
                .iter()
                .any(|channel| channel == "Transmission")
        );
        let page = list(2, Some("Transmission")).unwrap();
        assert_eq!(page.number, 2);
        assert!(!page.articles.is_empty());
        assert!(
            page.articles
                .iter()
                .all(|article| article.channel() == "Transmission")
        );
        let first = &page.articles[0];
        assert_eq!(detail(first.id).unwrap().article.id, first.id);
    }
}
