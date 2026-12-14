use std::{collections::BTreeSet, io, path::PathBuf, sync::Arc};

use corpo_core::storage::{read_json, write_json};
use gpui_kit::{
    base::{Disableable, text::TextView},
    component::{
        Placement, WindowExt,
        button::{Button, ButtonVariants},
        checkbox::Checkbox,
        dialog::Dialog,
        input::{Input, InputEvent, InputState},
    },
    prelude::FluentBuilder,
    *,
};
use jiff::{Timestamp, tz::TimeZone};
use reqwest::Url;
use serde::{Deserialize, Serialize};

use crate::{
    dashboard::{data_error, muted},
    image_cache::{self, ImageSpec},
    news_api::{self, Article, Category, Media},
    theme::{BORDER, HEADING, Preferences, card, heading},
};

const TAG_COLUMN_WIDTH: f32 = 96.0;
const DATE_COLUMN_WIDTH: f32 = 112.0;

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct NewsSettings {
    hidden_categories: BTreeSet<String>,
}

impl NewsSettings {
    fn path() -> io::Result<PathBuf> {
        Ok(Preferences::directory()?.join("news-settings.json"))
    }

    fn shows(&self, category: Category) -> bool {
        !self.hidden_categories.contains(category.id())
    }

    fn set_visible(&mut self, category: Category, visible: bool) {
        if visible {
            self.hidden_categories.remove(category.id());
        } else {
            self.hidden_categories.insert(category.id().to_owned());
        }
    }
}

pub struct News {
    query: Entity<InputState>,
    settings: NewsSettings,
    settings_error: Option<String>,
    articles: Vec<Arc<Article>>,
    loading: bool,
    error: Option<String>,
    _query_subscription: Subscription,
}

impl News {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let settings = NewsSettings::path().and_then(|path| read_json::<NewsSettings>(&path));
        let settings_error = settings
            .as_ref()
            .err()
            .map(|error| format!("Impossible de lire les filtres News. {error}"));
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Rechercher un titre…"));
        let query_subscription = cx.subscribe(&query, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        Self {
            query,
            settings: settings.ok().flatten().unwrap_or_default(),
            settings_error,
            articles: Vec::new(),
            loading: false,
            error: None,
            _query_subscription: query_subscription,
        }
    }

    pub fn open(&mut self, cx: &mut Context<Self>) {
        self.refresh(cx);
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        self.loading = true;
        self.error = None;
        let task = cx.background_spawn(async { news_api::fetch() });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(articles) => this.articles = articles.into_iter().map(Arc::new).collect(),
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn category_filters(&self, cx: &Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_3()
            .children(Category::ALL.into_iter().map(|category| {
                Checkbox::new(category.id())
                    .label(category.label())
                    .checked(self.settings.shows(category))
                    .on_click(cx.listener(move |this, checked, _, cx| {
                        this.settings.set_visible(category, *checked);
                        this.settings_error = NewsSettings::path()
                            .and_then(|path| write_json(&path, &this.settings))
                            .err()
                            .map(|error| {
                                format!("Impossible d’enregistrer les filtres News. {error}")
                            });
                        cx.notify();
                    }))
            }))
    }
}

impl Render for News {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.query.read(cx).value().trim().to_lowercase();
        let visible: Vec<_> = self
            .articles
            .iter()
            .filter(|article| self.settings.shows(article.category))
            .filter(|article| query.is_empty() || article.title.to_lowercase().contains(&query))
            .collect();
        let empty = if Category::ALL
            .into_iter()
            .all(|category| !self.settings.shows(category))
        {
            "Aucune catégorie cochée."
        } else if self.articles.is_empty() && self.loading {
            "Chargement des actualités…"
        } else if self.articles.is_empty() && self.error.is_some() {
            "Actualités indisponibles."
        } else if !query.is_empty() {
            "Aucune actualité ne correspond à la recherche."
        } else {
            "Aucune actualité."
        };
        let now = Timestamp::now();
        let zone = TimeZone::system();

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_3()
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.query)
                                .w_full()
                                .accessibility_id("news.search"),
                        ),
                    )
                    .child(
                        Button::new("news-refresh")
                            .ghost()
                            .label(if self.loading {
                                "Chargement…"
                            } else {
                                "Rafraîchir"
                            })
                            .disabled(self.loading)
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    ),
            )
            .child(self.category_filters(cx))
            .children(
                self.settings_error
                    .iter()
                    .map(|error| data_error("news-settings-error", error.clone())),
            )
            .children(
                self.error
                    .iter()
                    .map(|error| data_error("news-error", error.clone())),
            )
            .child(
                card()
                    .flex_1()
                    .min_h_0()
                    .p_0()
                    .gap_0()
                    .overflow_hidden()
                    .child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap_3()
                            .border_b_1()
                            .border_color(rgba(BORDER))
                            .px_4()
                            .py_2()
                            .text_sm()
                            .child(muted("Tag").w(px(TAG_COLUMN_WIDTH)).flex_shrink_0())
                            .child(muted("Titre").flex_1().min_w_0())
                            .child(
                                muted("Publication")
                                    .w(px(DATE_COLUMN_WIDTH))
                                    .flex_shrink_0(),
                            ),
                    )
                    .child(
                        div()
                            .id("news-articles")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .when(visible.is_empty(), |list| list.child(muted(empty).p_3()))
                            .children(
                                visible
                                    .into_iter()
                                    .map(|article| article_row(article, now, &zone)),
                            ),
                    ),
            )
    }
}

