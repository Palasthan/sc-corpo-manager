#[cfg(all(test, windows))]
mod desktop_tests;
mod stats;

use std::{collections::HashSet, sync::Arc};

use gpui_kit::{
    component::{
        IconName, Placement, Sizable, WindowExt,
        button::{Button, ButtonVariants},
    },
    prelude::FluentBuilder,
    *,
};
use reqwest::Url;
use serde_json::Value;
use uuid::Uuid;

use crate::{
    blueprint_wiki::wiki_link,
    component_stock_data::Component,
    dashboard::{data_error, muted},
    image_cache::{self, ImageSpec},
    theme::{BORDER, card, heading},
    wiki::{api_url, get, wiki_client},
};

use stats::{Stat, Statistics};

pub(super) fn trigger(component: &Component, row_id: &str) -> Button {
    let component = component.clone();
    Button::new(format!("component-detail-{row_id}"))
        .ghost()
        .w_full()
        .px_0()
        .accessibility_label(format!("Voir le composant · {}", component.name))
        .child(
            div()
                .w_full()
                .min_w_0()
                .truncate()
                .child(component.name.clone()),
        )
        .on_click(move |_, window, cx| open(component.clone(), window, cx))
}

fn open(component: Component, window: &mut Window, cx: &mut App) {
    let detail = cx.new(|cx| {
        let mut detail = Detail {
            component,
            wiki: WikiState::Loading,
            image: ImageState::Loading,
            expanded: false,
        };
        detail.load(cx);
        detail
    });
    cx.observe_release(&detail, |detail, cx| {
        if let ImageState::Ready(image) =
            std::mem::replace(&mut detail.image, ImageState::Unavailable)
        {
            image_cache::release_images([image], cx);
        }
    })
    .detach();
    show_sheet(detail, window, cx);
}

fn show_sheet(detail: Entity<Detail>, window: &mut Window, cx: &mut App) {
    window.open_sheet_at(Placement::Right, cx, move |sheet, window, _| {
        sheet
            .size(px(530.0).min(window.viewport_size().width))
            .child(detail.clone())
    });
}

struct Detail {
    component: Component,
    wiki: WikiState,
    image: ImageState,
    expanded: bool,
}

enum WikiState {
    Loading,
    Ready(Box<WikiDetail>),
    Failed(String),
}

enum ImageState {
    Loading,
    Ready(Arc<RenderImage>),
    Unavailable,
}

struct WikiDetail {
    name: Option<String>,
    manufacturer: Option<String>,
    classification: Option<String>,
    size: Option<u32>,
    grade: Option<String>,
    item_class: Option<String>,
    description: Option<String>,
    version: Option<String>,
    page: Option<Url>,
    images: Vec<Url>,
    statistics: Statistics,
}

