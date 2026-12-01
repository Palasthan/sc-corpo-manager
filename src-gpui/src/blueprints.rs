use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    sync::Arc,
};

use crate::table_sort::{self, Key, Table};
use crate::{
    backend::{ApiError, Authenticated, SharedBlueprint},
    blueprint_detail,
    blueprint_import::{BlueprintImport, Imported},
    blueprint_wiki,
    blueprint_wishlist::Wishlist,
    connection::Connection,
    dashboard::{data_error, muted},
    theme::{BORDER, HEADING, MUTED, TEXT, card, heading},
};
use gpui_kit::{
    base::Disableable,
    component::{
        IndexPath,
        button::{Button, ButtonVariants},
        checkbox::Checkbox,
        input::{Input, InputEvent, InputState},
        select::{Select, SelectEvent, SelectState},
    },
    prelude::FluentBuilder,
    *,
};

const ALL_CATEGORIES: &str = "Toutes les catégories";

struct Recipe {
    categorie: String,
    recette: String,
    nb: String,
    detenteurs: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Corporation,
    Wiki,
    Wishlist,
    Import,
}

struct WikiCatalog {
    rows: Vec<blueprint_wiki::Entry>,
    total: Option<usize>,
    next_page: Option<usize>,
    loading: bool,
    error: Option<String>,
    only_owned: bool,
    filtered: Rc<[usize]>,
    scroll: UniformListScrollHandle,
}

impl WikiCatalog {
    fn new() -> Self {
        Self {
            rows: Vec::new(),
            total: None,
            next_page: Some(1),
            loading: false,
            error: None,
            only_owned: false,
            filtered: Rc::from([]),
            scroll: UniformListScrollHandle::new(),
        }
    }

    fn begin_page(&mut self) -> Option<usize> {
        let page = self.next_page.filter(|_| !self.loading)?;
        self.loading = true;
        self.error = None;
        Some(page)
    }

    fn finish_page(&mut self, page: usize, result: Result<blueprint_wiki::Page, String>) {
        self.loading = false;
        match result {
            Ok(result) => {
                self.rows.extend(result.rows);
                self.total = result.total.or(self.total);
                self.next_page = result.has_next.then(|| page + 1);
            }
            Err(error) => self.error = Some(error),
        }
    }

    fn should_search_more(&self, searching: bool) -> bool {
        searching && self.next_page.is_some() && self.error.is_none() && !self.loading
    }

    fn empty_status(&self, searching: bool) -> &'static str {
        if searching && self.error.is_some() {
            "Recherche interrompue."
        } else if searching && self.next_page.is_some() {
            "Recherche dans le catalogue Wiki…"
        } else if self.loading {
            "Chargement du catalogue Wiki…"
        } else if self.error.is_some() {
            "Catalogue Wiki indisponible."
        } else if self.next_page.is_some() {
            "Aucun résultat dans les pages chargées."
        } else {
            "Aucun résultat."
        }
    }

    fn matches(
        &self,
        query: &str,
        holders_by_name: &BTreeMap<String, String>,
    ) -> Vec<(bool, String, usize)> {
        let query = query.trim().to_lowercase();
        self.rows
            .iter()
            .enumerate()
            .filter_map(|(index, row)| {
                let owned = holders_by_name.contains_key(&blueprint_wiki::normalized(&row.name));
                let name = row.name.to_lowercase();
                let category = row.category.as_deref().unwrap_or_default().to_lowercase();
                let matches = (!self.only_owned || owned)
                    && (name.contains(&query) || category.contains(&query));
                matches.then_some((!owned, name, index))
            })
            .collect()
    }
}

pub struct Catalog {
    api: Arc<Authenticated>,
    account: WeakEntity<Connection>,
    import: Entity<BlueprintImport>,
    tab: Tab,
    loading: bool,
    loaded: bool,
    refresh_pending: bool,
    error: Option<String>,
    rows: Vec<Recipe>,
    category_count: usize,
    possessions: u32,
    filtered: Rc<[usize]>,
    query: Entity<InputState>,
    categories: Entity<SelectState<Vec<SharedString>>>,
    scroll: UniformListScrollHandle,
    holders_by_name: BTreeMap<String, String>,
    wiki: WikiCatalog,
    wiki_query: Entity<InputState>,
    wishlist: Entity<Wishlist>,
    _subscriptions: [Subscription; 5],
}