fn category_tag(category: Category) -> Div {
    let color = match category {
        Category::ScMotd => 0x35c8ff,
        Category::EvoMotd => 0x2dd4bf,
        Category::PatchNews => 0xb69bff,
        Category::ScNews => 0x3ddc97,
        Category::ScLeaks => 0xff81b5,
    };
    div()
        .text_sm()
        .font_weight(FontWeight::SEMIBOLD)
        .px_2()
        .py_1()
        .rounded_md()
        .bg(rgba((color << 8) | 0x33))
        .text_color(rgb(color))
        .child(category.label())
}

fn article_row(article: &Arc<Article>, now: Timestamp, zone: &TimeZone) -> Div {
    let id = SharedString::from(format!(
        "news-article-{}-{}",
        article.category.label(),
        article.id
    ));
    let date = publication_label(article.published_at, now, zone);
    let accessible = format!(
        "{} · {} · {}",
        article.category.label(),
        article.title,
        date
    );
    let article = Arc::clone(article);

    div().border_b_1().border_color(rgba(BORDER)).px_2().child(
        Button::new(id)
            .ghost()
            .w_full()
            .h(px(42.0))
            .p_2()
            .accessibility_label(accessible)
            .child(
                div()
                    .flex()
                    .w_full()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .w(px(TAG_COLUMN_WIDTH))
                            .flex_shrink_0()
                            .child(category_tag(article.category)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(HEADING))
                            .child(article.title.clone()),
                    )
                    .child(
                        muted(date)
                            .w(px(DATE_COLUMN_WIDTH))
                            .flex_shrink_0()
                            .text_sm(),
                    ),
            )
            .on_click(move |_, window, cx| open_article(Arc::clone(&article), window, cx)),
    )
}

fn publication_label(published_at: Option<Timestamp>, now: Timestamp, zone: &TimeZone) -> String {
    let Some(published_at) = published_at else {
        return "—".into();
    };
    let days = now.duration_since(published_at).as_secs() / 86_400;
    match days {
        ..=0 => published_at
            .to_zoned_datetime(zone.clone())
            .strftime("%H:%M")
            .to_string(),
        1 => "1 day ago".into(),
        2..=6 => format!("{days} days ago"),
        7..=13 => "1 week ago".into(),
        _ => format!("{} weeks ago", days / 7),
    }
}

