use std::{cmp::Reverse, collections::HashSet, time::Duration};

use jiff::Timestamp;
use reqwest::{Url, blocking::Client};
use serde::Deserialize;
use serde_json::Value;

const FEED_URL: &str = "https://sc-feed.subliminal.gg/api/sc-feed";

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Category {
    ScMotd,
    EvoMotd,
    PatchNews,
    ScNews,
    ScLeaks,
}

impl Category {
    pub const ALL: [Self; 5] = [
        Self::ScMotd,
        Self::EvoMotd,
        Self::PatchNews,
        Self::ScNews,
        Self::ScLeaks,
    ];

    fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|category| category.id() == id)
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::ScMotd => "sc-motd",
            Self::EvoMotd => "evo-motd",
            Self::PatchNews => "patch-news",
            Self::ScNews => "sc-news",
            Self::ScLeaks => "sc-leaks",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ScMotd => "MOTD",
            Self::EvoMotd => "EVO-MOTD",
            Self::PatchNews => "PATCHS",
            Self::ScNews => "NEWS",
            Self::ScLeaks => "LEAKS",
        }
    }
}

pub struct Article {
    pub category: Category,
    pub id: String,
    pub title: String,
    pub published_at: Option<Timestamp>,
    pub body: Option<String>,
    pub url: Option<Url>,
    pub media: Vec<Media>,
}

pub enum Media {
    Image(Url),
    Video(Url),
}

impl Media {
    fn from_url(value: &Value) -> Option<Self> {
        let url = https_url(value.as_str()?)?;
        let extension = url.path().rsplit_once('.').map(|(_, extension)| extension);
        if extension.is_some_and(|extension| {
            ["mp4", "webm", "ogv"]
                .iter()
                .any(|video| extension.eq_ignore_ascii_case(video))
        }) {
            Some(Self::Video(url))
        } else {
            Some(Self::Image(url))
        }
    }
}

#[derive(Deserialize)]
struct FeedChannel {
    id: String,
    messages: Vec<Value>,
}

#[derive(Deserialize)]
struct FeedMessage {
    id: String,
    title: String,
    timestamp: Option<String>,
    ts_raw: Option<String>,
    body: Option<String>,
    url: Option<String>,
    #[serde(default)]
    image: Value,
}

pub fn fetch() -> Result<Vec<Article>, String> {
    let client = Client::builder()
        .https_only(true)
        .timeout(Duration::from_secs(12))
        .build()
        .map_err(|_| "Impossible d’initialiser la connexion à SC Feed.")?;
    let response = client
        .get(FEED_URL)
        .send()
        .map_err(|_| "Impossible de joindre SC Feed.")?;
    if !response.status().is_success() {
        return Err(format!(
            "SC Feed a renvoyé HTTP {}.",
            response.status().as_u16()
        ));
    }

    let channels = response
        .json()
        .map_err(|_| "SC Feed a renvoyé une réponse illisible.")?;
    Ok(articles_from(channels))
}

fn articles_from(channels: Vec<FeedChannel>) -> Vec<Article> {
    let mut articles = Vec::new();
    for channel in channels {
        let Some(category) = Category::from_id(&channel.id) else {
            continue;
        };
        articles.extend(
            channel
                .messages
                .into_iter()
                .filter_map(|message| serde_json::from_value::<FeedMessage>(message).ok())
                .map(|message| message.into_article(category)),
        );
    }

    articles.sort_by_key(|article| Reverse(article.published_at));
    let mut seen = HashSet::new();
    articles.retain(|article| seen.insert((article.category, article.id.clone())));
    articles
}

impl FeedMessage {
    fn into_article(self, category: Category) -> Article {
        let published_at = [self.timestamp, self.ts_raw]
            .into_iter()
            .flatten()
            .find_map(|date| date.parse().ok());
        Article {
            category,
            id: self.id,
            title: self.title,
            published_at,
            body: self.body.filter(|body| !body.trim().is_empty()),
            url: self.url.as_deref().and_then(https_url),
            media: parse_media(self.image),
        }
    }
}

fn parse_media(value: Value) -> Vec<Media> {
    match value {
        Value::Array(values) => values.iter().filter_map(Media::from_url).collect(),
        Value::String(ref string) if string.trim_start().starts_with('[') => {
            serde_json::from_str::<Vec<Value>>(string)
                .unwrap_or_default()
                .iter()
                .filter_map(Media::from_url)
                .collect()
        }
        single => Media::from_url(&single).into_iter().collect(),
    }
}

