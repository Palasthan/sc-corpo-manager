use gpui_kit::{
    base::Disableable,
    component::{
        Placement, WindowExt,
        button::{Button, ButtonVariants},
        input::{Input, InputEvent, InputState},
        menu::{DropdownMenu, PopupMenuItem},
    },
    prelude::FluentBuilder,
    *,
};

use crate::{
    dashboard::{data_error, muted},
    news_api::{self, Article, ArticleDetail, NewsPage},
    theme::{BORDER, HEADING, card, heading},
};

pub struct News {
    query: Entity<InputState>,
    channel: Option<String>,
    channels: Vec<String>,
    channel_loading: bool,
    channel_error: Option<String>,
    page: Option<NewsPage>,
    pending_page: usize,
    generation: u64,
    loading: bool,
    error: Option<String>,
    _query_subscription: Subscription,
}

impl News {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Rechercher un titre…"));
        let query_subscription = cx.subscribe(&query, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        Self {
            query,
            channel: None,
            channels: Vec::new(),
            channel_loading: false,
            channel_error: None,
            page: None,
            pending_page: 1,
            generation: 0,
            loading: false,
            error: None,
            _query_subscription: query_subscription,
        }
    }

    pub fn open(&mut self, cx: &mut Context<Self>) {
        self.load_channels(cx);
        self.load_page(1, cx);
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.channels.is_empty() {
            self.load_channels(cx);
        }
        self.load_page(self.pending_page, cx);
    }

    fn load_channels(&mut self, cx: &mut Context<Self>) {
        if self.channel_loading {
            return;
        }
        self.channel_loading = true;
        self.channel_error = None;
        let task = cx.background_spawn(async { news_api::channels() });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                this.channel_loading = false;
                match result {
                    Ok(channels) => this.channels = channels,
                    Err(error) => this.channel_error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn set_channel(&mut self, channel: Option<String>, cx: &mut Context<Self>) {
        if self.channel == channel {
            return;
        }
        self.channel = channel;
        self.page = None;
        self.load_page(1, cx);
    }

    fn load_page(&mut self, number: usize, cx: &mut Context<Self>) {
        self.generation += 1;
        self.pending_page = number;
        self.loading = true;
        self.error = None;
        let generation = self.generation;
        let channel = self.channel.clone();
        let task = cx.background_spawn(async move { news_api::list(number, channel.as_deref()) });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(page) => {
                        this.pending_page = page.number;
                        this.page = Some(page);
                    }
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn channel_menu(&self, cx: &Context<Self>) -> impl IntoElement {
        let view = cx.weak_entity();
        let current = self.channel.clone();
        let choices: Vec<_> = std::iter::once(None)
            .chain(self.channels.iter().cloned().map(Some))
            .collect();
        Button::new("news-channel")
            .ghost()
            .dropdown_caret(true)
            .label(current.as_deref().unwrap_or("Tous les canaux").to_owned())
            .accessibility_label(format!(
                "Canal · {}",
                current.as_deref().unwrap_or("Tous les canaux")
            ))
            .disabled(self.channels.is_empty())
            .dropdown_menu(move |mut menu, _, _| {
                for choice in &choices {
                    let view = view.clone();
                    let checked = *choice == current;
                    let label = choice.as_deref().unwrap_or("Tous les canaux").to_owned();
                    let choice = choice.clone();
                    menu = menu.item(PopupMenuItem::new(label).checked(checked).on_click(
                        move |_, _, cx| {
                            let _ =
                                view.update(cx, |this, cx| this.set_channel(choice.clone(), cx));
                        },
                    ));
                }
                menu
            })
    }
}

impl Render for News {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.query.read(cx).value().trim().to_lowercase();
        let page = self.page.as_ref();
        let visible: Vec<_> = page
            .into_iter()
            .flat_map(|page| &page.articles)
            .filter(|article| article.matches(&query))
            .collect();
        let number = page.map_or(1, |page| page.number);
        let pagination = page.map_or_else(
            || format!("Page {}", self.pending_page),
            |page| {
                format!(
                    "Page {} — {} comm-links au total",
                    page.number,
                    french_count(page.total)
                )
            },
        );
        let empty = if self.loading {
            "Chargement des actualités…"
        } else if self.error.is_some() {
            "Actualités indisponibles."
        } else if !query.is_empty() {
            "Aucune actualité ne correspond à la recherche sur cette page."
        } else {
            "Aucune actualité."
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_3()
            .child(muted(
                "Comm-links et annonces officielles Star Citizen (via star-citizen.wiki).",
            ))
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
                    .child(self.channel_menu(cx))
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
            .children(
                self.error
                    .iter()
                    .map(|error| data_error("news-error", error.clone())),
            )
            .children(
                self.channel_error
                    .iter()
                    .map(|error| muted(format!("Canaux indisponibles · {error}"))),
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
                            .id("news-articles")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .when(visible.is_empty(), |list| list.child(muted(empty).p_3()))
                            .children(visible.into_iter().map(article_row)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("news-prev")
                            .ghost()
                            .label("‹ Précédent")
                            .disabled(self.loading || number <= 1)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.load_page(number.saturating_sub(1).max(1), cx)
                            })),
                    )
                    .child(muted(pagination))
                    .child(
                        Button::new("news-next")
                            .ghost()
                            .label("Suivant ›")
                            .disabled(self.loading || !page.is_some_and(|page| page.has_next))
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.load_page(number + 1, cx)),
                            ),
                    ),
            )
    }
}