fn open_article(article: Arc<Article>, window: &mut Window, cx: &mut App) {
    let title = article.title.clone();
    let detail = cx.new(|cx| {
        #[cfg(windows)]
        if article
            .media
            .iter()
            .any(|media| matches!(media, Media::Video(_)))
            && let Some(parent) = RawParent::from_window(window)
        {
            let (send, commands) = async_channel::bounded(4);
            let builder = media_gallery_builder(&article.media, send);
            cx.spawn_in(window, async move |detail: WeakEntity<NewsDetail>, cx| {
                let built = builder.build_as_child_async(&parent).await;
                let attached = cx.update(|window, cx| {
                    detail.update(cx, |detail, cx| match built {
                        Ok(raw_webview) => {
                            let gallery =
                                cx.new(|cx| gpui_webview::WebView::new(raw_webview, window, cx));
                            detail.media = vec![MediaView::Gallery(gallery)];
                            cx.notify();
                            true
                        }
                        Err(_) => {
                            detail.load_static_media(cx);
                            cx.notify();
                            false
                        }
                    })
                });
                if !matches!(attached, Ok(Ok(true))) {
                    return;
                }
                while let Ok(command) = commands.recv().await {
                    let updated = cx.update(|window, cx| {
                        detail.update(cx, |detail, cx| {
                            detail.handle_gallery_command(command, window, cx);
                        })
                    });
                    if !matches!(updated, Ok(Ok(()))) {
                        break;
                    }
                }
            })
            .detach();
            return NewsDetail {
                article,
                media: vec![MediaView::GalleryLoading],
                gallery_expansion: None,
            };
        }
        let mut detail = NewsDetail {
            article,
            media: Vec::new(),
            #[cfg(windows)]
            gallery_expansion: None,
        };
        detail.load_static_media(cx);
        detail
    });
    cx.observe_release(&detail, |detail, cx| {
        let mut images = Vec::new();
        for item in detail.media.drain(..) {
            match item {
                MediaView::Image(image) => images.push(image),
                #[cfg(windows)]
                MediaView::Gallery(gallery) => {
                    gallery.update(cx, |gallery, _| gallery.hide());
                }
                _ => {}
            }
        }
        image_cache::release_images(images, cx);
    })
    .detach();
    window.open_sheet_at(Placement::Right, cx, move |sheet, _, _| {
        #[cfg(windows)]
        let sheet = {
            let detail = detail.downgrade();
            sheet.on_close(move |_, window, cx| {
                let _ = detail.update(cx, |detail, cx| {
                    if detail.restore_gallery(window, cx) {
                        window.close_dialog(cx);
                    }
                    if let [MediaView::Gallery(gallery)] = detail.media.as_slice() {
                        gallery.update(cx, |gallery, _| gallery.hide());
                        detail.media.clear();
                    }
                });
            })
        };
        sheet
            .size(px(530.0))
            .title(heading(title.clone()).min_w_0())
            .child(detail.clone())
    });
}

struct NewsDetail {
    article: Arc<Article>,
    media: Vec<MediaView>,
    #[cfg(windows)]
    gallery_expansion: Option<GalleryExpansion>,
}

impl NewsDetail {
    fn load_static_media(&mut self, cx: &mut Context<Self>) {
        self.media = self
            .article
            .media
            .iter()
            .enumerate()
            .map(|(index, media)| match media {
                Media::Image(url) => {
                    let url = url.clone();
                    let task = cx.background_spawn(async move {
                        image_cache::load(url, ImageSpec::NEWS_MEDIA)
                    });
                    cx.spawn(async move |view: WeakEntity<NewsDetail>, cx| {
                        let image = task.await;
                        let _ = view.update(cx, |this, cx| {
                            if let Some(slot) = this.media.get_mut(index) {
                                *slot = image
                                    .map(MediaView::Image)
                                    .unwrap_or(MediaView::ImageUnavailable);
                            }
                            image_cache::flush_gpu_drops(cx);
                            cx.notify();
                        });
                    })
                    .detach();
                    MediaView::ImageLoading
                }
                Media::Video(url) => MediaView::VideoLink(url.clone()),
            })
            .collect();
    }
}

