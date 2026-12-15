#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod backend;
mod blueprint_detail;
mod blueprint_import;
mod blueprint_live;
mod blueprint_quality;
mod blueprint_wiki;
mod blueprint_wishlist;
mod blueprints;
mod component_stock;
mod component_stock_data;
mod confirmation;
mod connection;
mod corporation;
mod dashboard;
mod diagnostics;
mod discussion;
mod expense_queue;
mod expenses;
mod fleet;
mod hangar;
mod image_cache;
#[cfg(windows)]
mod intro;
mod market;
mod members;
#[cfg(all(test, windows))]
mod navigation_test;
mod news;
mod news_api;
mod planning;
mod refinery;
mod refinery_data;
mod salvage;
mod salvage_data;
mod ship_detail;
mod starfield;
mod stock;
mod stock_data;
mod stock_locations;
mod stock_ocr;
mod stock_workspace;
mod table_sort;
mod theme;
mod tricount;
#[cfg(windows)]
mod updates;
mod vehicles;
mod wiki;

use gpui_kit::{
    component::{
        WindowExt,
        button::{Button, ButtonVariants},
        input::{InputEvent, InputState},
        theme::{Theme, ThemeMode},
    },
    prelude::FluentBuilder,
    *,
};

use crate::{
    blueprints::Catalog,
    connection::Connection,
    corporation::{Corporation, View},
    fleet::Fleet,
    news::News,
    planning::Planning,
    refinery::Refinery,
    salvage::Salvage,
    starfield::Starfield,
    stock_workspace::StockWorkspace,
    theme::{BACKGROUND, HEADING, MUTED, TEXT, card, heading},
    tricount::Tricount,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Hangar,
    Dashboard,
    Members,
    Fleet,
    Planning,
    Tricount,
    Refinery,
    Stock,
    News,
    Salvage,
    Blueprints,
    Settings,
}

impl Page {
    // Basculer à true pour rétablir les accès à la Fonderie dans l’interface.
    // La page reste déclarée pour conserver son titre et son implémentation.
    const REFINERY_ENABLED: bool = false;

    const DOCK: [(Self, &'static str, &'static str); 12] = [
        (Self::Hangar, "Mon hangar", "\u{e80f}"),
        (Self::Dashboard, "Tableau de bord", "\u{e9d9}"),
        (Self::Members, "Membres", "\u{e716}"),
        (Self::Fleet, "Flotte", "\u{e709}"),
        (Self::Planning, "Planning", "\u{e787}"),
        (Self::Tricount, "Tricount", "\u{e8c7}"),
        (Self::Refinery, "Fonderie", "\u{e90f}"),
        (Self::Stock, "Stockage", "\u{e7b8}"),
        (Self::News, "News", "\u{e8a1}"),
        (Self::Salvage, "Salvage", "\u{e895}"),
        (Self::Blueprints, "Blueprints", "\u{e8a5}"),
        (Self::Settings, "Paramètres", "\u{e713}"),
    ];

    fn is_available(self) -> bool {
        self != Self::Refinery || Self::REFINERY_ENABLED
    }

    fn dock_entries() -> impl Iterator<Item = (Self, &'static str, &'static str)> {
        Self::DOCK
            .into_iter()
            .filter(|(page, _, _)| page.is_available())
    }