fn article_row(article: &Article) -> Div {
    let id = article.id;
    let title = article.title.clone();
    let accessible = format!("Lire · {}", article.title);
    div().border_b_1().border_color(rgba(BORDER)).px_2().child(
        Button::new(("news-article", id))
            .ghost()
            .w_full()
            .min_h(px(42.0))
            .h_auto()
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
                            .flex_shrink_0()
                            .text_sm()
                            .px_2()
                            .py_1()
                            .rounded_full()
                            .bg(rgba(0x35c8ff22))
                            .text_color(rgb(0x35c8ff))
                            .child(article.channel().to_owned()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(rgb(HEADING))
                            .child(title.clone()),
                    )
                    .child(muted(article.date().to_owned()).flex_shrink_0().text_sm()),
            )
            .on_click(move |_, window, cx| open_article(id, &title, window, cx)),
    )
}

fn open_article(id: u64, title: &str, window: &mut Window, cx: &mut App) {
    let detail = cx.new(|cx| {
        let task = cx.background_spawn(async move { news_api::detail(id) });
        cx.spawn(async move |view: WeakEntity<NewsDetail>, cx| {
            let outcome = task.await;
            let _ = view.update(cx, |this, cx| {
                this.result = Some(outcome);
                cx.notify();
            });
        })
        .detach();
        NewsDetail { result: None }
    });
    let title = title.to_owned();
    window.open_sheet_at(Placement::Right, cx, move |sheet, _, _| {
        sheet
            .size(px(530.0))
            .title(heading(title.clone()))
            .child(detail.clone())
    });
}

struct NewsDetail {
    result: Option<Result<ArticleDetail, String>>,
}

impl Render for NewsDetail {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        match &self.result {
            None => muted("Chargement du texte…").into_any_element(),
            Some(Err(error)) => data_error("news-detail-error", error.clone()).into_any_element(),
            Some(Ok(detail)) => {
                let article = &detail.article;
                let text = detail.text();
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(muted(format!(
                        "{} · {} · {}",
                        article.channel(),
                        detail.category.as_deref().unwrap_or("—"),
                        article.date()
                    )))
                    .when(text.trim().is_empty(), |page| {
                        page.child(muted("Texte indisponible."))
                    })
                    .children(
                        text.lines()
                            .filter(|line| !line.trim().is_empty())
                            .map(|line| div().child(line.to_owned())),
                    )
                    .when_some(detail.rsi_url(), |page, url| {
                        page.child(
                            Button::new("news-open-rsi")
                                .primary()
                                .label("Ouvrir sur RSI")
                                .on_click(move |_, _, cx| cx.open_url(url.as_str())),
                        )
                    })
                    .into_any_element()
            }
        }
    }
}

fn french_count(count: usize) -> String {
    let digits = count.to_string();
    let mut formatted = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            formatted.push('\u{202f}');
        }
        formatted.push(digit);
    }
    formatted
}