#[cfg(windows)]
struct GalleryExpansion {
    restore_window: bool,
}

#[cfg(windows)]
enum GalleryCommand {
    Image,
    Video,
    Close,
}

enum MediaView {
    ImageLoading,
    ImageUnavailable,
    Image(Arc<RenderImage>),
    VideoLink(Url),
    #[cfg(windows)]
    GalleryLoading,
    #[cfg(windows)]
    Gallery(Entity<gpui_webview::WebView>),
}

impl MediaView {
    fn render(&self, index: usize, _gallery_expanded: bool) -> AnyElement {
        match self {
            Self::ImageLoading => muted("Chargement de l’image…").into_any_element(),
            Self::ImageUnavailable => muted("Image indisponible.").into_any_element(),
            Self::Image(image) => {
                let preview = image.clone();
                Button::new(("news-enlarge-image", index))
                    .ghost()
                    .w_full()
                    .h(px(300.0))
                    .p_0()
                    .accessibility_label("Agrandir l’image")
                    .child(
                        img(image.clone())
                            .size_full()
                            .object_fit(ObjectFit::Contain),
                    )
                    .on_click(move |_, window, cx| open_image(preview.clone(), window, cx))
                    .into_any_element()
            }
            Self::VideoLink(url) => {
                let url = url.clone();
                div()
                    .flex()
                    .child(
                        Button::new(("news-open-video", index))
                            .ghost()
                            .label("Ouvrir la vidéo dans le navigateur")
                            .on_click(move |_, _, cx| cx.open_url(url.as_str())),
                    )
                    .into_any_element()
            }
            #[cfg(windows)]
            Self::GalleryLoading => muted("Chargement du lecteur vidéo…").into_any_element(),
            #[cfg(windows)]
            Self::Gallery(gallery) => div()
                .w_full()
                .h(px(360.0))
                .overflow_hidden()
                .when(!_gallery_expanded, |row| row.child(gallery.clone()))
                .into_any_element(),
        }
    }
}

impl Render for NewsDetail {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let article = &self.article;
        #[cfg(windows)]
        let gallery_expanded = self.gallery_expansion.is_some();
        #[cfg(not(windows))]
        let gallery_expanded = false;
        let date = article.published_at.map_or_else(
            || "—".into(),
            |date| {
                date.to_zoned_datetime(TimeZone::system())
                    .strftime("%d/%m/%Y · %H:%M")
                    .to_string()
            },
        );
        div()
            .flex()
            .flex_col()
            .gap_3()
            .pb_4()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(category_tag(article.category))
                    .child(muted(date)),
            )
            .when_some(article.url.clone(), |page, url| {
                page.child(
                    div().flex().child(
                        Button::new("news-open-source")
                            .primary()
                            .label("Ouvrir la source")
                            .on_click(move |_, _, cx| cx.open_url(url.as_str())),
                    ),
                )
            })
            .when_some(article.body.as_ref(), |page, body| {
                page.child(
                    TextView::markdown("news-body", SharedString::from(body.clone()))
                        .markdown_raw_html(false)
                        .image_source(|_| ImageSource::Custom(Arc::new(|_, _| None)))
                        .link(|link, _| {
                            news_api::https_url(link.url.as_ref()).map(|_| link.clone())
                        }),
                )
            })
            .children(
                self.media
                    .iter()
                    .enumerate()
                    .map(|(index, media)| media.render(index, gallery_expanded)),
            )
    }
}

fn media_dialog(dialog: Dialog, window: &Window) -> Dialog {
    dialog
        .centered()
        .width(window.viewport_size().width - px(36.0))
        .pt(px(40.0))
        .pb(px(10.0))
        .px_3()
        .bg(rgb(0x04070f))
}