pub fn https_url(value: &str) -> Option<Url> {
    let url = Url::parse(value.trim()).ok()?;
    (url.scheme() == "https" && url.username().is_empty() && url.password().is_none())
        .then_some(url)
}

#[cfg(test)]
mod tests {
    use super::{Category, FeedChannel, Media, articles_from, fetch};

    #[test]
    fn flattens_only_supported_categories_in_publication_order() {
        let channels: Vec<FeedChannel> = serde_json::from_str(
            r#"[
                {"id":"sc-news","messages":[
                    {"id":"1578491637426950330","title":"News","timestamp":"2026-12-01T10:11:12.319Z"},
                    {"id":"undated","title":"Sans date","timestamp":"?"}
                ]},
                {"id":"cig-news","messages":[
                    {"id":"ignored","title":"Autre canal","timestamp":"2026-12-05T00:00:00Z"}
                ]},
                {"id":"sc-leaks","messages":[
                    {"id":"1578491637426950330","title":"Leak","timestamp":"2026-12-04T10:11:12Z"}
                ]},
                {"id":"patch-news","messages":[
                    {"id":"patch","title":"Patch","timestamp":"2026-12-03T10:11:12Z"}
                ]},
                {"id":"sc-motd","messages":[
                    {"id":"motd","title":"Motd","timestamp":"?","ts_raw":"2026-12-02T10:11:12Z"}
                ]},
                {"id":"evo-motd","messages":[
                    {"id":"evo","title":"Evo","timestamp":"2026-12-03T20:11:12Z"}
                ]}
            ]"#,
        )
        .unwrap();
        let articles = articles_from(channels);

        assert_eq!(
            articles
                .iter()
                .map(|article| article.category)
                .collect::<Vec<_>>(),
            [
                Category::ScLeaks,
                Category::EvoMotd,
                Category::PatchNews,
                Category::ScMotd,
                Category::ScNews,
                Category::ScNews,
            ],
        );
        assert_eq!(articles[0].id, "1578491637426950330");
        assert_eq!(articles[4].id, articles[0].id);
        assert!(articles[3].published_at.is_some());
        assert!(articles[5].published_at.is_none());
    }

    #[test]
    fn extracts_zero_one_or_several_media_in_feed_order() {
        let channels = serde_json::from_str(
            r####"[{"id":"sc-leaks","messages":[
                {"id":"1","title":"Single","body":"### Leak","url":"","image":"https://example.test/one.png"},
                {"id":"2","title":"Gallery","url":"https://example.test/source","image":"[\"https://example.test/two.jpg\",null,\"https://example.test/clip.MP4?ex=123&token=abc\",\"https://example.test/three.webp\",\"file:///ignored.png\"]"},
                {"id":"3","title":"Title only","body":null,"url":"javascript:alert(0)"},
                {"id":"4","title":"Bad image","image":"[not JSON]"},
                {"id":"5","title":"Array","image":["https://example.test/asset","https://example.test/clip.webm"]},
                {"id":"6","title":"Null","image":null}
            ]}]"####,
        )
        .unwrap();
        let articles = articles_from(channels);
        assert_eq!(articles[0].body.as_deref(), Some("### Leak"));
        assert!(articles[0].url.is_none());
        assert!(matches!(&articles[0].media[..], [Media::Image(url)] if url.path() == "/one.png"));
        assert_eq!(articles[1].url.as_ref().unwrap().path(), "/source");
        assert!(matches!(
            &articles[1].media[..],
            [Media::Image(first), Media::Video(second), Media::Image(third)]
                if first.path() == "/two.jpg"
                    && second.path() == "/clip.MP4"
                    && second.query() == Some("ex=123&token=abc")
                    && third.path() == "/three.webp"
        ));
        assert!(articles[2].body.is_none());
        assert!(articles[2].url.is_none());
        assert!(articles[2].media.is_empty());
        assert!(articles[3].media.is_empty());
        assert!(matches!(
            &articles[4].media[..],
            [Media::Image(_), Media::Video(_)]
        ));
        assert!(articles[5].media.is_empty());
    }

    #[test]
    #[ignore = "requires access to the public SC Feed API"]
    fn live_feed_contains_supported_categories() {
        let articles = fetch().unwrap();
        for category in Category::ALL {
            assert!(articles.iter().any(|article| article.category == category));
        }
        assert!(
            articles
                .windows(2)
                .all(|pair| pair[0].published_at >= pair[1].published_at)
        );
    }
}