impl Catalog {
    pub fn new(
        api: Arc<Authenticated>,
        account: WeakEntity<Connection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let categories = cx.new(|cx| {
            SelectState::new(
                vec![ALL_CATEGORIES.into()],
                Some(IndexPath::new(0)),
                window,
                cx,
            )
        });
        let query = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Rechercher une recette ou un détenteur…")
        });
        let search_subscription = cx.subscribe(&query, |this, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.filter(cx);
            }
        });
        let select_subscription = cx.subscribe(&categories, |this, _, event, cx| {
            let SelectEvent::Confirm(_) = event;
            this.filter(cx);
        });
        let wiki_query =
            cx.new(|cx| InputState::new(window, cx).placeholder("Rechercher un blueprint…"));
        let wiki_search_subscription = cx.subscribe(&wiki_query, |this, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.filter_wiki(cx);
                this.continue_wiki_search(cx);
            }
        });
        let import = cx.new(|cx| BlueprintImport::new(api.clone(), account.clone(), window, cx));
        let import_subscription =
            cx.subscribe_in(&import, window, |this, _, _: &Imported, window, cx| {
                this.load(true, window, cx);
            });
        let catalog = cx.weak_entity();
        let wishlist = cx.new(|_| Wishlist::new(api.clone(), account.clone(), catalog));
        let wishlist_subscription = cx.observe(&wishlist, |_, _, cx| cx.notify());
        Self {
            api,
            account,
            import,
            tab: Tab::Corporation,
            loading: false,
            loaded: false,
            refresh_pending: false,
            error: None,
            filtered: Rc::from([]),
            rows: Vec::new(),
            category_count: 0,
            possessions: 0,
            query,
            categories,
            scroll: UniformListScrollHandle::new(),
            holders_by_name: BTreeMap::new(),
            wiki: WikiCatalog::new(),
            wiki_query,
            wishlist,
            _subscriptions: [
                search_subscription,
                select_subscription,
                wiki_search_subscription,
                import_subscription,
                wishlist_subscription,
            ],
        }
    }

    pub(super) fn recipes_for<'a>(&'a self, handle: &str) -> Option<Vec<(&'a str, &'a str)>> {
        self.loaded.then(|| {
            let handle = handle.trim().to_lowercase();
            self.rows
                .iter()
                .filter_map(|recipe| {
                    recipe
                        .detenteurs
                        .split(',')
                        .any(|holder| holder.trim().to_lowercase() == handle)
                        .then_some((recipe.recette.as_str(), recipe.categorie.as_str()))
                })
                .collect()
        })
    }

    pub(super) fn is_loading(&self) -> bool {
        self.loading
    }

    pub(super) fn load_error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub(super) fn holders_for(&self, name: &str) -> &str {
        self.holders_by_name
            .get(&blueprint_wiki::normalized(name))
            .map_or("", String::as_str)
    }

    pub fn load(&mut self, refresh: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.loading {
            self.refresh_pending |= refresh;
            return;
        }
        if self.loaded && !refresh {
            return;
        }
        self.loading = true;
        self.error = None;
        let api = self.api.clone();
        let request = cx.background_spawn(async move { api.blueprints() });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = cx.update(|window, cx| {
                let _ = view.update(cx, |this, cx| {
                    this.loading = false;
                    match result {
                        Ok(rows) => this.replace_rows(rows, window, cx),
                        Err(ApiError::InvalidToken) => {
                            let _ = this
                                .account
                                .update(cx, |account, cx| account.reject_token(&this.api, cx));
                            return;
                        }
                        Err(error) => this.error = Some(error.message()),
                    }
                    if std::mem::take(&mut this.refresh_pending) {
                        this.load(true, window, cx);
                    }
                    cx.notify();
                });
            });
        })
        .detach();
        cx.notify();
    }

    fn replace_rows(
        &mut self,
        rows: Vec<SharedBlueprint>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.rows = rows
            .into_iter()
            .map(|row| Recipe {
                categorie: if row.category.is_empty() {
                    "Non classée".into()
                } else {
                    row.category
                },
                recette: row.name,
                nb: row.count,
                detenteurs: row.holders,
            })
            .collect();
        self.holders_by_name = self
            .rows
            .iter()
            .map(|row| {
                (
                    blueprint_wiki::normalized(&row.recette),
                    row.detenteurs.clone(),
                )
            })
            .collect();
        self.possessions = self
            .rows
            .iter()
            .filter_map(|row| row.nb.parse::<u32>().ok())
            .sum();
        let unique_categories: BTreeSet<_> = self.rows.iter().map(|row| &row.categorie).collect();
        self.category_count = unique_categories.len();
        let categories = std::iter::once(SharedString::from(ALL_CATEGORIES))
            .chain(
                unique_categories
                    .into_iter()
                    .map(|category| SharedString::from(category.clone())),
            )
            .collect();
        self.categories.update(cx, |select, cx| {
            select.set_items(categories, window, cx);
            if select.selected_value().is_none() {
                select.set_selected_index(Some(IndexPath::new(0)), window, cx);
            }
        });
        self.loaded = true;
        self.filter(cx);
        self.filter_wiki(cx);
    }

    fn filter(&mut self, cx: &mut Context<Self>) {
        let query = self.query.read(cx).value().trim().to_lowercase();
        let category = self
            .categories
            .read(cx)
            .selected_value()
            .map(|value| value.as_ref());
        let category = category.filter(|value| *value != ALL_CATEGORIES);
        let mut filtered: Vec<_> = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(index, row)| {
                let matches_category = category.is_none_or(|value| value == row.categorie);
                let matches_query = row.recette.to_lowercase().contains(&query)
                    || row.detenteurs.to_lowercase().contains(&query);
                (matches_category && matches_query).then_some(index)
            })
            .collect();
        table_sort::sort(
            cx,
            Table::CorpoBlueprints,
            &mut filtered,
            |&index, column| {
                let row = &self.rows[index];
                match column {
                    0 => Key::text(row.categorie.as_str()),
                    1 => Key::text(row.recette.as_str()),
                    2 => row
                        .nb
                        .trim()
                        .parse::<u64>()
                        .map_or(Key::Missing, Key::integer),
                    3 => Key::text(row.detenteurs.as_str()),
                    _ => unreachable!(),
                }
            },
        );
        self.filtered = filtered.into();
        if !self.filtered.is_empty() {
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        cx.notify();
    }

    fn select_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        let changed = self.tab != tab;
        self.tab = tab;
        if tab == Tab::Wiki {
            self.load_wiki_first_page(cx);
        }
        if matches!(tab, Tab::Wiki | Tab::Wishlist) {
            self.wishlist.update(cx, |wishlist, cx| {
                wishlist.load(changed && tab == Tab::Wishlist, cx)
            });
        }
        cx.notify();
    }

    pub(super) fn load_wiki_first_page(&mut self, cx: &mut Context<Self>) {
        if self.wiki.next_page == Some(1) {
            self.load_wiki(cx);
        }
    }

    fn load_wiki(&mut self, cx: &mut Context<Self>) {
        let Some(page) = self.wiki.begin_page() else {
            return;
        };
        let request = cx.background_spawn(async move { blueprint_wiki::page(page) });
        cx.spawn(async move |view, cx| {
            let result = request.await;
            let _ = view.update(cx, |this, cx| {
                let succeeded = result.is_ok();
                this.wiki.finish_page(page, result);
                if succeeded {
                    this.update_wiki_filter(false, cx);
                    this.continue_wiki_search(cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn continue_wiki_search(&mut self, cx: &mut Context<Self>) {
        let searching = !self.wiki_query.read(cx).value().trim().is_empty();
        if self.wiki.should_search_more(searching) {
            self.load_wiki(cx);
        }
    }

    fn filter_wiki(&mut self, cx: &mut Context<Self>) {
        self.update_wiki_filter(true, cx);
        cx.notify();
    }

    fn update_wiki_filter(&mut self, reset_scroll: bool, cx: &mut Context<Self>) {
        let query = self.wiki_query.read(cx).value();
        let mut matches = self.wiki.matches(&query, &self.holders_by_name);
        matches.sort_unstable();
        let mut filtered: Vec<_> = matches.into_iter().map(|(_, _, index)| index).collect();
        table_sort::sort(
            cx,
            Table::WikiBlueprints,
            &mut filtered,
            |&index, column| {
                let row = &self.wiki.rows[index];
                match column {
                    0 => Key::text(row.name.as_str()),
                    1 => Key::text(row.category.as_deref().unwrap_or_default()),
                    2 => Key::duration(row.craft_time.as_deref()),
                    3 => Key::integer(row.ingredient_count as i128),
                    4 => Key::text(
                        self.holders_by_name
                            .get(&blueprint_wiki::normalized(&row.name))
                            .map_or("", String::as_str),
                    ),
                    _ => unreachable!(),
                }
            },
        );
        if !filtered.is_empty() && (reset_scroll || self.wiki.filtered.is_empty()) {
            self.wiki.scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        self.wiki.filtered = filtered.into();
    }
}

impl Catalog {
    fn shared_catalog(&self, cx: &Context<Self>) -> impl IntoElement {
        let filtered = self.filtered.clone();
        let catalog = cx.entity();
        let wiki_total = match self.wiki.total {
            Some(total) => format!("/ {total}"),
            None if self.wiki.loading => "/ …".into(),
            None => "/ —".into(),
        };
        let results = match filtered.len() {
            0 if self.loading => "Chargement du catalogue…".to_owned(),
            0 if self.error.is_some() => "Catalogue indisponible.".to_owned(),
            0 => "Aucun blueprint trouvé.".to_owned(),
            1 => "1 résultat".to_owned(),
            count => format!("{count} résultats"),
        };
        div()
            .flex()
            .flex_col()
            .gap_4()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .text_color(rgb(MUTED))
                    .child("Source : catalogue partagé de la corporation"),
            )
            .children(
                self.error
                    .iter()
                    .map(|message| data_error("blueprints-catalog-error", message.clone())),
            )
            .child(
                div().flex().gap_3().children(
                    [
                        (
                            "Recettes recensées",
                            self.rows.len().to_string(),
                            Some(wiki_total),
                        ),
                        ("Possessions déclarées", self.possessions.to_string(), None),
                        ("Catégories", self.category_count.to_string(), None),
                    ]
                    .map(|(label, value, total)| {
                        card()
                            .flex_1()
                            .gap_1()
                            .child(
                                div()
                                    .flex()
                                    .items_baseline()
                                    .gap_2()
                                    .child(heading(value).text_size(px(23.0)))
                                    .when_some(total, |row, total| {
                                        row.child(
                                            heading(total)
                                                .text_size(px(15.0))
                                                .text_color(rgb(MUTED)),
                                        )
                                    }),
                            )
                            .child(div().text_color(rgb(MUTED)).child(label))
                    }),
                ),
            )
            .child(
                div()
                    .flex()
                    .gap_3()
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.query)
                                .w_full()
                                .accessibility_id("blueprints.search"),
                        ),
                    )
                    .child(
                        div()
                            .w(px(235.0))
                            .flex_shrink_0()
                            .child(Select::new(&self.categories).accessibility_label("Catégorie")),
                    ),
            )
            .child(
                div()
                    .id("blueprints-results")
                    .role(Role::Status)
                    .accessibility_id("blueprints.results")
                    .aria_label(results.clone())
                    .text_color(rgb(MUTED))
                    .child(results),
            )
            .child(
                card()
                    .p_0()
                    .gap_0()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(
                        row_columns(table_sort::headers_with(
                            cx,
                            Table::CorpoBlueprints,
                            ["Catégorie", "Recette", "Nb", "Détenteurs"],
                            Self::filter,
                        ))
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(HEADING)),
                    )
                    .when(!self.filtered.is_empty(), |table| {
                        table.child(
                            uniform_list("blueprints", filtered.len(), move |range, _, cx| {
                                let catalog = catalog.read(cx);
                                range
                                    .map(|index| {
                                        let index = filtered[index];
                                        let row = &catalog.rows[index];
                                        detail_row(
                                            ("blueprint-corpo", index),
                                            row_columns([
                                                row.categorie.clone(),
                                                row.recette.clone(),
                                                row.nb.clone(),
                                                row.detenteurs.clone(),
                                            ]),
                                            row.recette.clone(),
                                            None,
                                            row.detenteurs.clone(),
                                        )
                                    })
                                    .collect()
                            })
                            .w_full()
                            .flex_1()
                            .min_h_0()
                            .track_scroll(&self.scroll),
                        )
                    }),
            )
    }

    fn wiki_catalog(&self, accent: u32, cx: &Context<Self>) -> impl IntoElement {
        let wiki = &self.wiki;
        let searching = !self.wiki_query.read(cx).value().trim().is_empty();
        let show_load_button = wiki.next_page.is_some() && (!searching || wiki.error.is_some());
        let filtered = wiki.filtered.clone();
        let catalog = cx.entity();
        let total = wiki
            .total
            .map_or_else(|| "…".to_owned(), |total| total.to_string());
        let status = wiki.empty_status(searching);
        let progress = if searching && wiki.loading {
            format!("Recherche en cours · {} / {total} chargés", wiki.rows.len())
        } else {
            format!("{} / {total} chargés", wiki.rows.len())
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .child(
                        div().flex_1().min_w(px(195.0)).child(
                            Input::new(&self.wiki_query)
                                .w_full()
                                .accessibility_id("blueprints.wiki.search"),
                        ),
                    )
                    .child(
                        Checkbox::new("blueprints-wiki-owned")
                            .label("Possédés par la corpo uniquement")
                            .checked(wiki.only_owned)
                            .on_click(cx.listener(|this, checked, _, cx| {
                                this.wiki.only_owned = *checked;
                                this.filter_wiki(cx);
                            })),
                    )
                    .child(muted(progress)),
            )
            .children(
                wiki.error
                    .iter()
                    .map(|message| data_error("blueprints-wiki-error", message.clone())),
            )
            .children(self.wishlist.read(cx).feedback(&self.wishlist))
            .child(
                card()
                    .p_0()
                    .gap_0()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(
                        action_row(
                            wiki_columns(table_sort::headers_with(
                                cx,
                                Table::WikiBlueprints,
                                [
                                    "Blueprint",
                                    "Type",
                                    "Craft",
                                    "Ingrédients",
                                    "Détenteurs (corpo)",
                                ],
                                Self::filter_wiki,
                            )),
                            "",
                        )
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(HEADING)),
                    )
                    .when(filtered.is_empty(), |table| {
                        table.child(muted(status).p_3())
                    })
                    .when(!wiki.filtered.is_empty(), |table| {
                        table.child(
                            uniform_list(
                                "blueprints-wiki-list",
                                filtered.len(),
                                move |range, _, cx| {
                                    let catalog = catalog.read(cx);
                                    range
                                        .map(|position| {
                                            let index = filtered[position];
                                            let row = &catalog.wiki.rows[index];
                                            let owned = catalog
                                                .holders_by_name
                                                .get(&blueprint_wiki::normalized(&row.name));
                                            let holders = owned.map_or("", String::as_str);
                                            let name = if owned.is_some() {
                                                format!("{}  ·  Corpo", row.name)
                                            } else {
                                                row.name.clone()
                                            };
                                            action_row(
                                                detail_row(
                                                    ("blueprint-wiki", index),
                                                    wiki_columns([
                                                        name,
                                                        row.category
                                                            .as_deref()
                                                            .unwrap_or("—")
                                                            .to_owned(),
                                                        row.craft_time
                                                            .as_deref()
                                                            .unwrap_or("—")
                                                            .to_owned(),
                                                        row.ingredient_count.to_string(),
                                                        if holders.is_empty() {
                                                            "—"
                                                        } else {
                                                            holders
                                                        }
                                                        .to_owned(),
                                                    ]),
                                                    row.name.clone(),
                                                    Some(row.id),
                                                    holders.to_owned(),
                                                ),
                                                Wishlist::need_button(
                                                    &catalog.wishlist,
                                                    row,
                                                    accent,
                                                    cx,
                                                ),
                                            )
                                        })
                                        .collect()
                                },
                            )
                            .w_full()
                            .flex_1()
                            .min_h_0()
                            .track_scroll(&wiki.scroll),
                        )
                    }),
            )
            .when(show_load_button, |page| {
                page.child(
                    Button::new("blueprints-wiki-load")
                        .ghost()
                        .label(if wiki.error.is_some() {
                            "Réessayer"
                        } else if wiki.loading {
                            "Chargement…"
                        } else {
                            "Charger 100 blueprints de plus"
                        })
                        .disabled(wiki.loading)
                        .on_click(cx.listener(|this, _, _, cx| this.load_wiki(cx))),
                )
            })
    }
}

impl Render for Catalog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let accent = self
            .account
            .upgrade()
            .map(|account| account.read(cx).accent())
            .unwrap_or_default()
            .color();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .flex()
                    .gap_2()
                    .flex_wrap()
                    .children(
                        [
                            (Tab::Corporation, "blueprints-catalog", "Blueprints corpo"),
                            (Tab::Wiki, "blueprints-wiki", "Tous les blueprints (Wiki)"),
                            (Tab::Wishlist, "blueprints-wishlist", "Wishlist"),
                            (Tab::Import, "blueprints-import", "Importer depuis le jeu"),
                        ]
                        .map(|(tab, id, label)| {
                            let active = self.tab == tab;
                            Button::new(id)
                                .ghost()
                                .accessibility_label(label)
                                .toggled(active)
                                .h(px(36.0))
                                .px_3()
                                .py_0()
                                .rounded(px(15.0))
                                .when(active, |button| button.bg(rgba((accent << 8) | 0x29)))
                                .child(
                                    div()
                                        .relative()
                                        .flex()
                                        .flex_col()
                                        .items_center()
                                        .justify_center()
                                        .h_full()
                                        .text_color(rgb(if active { HEADING } else { TEXT }))
                                        .child(label)
                                        .when(active, |item| {
                                            item.child(
                                                div()
                                                    .absolute()
                                                    .bottom(px(2.0))
                                                    .w(px(16.0))
                                                    .h(px(2.0))
                                                    .rounded_full()
                                                    .bg(rgb(accent)),
                                            )
                                        }),
                                )
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.select_tab(tab, cx)),
                                )
                        }),
                    )
                    .when(self.tab == Tab::Corporation, |toolbar| {
                        toolbar.child(
                            Button::new("blueprints-refresh")
                                .ghost()
                                .label("Actualiser")
                                .disabled(self.loading)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.load(true, window, cx);
                                    this.load_wiki_first_page(cx);
                                })),
                        )
                    }),
            )
            .child(match self.tab {
                Tab::Corporation => self.shared_catalog(cx).into_any_element(),
                Tab::Wiki => self.wiki_catalog(accent, cx).into_any_element(),
                Tab::Wishlist => self.wishlist.clone().into_any_element(),
                Tab::Import => self.import.clone().into_any_element(),
            })
    }
}