fn media_height(window: &Window) -> Pixels {
    (window.viewport_size().height - px(116.0)).max(px(80.0))
}

struct LightboxImage(Option<Arc<RenderImage>>);

impl Render for LightboxImage {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .w_full()
            .h(media_height(window))
            .when_some(self.0.clone(), |view, image| {
                view.child(img(image).size_full().object_fit(ObjectFit::Contain))
            })
    }
}

fn open_image(image: Arc<RenderImage>, window: &mut Window, cx: &mut App) {
    let preview = cx.new(|_| LightboxImage(Some(image)));
    cx.observe_release(&preview, |preview, cx| {
        if let Some(image) = preview.0.take() {
            image_cache::release_images([image], cx);
        }
    })
    .detach();
    window.open_dialog(cx, move |dialog, window, _| {
        media_dialog(dialog, window).child(preview.clone())
    });
}

#[cfg(windows)]
impl NewsDetail {
    fn handle_gallery_command(
        &mut self,
        command: GalleryCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(command, GalleryCommand::Close) {
            if self.restore_gallery(window, cx) {
                window.close_dialog(cx);
            }
            return;
        }
        let [MediaView::Gallery(gallery)] = self.media.as_slice() else {
            return;
        };
        if self.gallery_expansion.is_some() {
            return;
        }
        let gallery = gallery.downgrade();
        let restore_window = matches!(command, GalleryCommand::Video) && !window.is_fullscreen();
        self.gallery_expansion = Some(GalleryExpansion { restore_window });
        if restore_window {
            window.toggle_fullscreen();
        }
        let detail = cx.weak_entity();
        window.open_dialog(cx, move |dialog, window, cx| {
            let expanded = detail
                .upgrade()
                .is_some_and(|detail| detail.read(cx).gallery_expansion.is_some())
                .then(|| gallery.upgrade())
                .flatten();
            let detail = detail.clone();
            media_dialog(dialog, window)
                .overlay_closable(false)
                .on_close(move |_, window, cx| {
                    let _ = detail.update(cx, |detail, cx| detail.restore_gallery(window, cx));
                })
                .when_some(expanded, |dialog, gallery| {
                    dialog.child(
                        div()
                            .w_full()
                            .h(media_height(window))
                            .overflow_hidden()
                            .child(gallery),
                    )
                })
        });
        cx.notify();
    }

    fn restore_gallery(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(expansion) = self.gallery_expansion.take() else {
            return false;
        };
        if let [MediaView::Gallery(gallery)] = self.media.as_slice() {
            let _ = gallery
                .read(cx)
                .evaluate_script("window.restoreNewsGallery()");
        }
        if expansion.restore_window && window.is_fullscreen() {
            window.toggle_fullscreen();
        }
        cx.notify();
        true
    }
}

#[cfg(windows)]
struct RawParent(raw_window_handle::RawWindowHandle);

#[cfg(windows)]
impl RawParent {
    fn from_window(window: &Window) -> Option<Self> {
        use raw_window_handle::HasWindowHandle;
        HasWindowHandle::window_handle(window)
            .ok()
            .map(|handle| Self(handle.as_raw()))
    }
}

#[cfg(windows)]
impl raw_window_handle::HasWindowHandle for RawParent {
    fn window_handle(
        &self,
    ) -> std::result::Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError>
    {
        // SAFETY: `RawParent` is only awaited on the UI thread while the GPUI window lives.
        Ok(unsafe { raw_window_handle::WindowHandle::borrow_raw(self.0) })
    }
}

