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
mod moderation;
mod navigation;
#[cfg(all(test, windows))]
mod navigation_test;
mod news;
mod news_api;
mod notifications;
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
mod telemetry;
mod theme;
mod tricount;
#[cfg(windows)]
mod updates;
mod vehicles;
mod wiki;

use gpui_kit::{
    base::Disableable,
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

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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
    Moderation,
    Settings,
}

impl Page {
    // Basculer à true pour rétablir les accès à la Fonderie dans l’interface.
    // La page reste déclarée pour conserver son titre et son implémentation.
    const REFINERY_ENABLED: bool = false;

    fn is_available(self) -> bool {
        self.is_available_for(false)
    }

    fn is_available_for(self, can_moderate: bool) -> bool {
        match self {
            Self::Refinery => Self::REFINERY_ENABLED,
            Self::Moderation => can_moderate,
            _ => true,
        }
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum TelemetryPromptDialog {
    Pending,
    Open,
    Finished,
}

struct Shell {
    invitations: InvitationDialog,
    telemetry_prompt: TelemetryPromptDialog,
    #[cfg(windows)]
    checking_release_notes: bool,
    #[cfg(windows)]
    intro: Option<intro::Intro>,
    #[cfg(windows)]
    update: updates::State,
    #[cfg(windows)]
    resume_page: Option<Page>,
    #[cfg(windows)]
    update_errors: usize,
    #[cfg(windows)]
    next_check: std::time::Instant,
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
    moderation: Option<Entity<moderation::Moderation>>,
    live_blueprints: Option<Entity<blueprint_live::LiveBlueprints>>,
    notifications: Option<(notifications::NotificationClient, Task<()>)>,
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
            telemetry_prompt: TelemetryPromptDialog::Pending,
            #[cfg(windows)]
            checking_release_notes: false,
            #[cfg(windows)]
            update: updates::State::Idle,
            #[cfg(windows)]
            resume_page: None,
            #[cfg(windows)]
            update_errors: 0,
            #[cfg(windows)]
            next_check: std::time::Instant::now(),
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
            moderation: None,
            live_blueprints: None,
            notifications: None,
            starfield: Starfield::new(),
        }
    }

    fn sync_starfield(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .starfield
            .sync_animation(window, self.account.read(cx).animate_background())
        {
            cx.notify();
        }
    }

    fn current_member_role(&self, cx: &App) -> backend::MemberRole {
        let Some(member) = self.account.read(cx).member() else {
            return backend::MemberRole::Member;
        };
        if let Some(live) = self
            .corporation
            .as_ref()
            .and_then(|c| c.read(cx).members.as_ref())
            .and_then(|s| s.rows.iter().find(|m| m.id == member.id))
        {
            return live.role;
        }
        member.role
    }

    fn can_moderate(&self, cx: &App) -> bool {
        self.current_member_role(cx).can_moderate()
    }

    #[cfg(windows)]
    fn focus_app(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focused.focus(window, cx);
        if self.account.read(cx).member().is_none() {
            self.account
                .update(cx, |account, cx| account.focus_token(window, cx));
        }
        self.show_release_notes(window, cx);
        self.sync_invitations(window, cx);
        self.sync_telemetry_prompt(window, cx);
    }

    fn reset_invitations(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.invitations == InvitationDialog::Open {
            window.close_dialog(cx);
        }
        self.invitations = InvitationDialog::Pending;
    }