    fn title(self) -> &'static str {
        Self::DOCK
            .iter()
            .find(|(page, _, _)| *page == self)
            .unwrap()
            .1
    }

    fn has_sheet(self) -> bool {
        matches!(
            self,
            Self::Planning
                | Self::Fleet
                | Self::News
                | Self::Blueprints
                | Self::Stock
                | Self::Salvage
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InvitationDialog {
    Pending,
    Open,
    Finished,
}

struct Shell {
    invitations: InvitationDialog,
    #[cfg(windows)]
    checking_release_notes: bool,
    #[cfg(windows)]
    intro: Option<intro::Intro>,
    #[cfg(windows)]
    update: updates::State,
    #[cfg(windows)]
    startup_update: updates::StartupGate,
    #[cfg(windows)]
    release_notes: updates::ReleaseNotesState,
    page: Page,
    focused: FocusHandle,
    account: Entity<Connection>,
    corporation: Option<Entity<Corporation>>,
    fleet: Option<Entity<Fleet>>,
    news: Option<Entity<News>>,
    tricount: Option<Entity<Tricount>>,
    refinery: Option<Entity<Refinery>>,
    stock: Option<Entity<StockWorkspace>>,
    salvage: Option<Entity<Salvage>>,
    hangar_member: Option<String>,
    planning: Option<Entity<Planning>>,
    members_search: Entity<InputState>,
    members_timer: Option<Task<()>>,
    catalog: Option<Entity<Catalog>>,
    live_blueprints: Option<Entity<blueprint_live::LiveBlueprints>>,
    starfield: Starfield,
}

impl Shell {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focused = cx.focus_handle();
        focused.focus(window, cx);
        let account = cx.new(|cx| Connection::new(window, cx));
        let mut accent = account.read(cx).accent();
        theme::style_controls(accent, cx);
        cx.observe_in(&account, window, move |shell, account, window, cx| {
            let next = account.read(cx).accent();
            if accent != next {
                accent = next;
                theme::style_controls(next, cx);
            }
            shell.sync_account(window, cx);
        })
        .detach();
        cx.observe_window_activation(window, Self::sync_starfield)
            .detach();
        cx.observe_window_visibility(window, |shell, _, window, cx| {
            shell.sync_starfield(window, cx);
        })
        .detach();
        account.update(cx, |account, cx| account.restore(window, cx));
        let members_search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Rechercher un membre, une shard ou une position…")
        });
        cx.subscribe(&members_search, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        Self {
            #[cfg(windows)]
            intro: None,
            invitations: InvitationDialog::Pending,
            #[cfg(windows)]
            checking_release_notes: false,
            #[cfg(windows)]
            update: updates::State::Idle,
            #[cfg(windows)]
            startup_update: updates::StartupGate::Open,
            #[cfg(windows)]
            release_notes: updates::ReleaseNotesState::Idle,
            page: Page::Dashboard,
            focused,
            account,
            corporation: None,
            fleet: None,
            news: None,
            tricount: None,
            refinery: None,
            stock: None,
            salvage: None,
            hangar_member: None,
            planning: None,
            members_search,
            members_timer: None,
            catalog: None,
            live_blueprints: None,
            starfield: Starfield::new(),
        }
    }

    fn sync_starfield(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.starfield.sync_animation(window) {
            cx.notify();
        }
    }

    #[cfg(windows)]
    fn focus_app(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focused.focus(window, cx);
        if self.startup_update == updates::StartupGate::Open
            && self.account.read(cx).member().is_none()
        {
            self.account
                .update(cx, |account, cx| account.focus_token(window, cx));
        }
        self.show_release_notes(window, cx);
        self.sync_invitations(window, cx);
    }

    fn reset_invitations(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.invitations == InvitationDialog::Open {
            window.close_dialog(cx);
        }
        self.invitations = InvitationDialog::Pending;
    }

    fn sync_invitations(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.invitations == InvitationDialog::Finished {
            return;
        }
        #[cfg(windows)]
        if self.intro.is_some()
            || self.startup_update != updates::StartupGate::Open
            || self.checking_release_notes
            || matches!(self.release_notes, updates::ReleaseNotesState::Pending(_))
        {
            return;
        }
        let Some(corporation) = self.corporation.clone() else {
            return;
        };
        let Some(member) = self.account.read(cx).member().map(|m| m.id.clone()) else {
            return;
        };
        let data = corporation.read(cx);
        let (Some(operations), Some(people)) = (&data.operations, &data.participants) else {
            return;
        };
        if planning::pending_invitations(
            &operations.rows,
            &people.rows,
            &member,
            jiff::Timestamp::now(),
        )
        .is_empty()
        {
            if self.invitations == InvitationDialog::Open {
                window.close_dialog(cx);
            }
            self.invitations = InvitationDialog::Finished;
            return;
        }
        if self.invitations == InvitationDialog::Open {
            window.refresh();
            return;
        }
        if window.has_active_dialog(cx) {
            return;
        }
        self.invitations = InvitationDialog::Open;
        let account = self.account.clone();
        let shell = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, cx| {
            let close = shell.clone();
            let dismiss = shell.clone();
            dialog
                .title(heading("Invitations aux opérations"))
                .width(px(560.))
                .child(planning::invitation_list(
                    &corporation,
                    &member,
                    account.read(cx).accent().color(),
                    cx,
                ))
                .on_close(move |_, _, cx| {
                    let _ = close.update(cx, |shell, _| {
                        shell.invitations = InvitationDialog::Finished
                    });
                })
                .footer(Button::new("dismiss-invitations").label("Fermer").on_click(
                    move |_, window, cx| {
                        let _ = dismiss.update(cx, |shell, _| {
                            shell.invitations = InvitationDialog::Finished
                        });
                        window.close_dialog(cx);
                    },
                ))
        });
    }

    fn sync_account(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let api = self.account.read(cx).api().cloned();
        if let Some(api) = api {
            let same_session = self
                .corporation
                .as_ref()
                .is_some_and(|data| data.read(cx).belongs_to(&api));
            if !same_session {
                if self.corporation.is_some() && self.page.has_sheet() {
                    window.close_sheet(cx);
                }
                self.reset_invitations(window, cx);
                table_sort::reset(cx);
                self.members_timer = None;
                self.page = Page::Dashboard;
                self.news = None;
                self.tricount = None;
                self.refinery = None;
                self.stock = None;
                self.salvage = None;
                self.hangar_member = None;
                self.members_search
                    .update(cx, |input, cx| input.set_value("", window, cx));
                let account = self.account.downgrade();
                let data = cx.new(|_| Corporation::new(api.clone(), account.clone()));
                let catalog =
                    cx.new(|cx| Catalog::new(api.clone(), account.clone(), &data, window, cx));
                cx.observe(&catalog, |_, _, cx| cx.notify()).detach();
                let live = cx.new(|cx| {
                    blueprint_live::LiveBlueprints::new(
                        data.clone(),
                        self.account.clone(),
                        api.clone(),
                        window,
                        cx,
                    )
                });
                cx.subscribe_in(
                    &live,
                    window,
                    |shell, _, event: &blueprint_import::Imported, window, cx| {
                        if let Some(catalog) = &shell.catalog {
                            catalog.update(cx, |catalog, cx| {
                                catalog.refresh_after_import(event, window, cx)
                            });
                        }
                    },
                )
                .detach();
                self.live_blueprints = Some(live);
                self.catalog = Some(catalog);
                self.planning = Some(cx.new(|cx| Planning::new(data.clone(), account.clone(), cx)));
                self.fleet = Some(cx.new(|cx| Fleet::new(data.clone(), account, window, cx)));
                cx.observe_in(&data, window, |shell, _, window, cx| {
                    shell.sync_invitations(window, cx);
                    cx.notify();
                })
                .detach();
                data.update(cx, |data, cx| data.visit(Some(View::Dashboard), cx));
                self.corporation = Some(data);
            }
            let session = self.account.read(cx);
            let folder = session.game_folder();
            let detect = session.detect_blueprints();
            if let Some(live) = &self.live_blueprints {
                live.update(cx, |live, cx| live.watch(folder, detect, cx));
            }
        } else {
            if self.page.has_sheet() && self.corporation.is_some() {
                window.close_sheet(cx);
            }
            self.reset_invitations(window, cx);
            self.corporation = None;
            self.fleet = None;
            self.news = None;
            self.tricount = None;
            self.refinery = None;
            self.stock = None;
            self.salvage = None;
            self.hangar_member = None;
            self.planning = None;
            self.catalog = None;
            self.members_timer = None;
            self.live_blueprints = None;
            image_cache::clear(cx);
        }
        cx.notify();
    }

    fn navigate(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        // Bloque aussi les accès directs aux pages masquées, hors du dock.
        if page == self.page || !page.is_available() {
            return;
        }
        if self.page.has_sheet() {
            window.close_sheet(cx);
        }
        if page == Page::Members {
            self.members_search
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
        self.page = page;
        self.members_timer = (page == Page::Members).then(|| {
            let executor = cx.background_executor().clone();
            cx.spawn(async move |shell, cx| {
                loop {
                    executor.timer(std::time::Duration::from_secs(60)).await;
                    if shell
                        .update(cx, |this, cx| {
                            if this.page == Page::Members
                                && let Some(data) = &this.corporation
                            {
                                data.update(cx, |data, cx| data.load(true, cx));
                                cx.notify();
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
        });
        if page == Page::Planning
            && let Some(planning) = &self.planning
        {
            planning.update(cx, |planning, cx| planning.refresh_message_counts(cx));
        }
        if page == Page::Tricount
            && self.tricount.is_none()
            && let Some(data) = &self.corporation
        {
            let account = self.account.read(cx);
            if let Some(member) = account.member() {
                let endpoint = account.endpoint().to_owned();
                let member_id = member.id.clone();
                let data = data.clone();
                self.tricount =
                    Some(cx.new(|cx| Tricount::new(data, &endpoint, member_id, window, cx)));
            }
        }
        self.news = if page == Page::News {
            let news = cx.new(|cx| News::new(window, cx));
            news.update(cx, |news, cx| news.open(cx));
            Some(news)
        } else {
            None
        };
        self.refinery = if page == Page::Refinery
            && let Some(data) = &self.corporation
            && let Some(member) = self.account.read(cx).member()
        {
            let account = self.account.read(cx);
            let endpoint = account.endpoint().to_owned();
            let accent = account.accent().color();
            let (member_id, owner) = (member.id.clone(), member.handle.clone());
            let refinery = cx.new(|cx| {
                Refinery::new(
                    data.clone(),
                    &endpoint,
                    &member_id,
                    owner,
                    accent,
                    window,
                    cx,
                )
            });
            refinery.update(cx, |refinery, cx| refinery.load_catalog(cx));
            Some(refinery)
        } else {
            None
        };
        if let Some(data) = &self.corporation
            && let Some(member) = self.account.read(cx).member().cloned()
        {
            let account = self.account.read(cx);
            let endpoint = account.endpoint().to_owned();
            if page == Page::Stock && self.stock.is_none() {
                let member = member.clone();
                let account = self.account.downgrade();
                let stock = cx.new(|cx| {
                    StockWorkspace::new(data.clone(), account, &endpoint, member, window, cx)
                });
                self.stock = Some(stock);
            }
            if page == Page::Stock
                && let Some(stock) = &self.stock
            {
                stock.update(cx, |stock, cx| stock.on_visit(window, cx));
            }
            if page == Page::Salvage && self.salvage.is_none() {
                let member_id = member.id.clone();
                self.salvage =
                    Some(cx.new(|cx| Salvage::new(data.clone(), &endpoint, &member_id, cx)));
            }
        }
        if matches!(page, Page::Blueprints | Page::Hangar)
            && let Some(catalog) = &self.catalog
        {
            catalog.update(cx, |catalog, cx| {
                catalog.load(false, window, cx);
                if page == Page::Blueprints {
                    catalog.load_wiki_first_page(window, cx);
                }
            });
        }
        if let Some(data) = &self.corporation {
            let view = match page {
                Page::Dashboard => Some(View::Dashboard),
                Page::Members => Some(View::Members),
                Page::Fleet => Some(View::Fleet),
                Page::Tricount => Some(View::Tricount),
                Page::Refinery => Some(View::Refinery),
                Page::Hangar => Some(View::Hangar),
                Page::Blueprints => Some(View::Blueprints),
                Page::Stock => self.stock.as_ref().map(|stock| stock.read(cx).view()),
                Page::Salvage => Some(View::Salvage),
                Page::Planning => Some(View::Planning),
                _ => None,
            };
            data.update(cx, |data, cx| data.visit(view, cx));
        }
        cx.notify();
    }

    fn dock(&self, rail: Pixels, cx: &mut Context<Self>) -> impl IntoElement {
        let expanded = rail > px(theme::COMPACT_RAIL);
        let accent = self.account.read(cx).accent().color();
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .h_full()
            .w(rail)
            .bg(rgb(0x0e1723))
            .border_r_1()
            .border_color(rgba(theme::BORDER))
            .px_2()
            .py_3()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .h(px(48.))
                    .mb_2()
                    .child(
                        div()
                            .font_family("Orbitron")
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(accent))
                            .text_size(px(18.))
                            .child(if expanded { "CORPO" } else { "CM" }),
                    )
                    .when(expanded, |brand| brand.child(heading("Manager").text_sm())),
            )
            .children(
                Page::dock_entries()
                    .enumerate()
                    .map(|(index, (page, label, icon))| {
                        let active = self.page == page;
                        div()
                            .flex()
                            .flex_col()
                            .when(page == Page::Settings, |item| item.mt_auto())
                            .when(
                                matches!(page, Page::Members | Page::Stock | Page::Settings),
                                |item| item.border_t_1().border_color(rgba(theme::BORDER)).pt_1(),
                            )
                            .child(
                                Button::new(("dock", index))
                                    .ghost()
                                    .accessibility_label(label)
                                    .when(!expanded, |button| button.tooltip(label))
                                    .h(px(40.))
                                    .w_full()
                                    .px_1()
                                    .rounded(px(9.))
                                    .when(active, |button| button.bg(rgba((accent << 8) | 0x22)))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.navigate(page, window, cx)
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .w(px(if expanded { 166. } else { 28. }))
                                            .text_color(rgb(if active { accent } else { TEXT }))
                                            .child(
                                                div()
                                                    .w(px(28.))
                                                    .text_center()
                                                    .font_family("Segoe MDL2 Assets")
                                                    .text_size(px(17.))
                                                    .child(icon),
                                            )
                                            .when(expanded, |row| {
                                                row.child(
                                                    div()
                                                        .text_sm()
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .child(label),
                                                )
                                            })
                                            .when(active && expanded, |row| {
                                                row.child(
                                                    div()
                                                        .ml_auto()
                                                        .size(px(5.))
                                                        .rounded_full()
                                                        .bg(rgb(accent)),
                                                )
                                            }),
                                    ),
                            )
                    }),
            )
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(windows)]
        if let Some(intro) = &self.intro {
            return div()
                .size_full()
                .bg(rgb(0x000000))
                .child(intro.view.clone())
                .into_any_element();
        }
        let root = div()
            .track_focus(&self.focused)
            .on_key_down(|event, window, cx| {
                if event.keystroke.key.eq_ignore_ascii_case("f11") {
                    window.toggle_fullscreen();
                    cx.stop_propagation();
                }
            })
            .relative()
            .size_full()
            .overflow_hidden()
            .font_family("Segoe UI")
            .text_size(px(14.))
            .text_color(rgb(TEXT))
            .bg(rgb(BACKGROUND))
            .child(self.starfield.render(window));
        #[cfg(windows)]
        if let Some(update_screen) = self.startup_update_screen(cx) {
            return root.child(update_screen).into_any_element();
        }
        let member = self.account.read(cx).member().cloned();
        root.when(member.is_none(), |root| {
            root.child(div().relative().size_full().child(self.account.clone()))
        })
        .when_some(member, |root, member| {
            let width = window.viewport_size().width;
            let rail = theme::navigation_width(width);
            let available = theme::workspace_width(width);
            root.child(
                div()
                    .relative()
                    .flex()
                    .size_full()
                    .child(self.dock(rail, cx))
                    .child(self.workspace(member, available, theme::workspace_padding(width), cx)),
            )
        })
        .when_some(self.live_blueprints.clone(), |root, live| {
            root.child(deferred(live).with_priority(12))
        })
        .into_any_element()
    }
}

impl Shell {
    fn workspace(
        &self,
        member: backend::Member,
        width: Pixels,
        padding: Pixels,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let display_name = member.display_name.clone();
        let handle = member.handle.clone();
        let content = match self.page {
            Page::Hangar => self.hangar(&member, width, cx),
            Page::Dashboard => self.dashboard(&display_name, cx).into_any_element(),
            Page::Members => self.members(cx).into_any_element(),
            Page::News => self.news.as_ref().map_or_else(
                || {
                    card()
                        .child("Chargement des actualités…")
                        .into_any_element()
                },
                |news| news.clone().into_any_element(),
            ),
            Page::Tricount => self.tricount.as_ref().map_or_else(
                || card().child("Chargement du Tricount…").into_any_element(),
                |tricount| tricount.clone().into_any_element(),
            ),
            Page::Refinery => self.refinery.as_ref().map_or_else(
                || {
                    card()
                        .child("Chargement de la fonderie…")
                        .into_any_element()
                },
                |refinery| refinery.clone().into_any_element(),
            ),
            Page::Stock => self.stock.as_ref().map_or_else(
                || card().child("Chargement du stockage…").into_any_element(),
                |stock| stock.clone().into_any_element(),
            ),
            Page::Salvage => self.salvage.as_ref().map_or_else(
                || card().child("Chargement du salvage…").into_any_element(),
                |salvage| salvage.clone().into_any_element(),
            ),
            Page::Fleet => self.fleet.as_ref().map_or_else(
                || card().child("Chargement de la flotte…").into_any_element(),
                |fleet| fleet.clone().into_any_element(),
            ),
            Page::Planning => self.planning.as_ref().map_or_else(
                || card().child("Chargement du planning…").into_any_element(),
                |planning| planning.clone().into_any_element(),
            ),
            Page::Blueprints => self.catalog.as_ref().map_or_else(
                || card().child("Chargement de Blueprints…").into_any_element(),
                |catalog| catalog.clone().into_any_element(),
            ),
            #[cfg(windows)]
            Page::Settings => div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .gap_3()
                .child(self.update_settings(cx))
                .child(self.account.clone())
                .into_any_element(),
            #[cfg(not(windows))]
            Page::Settings => self.account.clone().into_any_element(),
        };
        div()
            .relative()
            .flex()
            .flex_col()
            .gap_4()
            .flex_1()
            .min_w_0()
            .h_full()
            .px(padding)
            .py_4()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap_3()
                    .flex_shrink_0()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div().w(px(4.)).h(px(25.)).rounded_full().bg(rgb(self
                                    .account
                                    .read(cx)
                                    .accent()
                                    .color())),
                            )
                            .child(heading(self.page.title()).text_size(px(24.))),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .size(px(30.))
                                    .rounded_full()
                                    .flex()
                                    .justify_center()
                                    .items_center()
                                    .bg(rgb(0x243447))
                                    .text_color(rgb(HEADING))
                                    .child(
                                        display_name
                                            .chars()
                                            .take(1)
                                            .collect::<String>()
                                            .to_uppercase(),
                                    ),
                            )
                            .child(
                                div()
                                    .max_w(px(230.))
                                    .truncate()
                                    .text_color(rgb(MUTED))
                                    .child(display_name),
                            )
                            .child(
                                Button::new("sign-out")
                                    .ghost()
                                    .accessibility_label("Déconnexion")
                                    .tooltip(format!("Connecté : {handle} · Déconnexion"))
                                    .label("⏻")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.account.update(cx, |account, cx| {
                                            account.sign_out(window, cx);
                                        });
                                    })),
                            ),
                    ),
            )
            .child(content)
    }
}