#[cfg(windows)]
fn media_gallery_builder(
    media: &[Media],
    commands: async_channel::Sender<GalleryCommand>,
) -> wry::WebViewBuilder<'static> {
    use wry::{WebViewBuilderExtWindows, http::Response};

    const GALLERY_URL: &str = "https://corpo-news.gallery.localhost/";
    let mut attachments = String::new();
    for attachment in media {
        let url = match attachment {
            Media::Image(url) | Media::Video(url) => url,
        };
        let src = url.as_str().replace('&', "&amp;").replace('"', "&quot;");
        match attachment {
            Media::Image(_) => attachments.push_str(&format!(
                r#"<div class="attachment"><button class="image" aria-label="Agrandir l’image"><img alt="Image jointe" src="{src}"></button></div>"#,
            )),
            Media::Video(_) => attachments.push_str(&format!(
                r#"<div class="attachment"><video controls playsinline preload="metadata" src="{src}"></video></div>"#,
            )),
        }
    }
    let page = include_str!("news_media.html").replace("<!-- attachments -->", &attachments);
    wry::WebViewBuilder::new()
        .with_https_scheme(true)
        .with_custom_protocol("corpo-news".into(), move |_, _| {
            Response::builder()
                .header("Content-Type", "text/html; charset=utf-8")
                .body(page.clone().into_bytes().into())
                .expect("static media response headers are valid")
        })
        .with_url("corpo-news://gallery.localhost/")
        .with_incognito(true)
        .with_autoplay(false)
        .with_background_color((0, 0, 0, 255))
        .with_navigation_handler(|address| address == GALLERY_URL)
        .with_ipc_handler(move |request| {
            if request.uri() != GALLERY_URL {
                return;
            }
            let command = match request.body().as_str() {
                "image" => GalleryCommand::Image,
                "video" => GalleryCommand::Video,
                "close" => GalleryCommand::Close,
                _ => return,
            };
            let _ = commands.try_send(command);
        })
        .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
}

#[cfg(test)]
mod tests {
    use super::{
        Category, NewsSettings, TimeZone, Timestamp, publication_label, read_json, write_json,
    };

    #[test]
    fn category_visibility_defaults_to_all_and_persists_independent_changes() -> std::io::Result<()>
    {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("news-settings.json");
        let mut settings = read_json::<NewsSettings>(&path)?.unwrap_or_default();
        assert!(
            Category::ALL
                .into_iter()
                .all(|category| settings.shows(category))
        );

        settings.set_visible(Category::ScLeaks, false);
        settings.set_visible(Category::EvoMotd, false);
        write_json(&path, &settings)?;

        let mut reopened = read_json::<NewsSettings>(&path)?.unwrap();
        assert!(!reopened.shows(Category::ScLeaks));
        assert!(!reopened.shows(Category::EvoMotd));
        assert!(reopened.shows(Category::ScNews));

        reopened.set_visible(Category::EvoMotd, true);
        write_json(&path, &reopened)?;
        let reopened = read_json::<NewsSettings>(&path)?.unwrap();
        assert!(reopened.shows(Category::EvoMotd));
        assert!(!reopened.shows(Category::ScLeaks));
        Ok(())
    }

    #[test]
    fn publication_labels_use_local_time_and_whole_days_or_weeks() {
        let now: Timestamp = "2026-12-15T12:00:00Z".parse().unwrap();
        let zone = TimeZone::get("Europe/Paris").unwrap();
        let label = |date: &str| publication_label(Some(date.parse().unwrap()), now, &zone);

        assert_eq!(label("2026-12-15T08:30:00Z"), "09:30");
        assert_eq!(label("2026-12-14T12:00:00.001Z"), "13:00");
        assert_eq!(label("2026-12-14T12:00:00Z"), "1 day ago");
        assert_eq!(label("2026-12-13T12:00:00Z"), "2 days ago");
        assert_eq!(label("2026-12-08T12:00:00.001Z"), "6 days ago");
        assert_eq!(label("2026-12-08T12:00:00Z"), "1 week ago");
        assert_eq!(label("2026-12-01T12:00:00Z"), "2 weeks ago");
        assert_eq!(publication_label(None, now, &zone), "—");
    }
}