pub(super) fn detail_row(
    key: impl Into<ElementId>,
    columns: Div,
    name: String,
    id: Option<uuid::Uuid>,
    holders: String,
) -> Div {
    div().w_full().min_w_0().child(
        Button::new(key)
            .ghost()
            .w_full()
            .h(px(36.0))
            .p_0()
            .accessibility_label(format!("Voir le blueprint · {name}"))
            .child(columns)
            .on_click(move |_, window, cx| blueprint_detail::open(&name, id, &holders, window, cx)),
    )
}

fn wiki_columns([name, category, craft, ingredients, holders]: [impl IntoElement; 5]) -> Div {
    row()
        .child(div().flex_1().min_w_0().truncate().child(name))
        .child(
            div()
                .w(px(122.0))
                .flex_shrink_0()
                .truncate()
                .child(category),
        )
        .child(div().w(px(86.0)).flex_shrink_0().truncate().child(craft))
        .child(
            div()
                .w(px(78.0))
                .flex_shrink_0()
                .truncate()
                .child(ingredients),
        )
        .child(div().flex_1().min_w_0().truncate().child(holders))
}

pub(super) fn action_row(details: Div, action: impl IntoElement) -> Div {
    div()
        .w_full()
        .min_w_0()
        .flex()
        .child(details.flex_1().min_w_0())
        .child(
            div()
                .flex()
                .justify_end()
                .items_center()
                .w(px(112.0))
                .h(px(36.0))
                .pr_4()
                .flex_shrink_0()
                .border_b_1()
                .border_color(rgba(BORDER))
                .child(action),
        )
}