    fn reset_telemetry_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.telemetry_prompt == TelemetryPromptDialog::Open {
            window.close_dialog(cx);
        }
        self.telemetry_prompt = TelemetryPromptDialog::Pending;
    }

    fn sync_telemetry_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.telemetry_prompt == TelemetryPromptDialog::Finished {
            return;
        }
        #[cfg(windows)]
        if self.intro.is_some()
            || updates::applying()
            || self.checking_release_notes
            || matches!(self.release_notes, updates::ReleaseNotesState::Pending(_))
        {
            return;
        }
        if self.invitations != InvitationDialog::Finished {
            return;
        }
        if self.telemetry_prompt == TelemetryPromptDialog::Open {
            if self.account.read(cx).watching_telemetry() {
                window.close_dialog(cx);
                self.telemetry_prompt = TelemetryPromptDialog::Finished;
            } else {
                window.refresh();
            }
            return;
        }
        if !self.account.read(cx).needs_telemetry_passphrase() || window.has_active_dialog(cx) {
            return;
        }
        self.telemetry_prompt = TelemetryPromptDialog::Open;
        let account = self.account.clone();
        let shell = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, cx| {
            let close_shell = shell.clone();
            let close_account = account.clone();
            let later_shell = shell.clone();
            let later_account = account.clone();
            let submit_account = account.clone();
            let busy = account.read(cx).telemetry_prompt_busy();
            let can_submit = account.read(cx).telemetry_prompt_can_submit(cx);
            dialog
                .title(heading("Télémétrie Star Citizen"))
                .width(px(520.))
                .child(account.read(cx).telemetry_prompt_body())
                .on_close(move |_, _, cx| {
                    close_account.update(cx, |account, cx| account.dismiss_telemetry_prompt(cx));
                    let _ = close_shell.update(cx, |shell, _| {
                        shell.telemetry_prompt = TelemetryPromptDialog::Finished;
                    });
                })
                .footer(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("telemetry-prompt-later")
                                .ghost()
                                .label("Plus tard")
                                .disabled(busy)
                                .on_click(move |_, window, cx| {
                                    later_account.update(cx, |account, cx| {
                                        account.dismiss_telemetry_prompt(cx);
                                    });
                                    let _ = later_shell.update(cx, |shell, _| {
                                        shell.telemetry_prompt = TelemetryPromptDialog::Finished;
                                    });
                                    window.close_dialog(cx);
                                }),
                        )
                        .child(
                            Button::new("telemetry-prompt-submit")
                                .primary()
                                .label(if busy { "Vérification…" } else { "Valider" })
                                .disabled(!can_submit)
                                .on_click(move |_, window, cx| {
                                    submit_account.update(cx, |account, cx| {
                                        account.submit_telemetry_prompt(window, cx);
                                    });
                                }),
                        ),
                )
        });
        self.account.update(cx, |account, cx| {
            account.focus_telemetry_input(window, cx);
        });
    }

    fn sync_invitations(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.invitations == InvitationDialog::Finished {
            return;
        }
        #[cfg(windows)]
        if self.intro.is_some()
            || updates::applying()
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
            self.sync_telemetry_prompt(window, cx);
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
                .on_close(move |_, window, cx| {
                    let _ = close.update(cx, |shell, cx| {
                        shell.invitations = InvitationDialog::Finished;
                        cx.defer_in(window, Shell::sync_telemetry_prompt);
                    });
                })
                .footer(Button::new("dismiss-invitations").label("Fermer").on_click(
                    move |_, window, cx| {
                        let _ = dismiss.update(cx, |shell, cx| {
                            shell.invitations = InvitationDialog::Finished;
                            cx.defer_in(window, Shell::sync_telemetry_prompt);
                        });
                        window.close_dialog(cx);
                    },
                ))
        });
    }

    fn sync_account(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.account.read(cx).needs_game_setup() {
            cx.notify();
            return;
        }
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
                self.reset_telemetry_prompt(window, cx);
                table_sort::reset(cx);
                self.members_timer = None;
                self.page = Page::Dashboard;
                self.news = None;
                self.tricount = None;
                self.refinery = None;
                self.stock = None;
                self.salvage = None;
                self.moderation = None;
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
                    if shell.page == Page::Moderation && !shell.can_moderate(cx) {
                        shell.page = Page::Dashboard;
                        shell.moderation = None;
                    }
                    shell.sync_invitations(window, cx);
                    cx.notify();
                })
                .detach();
                data.update(cx, |data, cx| data.visit(Some(View::Dashboard), cx));
                let presence = data.read(cx).presence_link.clone();
                self.corporation = Some(data);
                #[cfg(windows)]
                if let Some(page) = self.resume_page.take() {
                    self.navigate(page, window, cx);
                }

                let (notif_settings, notif_accent) = {
                    let session = self.account.read(cx);
                    (session.notifications().clone(), session.accent().color())
                };
                let (tx, rx) = async_channel::unbounded();
                let types_tx_http = tx.clone();
                let api_for_types = api.clone();
                cx.background_spawn(async move {
                    if let Ok(types) = api_for_types.notification_types()
                        && !types.is_empty()
                    {
                        let _ = types_tx_http.try_send(notifications::ServerPush::Hello { types });
                    }
                })
                .detach();
                let client = notifications::NotificationClient::start(
                    cx,
                    api.clone(),
                    notif_settings,
                    notif_accent,
                    presence,
                    move |push| {
                        let _ = tx.try_send(push);
                    },
                );
                let push_task = cx.spawn_in(window, async move |shell, cx| {
                    while let Ok(push) = rx.recv().await {
                        let ok = cx
                            .update(|window, cx| {
                                shell
                                    .update(cx, |this, cx| match push {
                                        notifications::ServerPush::Hello { types } => {
                                            this.account.update(cx, |account, cx| {
                                                account.set_notification_types(types, cx)
                                            });
                                        }
                                        #[cfg(windows)]
                                        notifications::ServerPush::CheckForUpdate => {
                                            this.check_for_update(false, cx);
                                        }
                                        notifications::ServerPush::Invalidate {
                                            resources,
                                            actor_id,
                                            operation_id,
                                        } => {
                                            let own_id = this
                                                .account
                                                .read(cx)
                                                .member()
                                                .map(|m| m.id.as_str());
                                            if actor_id.is_some() && actor_id.as_deref() == own_id {
                                                return;
                                            }
                                            if let Some(data) = &this.corporation {
                                                data.update(cx, |data, cx| {
                                                    data.invalidate(&resources, cx)
                                                });
                                            }
                                            let has =
                                                |key: &str| resources.iter().any(|r| r == key);
                                            if (has("operation_messages") || has("operations"))
                                                && let Some(planning) = &this.planning
                                            {
                                                let visible = this.page == Page::Planning;
                                                planning.update(cx, |planning, cx| {
                                                    planning.on_messages_invalidated(
                                                        operation_id.as_deref(),
                                                        visible,
                                                        window,
                                                        cx,
                                                    )
                                                });
                                            }
                                            let has_bp = has("blueprints");
                                            let has_wish = has("wishlist_bp");
                                            if (has_bp || has_wish)
                                                && let Some(catalog) = &this.catalog
                                            {
                                                let visible = matches!(
                                                    this.page,
                                                    Page::Blueprints | Page::Hangar
                                                );
                                                catalog.update(cx, |catalog, cx| {
                                                    catalog.invalidate_remote(
                                                        has_bp, has_wish, visible, window, cx,
                                                    )
                                                });
                                            }
                                        }
                                        other => {
                                            if let Some(data) = &this.corporation {
                                                data.update(cx, |data, cx| {
                                                    data.presence_push(other, cx)
                                                });
                                            }
                                        }
                                    })
                                    .is_ok()
                            })
                            .unwrap_or(false);
                        if !ok {
                            break;
                        }
                    }
                });
                self.notifications = Some((client, push_task));
            }
            let session = self.account.read(cx);
            let telemetry = session.active_telemetry().cloned();
            let folder = session.game_folder();
            let detection = session.blueprint_detection();
            let notif_settings = session.notifications().clone();
            let notif_accent = session.accent().color();
            if let Some((client, _)) = &self.notifications {
                client.update_preferences(notif_settings, notif_accent);
            }
            if let Some(live) = &self.live_blueprints {
                live.update(cx, |live, cx| {
                    live.sync_telemetry(telemetry.as_ref(), cx);
                    live.watch(folder, detection, cx);
                });
            }
            self.sync_telemetry_prompt(window, cx);
        } else {
            if self.page.has_sheet() && self.corporation.is_some() {
                window.close_sheet(cx);
            }
            self.reset_invitations(window, cx);
            self.reset_telemetry_prompt(window, cx);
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
            self.moderation = None;
            self.members_timer = None;
            self.live_blueprints = None;
            self.notifications = None;
            image_cache::clear(cx);
        }
        cx.notify();
    }

    fn open_blueprint_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Page::Blueprints, window, cx);
        if let Some(catalog) = &self.catalog {
            catalog.update(cx, |catalog, cx| catalog.open_import(window, cx));
        }
    }

    fn navigate(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        // Bloque aussi les accès directs aux pages masquées, hors du dock.
        if page == self.page || !page.is_available_for(self.can_moderate(cx)) {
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
                                // Refresh age labels locally. Poll only on legacy servers or during outages.
                                if !data.read(cx).presence_synced {
                                    data.update(cx, |data, cx| data.load(true, cx));
                                }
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
            let member = member.clone();
            let refinery =
                cx.new(|cx| Refinery::new(data.clone(), &endpoint, member, accent, window, cx));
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
            if page == Page::Moderation
                && self.moderation.is_none()
                && let Some(api) = self.account.read(cx).api().cloned()
            {
                let account = self.account.downgrade();
                let data = data.clone();
                self.moderation =
                    Some(cx.new(|cx| moderation::Moderation::new(api, data, account, window, cx)));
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
                Page::Moderation => Some(View::Members),
                _ => None,
            };
            data.update(cx, |data, cx| data.visit(view, cx));
        }
        cx.notify();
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
            .child(
                self.starfield
                    .render(window, self.account.read(cx).animate_background()),
            );
        #[cfg(windows)]
        if matches!(self.update, updates::State::Applying) {
            return root
                .child(
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child("Préparation de la mise à jour…"),
                )
                .into_any_element();
        }
        let account = self.account.read(cx);
        let member = account
            .member()
            .filter(|_| !account.needs_game_setup())
            .cloned();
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
    fn blueprint_import_offer(&self, cx: &Context<Self>) -> Div {
        card()
            .flex_row()
            .items_center()
            .flex_shrink_0()
            .border_color(rgb(self.account.read(cx).accent().color()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(heading("Tes blueprints déjà acquis"))
                    .child(dashboard::muted(
                        "Analyse tous les journaux disponibles, puis choisis les blueprints à partager avec la corporation.",
                    )),
            )
            .child(
                Button::new("defer-blueprint-import")
                    .ghost()
                    .label("Plus tard")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.account.update(cx, |account, cx| account.dismiss_blueprint_import(cx));
                    })),
            )
            .child(
                Button::new("open-blueprint-import")
                    .primary()
                    .label("Importer mes blueprints")
                    .on_click(cx.listener(|this, _, window, cx| this.open_blueprint_import(window, cx))),
            )
    }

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
            Page::Moderation => self.moderation.as_ref().map_or_else(
                || {
                    card()
                        .child("Chargement de la modération…")
                        .into_any_element()
                },
                |moderation| moderation.clone().into_any_element(),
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
            .when(self.account.read(cx).offers_blueprint_import(), |panel| {
                panel.child(self.blueprint_import_offer(cx))
            })
            .child(content)
    }
}