impl Detail {
    fn load(&mut self, cx: &mut Context<Self>) {
        let Ok(id) = Uuid::parse_str(&self.component.item_uuid) else {
            self.wiki = WikiState::Failed("Ce composant n’a pas d’identifiant Wiki valide.".into());
            self.image = ImageState::Unavailable;
            cx.notify();
            return;
        };
        self.wiki = WikiState::Loading;
        self.image = ImageState::Loading;
        let request = cx.background_spawn(async move { fetch(id) });
        cx.spawn(async move |view, cx| {
            let result = request.await;
            let images = result
                .as_ref()
                .map(|detail| detail.images.clone())
                .unwrap_or_default();
            if view
                .update(cx, |detail, cx| {
                    detail.wiki = match result {
                        Ok(data) => WikiState::Ready(Box::new(data)),
                        Err(error) => WikiState::Failed(error),
                    };
                    if images.is_empty() {
                        detail.image = ImageState::Unavailable;
                    }
                    cx.notify();
                })
                .is_err()
                || images.is_empty()
            {
                return;
            }
            let thumbnail = cx
                .background_spawn(async move {
                    images
                        .into_iter()
                        .find_map(|url| image_cache::load(url, ImageSpec::THUMBNAIL))
                })
                .await;
            let _ = view.update(cx, |detail, cx| {
                detail.image = thumbnail.map_or(ImageState::Unavailable, ImageState::Ready);
                image_cache::flush_gpu_drops(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn header(&self, wiki: Option<&WikiDetail>) -> Div {
        let component = &self.component;
        let name = wiki
            .and_then(|wiki| wiki.name.as_deref())
            .unwrap_or(&component.name);
        let size = wiki
            .and_then(|wiki| wiki.size)
            .or(component.size)
            .map(|size| format!("Taille {size}"));
        let grade = wiki
            .and_then(|wiki| wiki.grade.as_deref())
            .or(component.grade.as_deref())
            .map(|grade| format!("Grade {grade}"));
        let category = wiki
            .and_then(|wiki| wiki.classification.as_deref())
            .or(component.classification.as_deref());
        let item_class = wiki
            .and_then(|wiki| wiki.item_class.as_deref())
            .or(component.item_class.as_deref());
        let metadata = [
            category.map(str::to_owned),
            size,
            grade,
            item_class.map(str::to_owned),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
        let photo = match &self.image {
            ImageState::Ready(image) => img(image.clone())
                .size(px(104.0))
                .object_fit(ObjectFit::Contain)
                .rounded_md()
                .into_any_element(),
            ImageState::Loading => image_placeholder("Chargement…").into_any_element(),
            ImageState::Unavailable => image_placeholder("Image indisponible").into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(div().flex_shrink_0().child(photo))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .items_start()
                            .child(heading(name.to_owned()))
                            .children(
                                wiki.and_then(|wiki| wiki.manufacturer.as_ref())
                                    .map(|value| div().child(value.clone())),
                            )
                            .when(!metadata.is_empty(), |view| view.child(muted(metadata)))
                            .children(wiki.and_then(|wiki| wiki.page.clone()).map(|url| {
                                Button::new("component-wiki-link")
                                    .small()
                                    .ghost()
                                    .label("Voir sur le Wiki Star Citizen")
                                    .on_click(move |_, _, cx| cx.open_url(url.as_str()))
                            })),
                    ),
            )
            .children(
                wiki.and_then(|wiki| wiki.description.as_ref())
                    .map(|description| div().child(description.clone())),
            )
    }

    fn statistics(&self, wiki: &WikiDetail, cx: &Context<Self>) -> Div {
        let statistics = &wiki.statistics;
        card()
            .child(heading("Statistiques"))
            .children(
                wiki.version
                    .as_ref()
                    .map(|version| muted(format!("Version du jeu · {version}"))),
            )
            .when(statistics.is_empty(), |view| {
                view.child(muted("Aucune statistique disponible sur le Wiki."))
            })
            .children(statistics.main.iter().map(stat_row))
            .when(!statistics.details.is_empty(), |view| {
                view.child(
                    Button::new("component-technical-stats")
                        .small()
                        .ghost()
                        .icon(if self.expanded {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .label("Détails techniques")
                        .toggled(self.expanded)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.expanded = !this.expanded;
                            cx.notify();
                        })),
                )
                .when(self.expanded, |view| {
                    view.children(statistics.details.iter().map(|group| {
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(muted(group.title).font_weight(FontWeight::SEMIBOLD))
                            .children(group.rows.iter().map(stat_row))
                    }))
                })
            })
    }
}

impl Render for Detail {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let wiki = match &self.wiki {
            WikiState::Ready(wiki) => Some(wiki.as_ref()),
            _ => None,
        };
        let content = match &self.wiki {
            WikiState::Loading => muted("Chargement de la fiche du Wiki…").into_any_element(),
            WikiState::Ready(wiki) => self.statistics(wiki, cx).into_any_element(),
            WikiState::Failed(error) => div()
                .flex()
                .flex_col()
                .items_start()
                .gap_2()
                .child(data_error("component-detail-error", error.clone()))
                .when(Uuid::parse_str(&self.component.item_uuid).is_ok(), |view| {
                    view.child(
                        Button::new("component-detail-retry")
                            .ghost()
                            .label("Réessayer")
                            .on_click(cx.listener(|this, _, _, cx| this.load(cx))),
                    )
                })
                .into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .gap_4()
            .pb_4()
            .child(self.header(wiki))
            .child(content)
    }
}

fn image_placeholder(label: &'static str) -> Div {
    div()
        .size(px(104.0))
        .flex()
        .items_center()
        .justify_center()
        .text_center()
        .px_2()
        .rounded_md()
        .border_1()
        .border_color(rgba(BORDER))
        .child(muted(label).text_sm())
}

fn stat_row(stat: &Stat) -> Div {
    let row = div()
        .flex()
        .w_full()
        .gap_3()
        .justify_between()
        .py_1()
        .child(muted(stat.label).flex_1().min_w_0())
        .child(div().text_right().child(stat.value.clone()));
    #[cfg(all(test, windows))]
    let row = desktop_tests::observe_statistic(stat.label, row);
    row
}

fn fetch(id: Uuid) -> Result<WikiDetail, String> {
    let client = wiki_client()?;
    let response: Value = get(&client, api_url(&format!("/api/items/{id}")))?;
    let item = &response["data"];
    WikiDetail::decode(item, id)
}

impl WikiDetail {
    fn decode(item: &Value, id: Uuid) -> Result<Self, String> {
        if item["uuid"]
            .as_str()
            .and_then(|value| Uuid::parse_str(value).ok())
            != Some(id)
        {
            return Err("Le Wiki n’a pas renvoyé la fiche du composant demandé.".into());
        }
        let mut seen = HashSet::new();
        let images = item["images"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|image| [&image["thumbnail_url"], &image["original_url"]])
            .filter_map(|value| value.as_str().and_then(image_url))
            .filter(|url| seen.insert(url.clone()))
            .take(4)
            .collect();
        Ok(Self {
            name: text(&item["name"]),
            manufacturer: text(&item["manufacturer"]["name"]),
            classification: text(&item["vehicle_weapon"]["type"])
                .or_else(|| text(&item["type_label"]))
                .or_else(|| text(&item["classification_label"])),
            size: item["size"]
                .as_u64()
                .and_then(|size| u32::try_from(size).ok()),
            grade: text(&item["grade"]),
            item_class: text(&item["class"]),
            description: description(&item["description"]),
            version: text(&item["version"]),
            page: item["web_url"].as_str().and_then(wiki_link),
            images,
            statistics: Statistics::from_item(item),
        })
    }
}

fn image_url(value: &str) -> Option<Url> {
    wiki_link(value).or_else(|| {
        let url = Url::parse(value).ok()?;
        (url.scheme() == "https"
            && url.port_or_known_default() == Some(443)
            && url.username().is_empty()
            && url.password().is_none()
            && url.host_str() == Some("cstone.space"))
        .then_some(url)
    })
}

fn text(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn description(value: &Value) -> Option<String> {
    let text = text(&value["fr_FR"])
        .or_else(|| text(&value["en_EN"]))
        .or_else(|| text(value))?;
    let normalized = text.replace("\r\n", "\n");
    if let Some((prefix, body)) = normalized.split_once("\n\n")
        && !body.trim().is_empty()
        && prefix.lines().all(|line| {
            line.split_once(':').is_some_and(|(key, _)| {
                let key = key.trim().to_lowercase();
                key.starts_with("type d")
                    || matches!(
                        key.as_str(),
                        "fabricant"
                            | "taille"
                            | "grade"
                            | "qualité"
                            | "note"
                            | "classe"
                            | "manufacturer"
                            | "size"
                            | "class"
                            | "item type"
                    )
            })
        })
    {
        return Some(body.trim().to_owned());
    }
    Some(normalized)
}

#[cfg(test)]
mod tests {
    use super::{ImageSpec, WikiDetail, fetch, image_cache};
    use serde_json::json;
    use uuid::Uuid;

    #[test]
    fn uses_exact_item_identity_and_keeps_details_without_an_image() {
        let id = Uuid::from_u128(1);
        let response = json!({
            "uuid": id, "name": "AllStop", "type_label": "Shield",
            "description": {"fr_FR":"Fabricant : Gorgon\nClasse : Militaire\n\nDescription française.","en_EN":"English description."},
            "images": [{"thumbnail_url":"https://invalid.example/photo.png"}],
            "shield": {"max_health":3168},
        });
        assert!(WikiDetail::decode(&response, Uuid::from_u128(2)).is_err());
        let detail = WikiDetail::decode(&response, id).unwrap();
        assert_eq!(
            detail.description.as_deref(),
            Some("Description française.")
        );
        assert!(detail.images.is_empty());
        assert_eq!(detail.statistics.main[0].value, "3\u{202f}168 PV");
    }

    #[test]
    #[ignore = "requires access to the public Star Citizen Wiki and its image providers"]
    fn loads_live_component_details_and_thumbnails() {
        for (uuid, expected) in [
            ("339bd641-8dfb-4bc1-b273-5ffc5f702fbb", "AllStop"),
            ("688aab9c-bc62-4774-be7d-065dee7e2187", "Regulus"),
            ("67b6c401-1017-4c39-93f6-8305c4c67f69", "AbsoluteZero"),
            ("fcfa0140-7d88-452f-aac4-668cd65c4053", "Aither"),
            (
                "02a7f68a-5bdd-4887-a256-20c985a65bda",
                "10-Series Greatsword Cannon",
            ),
            ("679d7f26-7539-4414-976d-0c809ba89933", "Jericho"),
        ] {
            let detail = fetch(uuid.parse().unwrap()).unwrap();
            assert_eq!(detail.name.as_deref(), Some(expected));
            assert!(!detail.statistics.main.is_empty(), "{expected}");
            assert!(
                detail
                    .images
                    .into_iter()
                    .find_map(|url| image_cache::load(url, ImageSpec::THUMBNAIL))
                    .is_some(),
                "{expected}"
            );
        }
    }
}