fn row_columns([category, recipe, count, holders]: [impl IntoElement; 4]) -> Div {
    row()
        .child(
            div()
                .w(px(154.0))
                .flex_shrink_0()
                .truncate()
                .child(category),
        )
        .child(div().flex_1().min_w_0().truncate().child(recipe))
        .child(div().w(px(45.0)).flex_shrink_0().child(count))
        .child(div().flex_1().min_w_0().truncate().child(holders))
}

pub(super) fn row() -> Div {
    div()
        .flex()
        .w_full()
        .h(px(36.0))
        .items_center()
        .gap_3()
        .px_4()
        .border_b_1()
        .border_color(rgba(BORDER))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{WikiCatalog, blueprint_wiki};

    fn wiki_page(
        name: &str,
        category: &str,
        has_next: bool,
    ) -> Result<blueprint_wiki::Page, String> {
        Ok(blueprint_wiki::Page {
            rows: vec![blueprint_wiki::Entry {
                id: uuid::Uuid::new_v4(),
                name: name.into(),
                category: Some(category.into()),
                craft_time: None,
                ingredient_count: 0,
            }],
            total: Some(2),
            has_next,
        })
    }

    #[test]
    fn search_continues_to_the_last_page_and_uses_the_current_query() {
        let mut wiki = WikiCatalog::new();
        let holders = BTreeMap::from([("surveyor".into(), "Ada".into())]);
        assert_eq!(wiki.begin_page(), Some(1));
        assert!(!wiki.should_search_more(true));
        assert_eq!(wiki.begin_page(), None);
        wiki.finish_page(1, wiki_page("Omnisky", "Cannon", true));
        assert!(wiki.matches("Surveyor", &holders).is_empty());
        assert_ne!(wiki.empty_status(true), "Aucun résultat.");
        assert!(wiki.should_search_more(true));
        assert!(!wiki.should_search_more(false));

        assert_eq!(wiki.begin_page(), Some(2));
        wiki.finish_page(2, wiki_page("Surveyor", "Radar", false));
        wiki.only_owned = true;
        assert_eq!(
            wiki.matches(" RADAR ", &holders),
            [(false, "surveyor".into(), 1)]
        );
        assert!(wiki.matches("cannon", &holders).is_empty());
        assert_eq!(wiki.empty_status(true), "Aucun résultat.");
        assert!(!wiki.should_search_more(true));
    }

    #[test]
    fn search_pauses_on_error_and_retries_the_same_page() {
        let mut wiki = WikiCatalog::new();
        assert_eq!(wiki.begin_page(), Some(1));
        wiki.finish_page(1, wiki_page("Surveyor", "Radar", true));
        assert_eq!(wiki.begin_page(), Some(2));
        wiki.finish_page(2, Err("HTTP 503".into()));
        assert_eq!(wiki.empty_status(true), "Recherche interrompue.");
        assert!(!wiki.should_search_more(true));
        assert_eq!(wiki.matches("Surveyor", &BTreeMap::new()).len(), 1);

        assert_eq!(wiki.begin_page(), Some(2));
        assert!(wiki.error.is_none());
        wiki.finish_page(2, wiki_page("Surveyor-Lite", "Radar", false));
        assert_eq!(wiki.matches("Surveyor", &BTreeMap::new()).len(), 2);
        assert_eq!(wiki.begin_page(), None);
    }
}