fn main() {
    #[cfg(windows)]
    {
        if !updates::initialize() {
            return;
        }
        if std::env::args_os().nth(1).as_deref()
            == Some(std::ffi::OsStr::new("--corpo-prepare-ocr"))
        {
            std::process::exit(i32::from(stock_ocr::executable().is_err()));
        }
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
        .with_assets(navigation::AppAssets)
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
                        if let Some(id) = std::env::args().nth(1).and_then(|a| {
                            uuid::Uuid::parse_str(a.strip_prefix("--corpo-migration=")?).ok()
                        }) {
                            window.on_next_frame(move |_, _| {
                                if let Ok(exe) = std::env::current_exe()
                                    && let Some(root) = exe.parent().and_then(|dir| dir.parent())
                                {
                                    let _ = std::fs::write(
                                        root.join(format!("migration-{id}")),
                                        env!("CARGO_PKG_VERSION"),
                                    );
                                }
                            });
                        }
                        shell.resume_page = std::env::args().nth(1).and_then(|a| {
                            a.strip_prefix("--corpo-resume=").and_then(|name| {
                                serde_json::from_value(serde_json::Value::String(name.into())).ok()
                            })
                        });
                        if let Some(id) = std::env::args().nth(2).and_then(|a| {
                            uuid::Uuid::parse_str(a.strip_prefix("--corpo-wait=")?).ok()
                        }) {
                            window.on_next_frame(move |_, _| updates::splash::dismiss(id));
                        }
                        if shell.resume_page.is_none() && shell.account.read(cx).show_intro_videos()
                        {
                            shell.intro = intro::Intro::start(window, cx);
                        }
                        shell.start_updates(window, cx);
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