fn main() {
    #[cfg(windows)]
    {
        let mut arguments = std::env::args_os().skip(1);
        if arguments.next().as_deref() == Some(std::ffi::OsStr::new("--rsi-viewer")) {
            if let Some(address) = arguments
                .next()
                .and_then(|address| address.into_string().ok())
            {
                ship_detail::run_rsi_viewer(&address);
            }
            return;
        }
        // The native WebView2 child needs GPUI's non-composited Windows renderer.
        // SAFETY: main has not started GPUI or spawned any threads.
        unsafe { std::env::set_var("GPUI_DISABLE_DIRECT_COMPOSITION", "true") };
    }
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            Theme::change(ThemeMode::Dark, None, cx);
            if let Err(error) = theme::load_fonts(cx) {
                eprintln!("Impossible de charger les polices de Corpo Manager. {error}");
            }
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1280.0), px(800.0)),
                    cx,
                ))),
                window_min_size: Some(size(px(960.0), px(600.0))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Corpo Manager".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| {
                    #[allow(unused_mut)]
                    let mut shell = Shell::new(window, cx);
                    #[cfg(windows)]
                    {
                        shell.intro = intro::Intro::start(window, cx);
                        if updates::automatic_updates_enabled() {
                            cx.background_spawn(async { updates::clean_downloads() })
                                .detach();
                            shell.check_for_update(false, window, cx);
                        }
                        shell.load_release_notes(false, window, cx);
                    }
                    shell
                })
            })
            .expect("Impossible d’ouvrir la fenêtre de Corpo Manager");
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
        });
}
