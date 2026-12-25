use std::sync::Arc;

mod game_folder;
mod telemetry;

use corpo_core::member_token::{forget_matching_token, read_corpo_token, remember_corpo_token};
use gpui_kit::{
    base::Disableable,
    component::{
        IconName, Sizable,
        button::{Button, ButtonVariants},
        checkbox::Checkbox,
        input::{Input, InputEvent, InputState},
    },
    prelude::FluentBuilder,
    *,
};

use crate::{
    backend::{ApiError, Authenticated, Endpoint, Member, NotificationTypeDef, valid_member_token},
    dashboard::muted,
    notifications,
    theme::{
        Accent, BORDER, HEADING, MUTED, NotificationPosition, NotificationSettings, Preferences,
        card, heading,
    },
};

struct Session {
    member: Member,
    api: Arc<Authenticated>,
}

pub struct Connection {
    preferences: Preferences,
    folder: game_folder::GameFolder,
    telemetry: telemetry::Telemetry,
    pub(crate) journal_status: Option<String>,
    preferences_error: Option<String>,
    backend_input: Entity<InputState>,
    backend_testing: bool,
    backend_notice: Option<(String, bool)>,
    token_input: Entity<InputState>,
    auth_busy: bool,
    auth_error: Option<String>,
    session: Option<Session>,
    configuring: bool,
    notification_types: Vec<NotificationTypeDef>,
    notification_types_open: bool,
    _token_subscription: Subscription,
    _backend_subscription: Subscription,
}

impl Connection {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (preferences, preferences_error) = match Preferences::load() {
            Ok(preferences) => (preferences, None),
            Err(error) => (
                Preferences::default(),
                Some(format!("Impossible de lire les préférences. {error}")),
            ),
        };
        let backend_input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(preferences.endpoint.clone())
                .placeholder("https://corpo-manager-api.exemple.workers.dev")
        });
        let token_input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("Jeton membre")
        });
        let token_subscription =
            cx.subscribe_in(&token_input, window, |this, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.sign_in(window, cx);
                }
            });
        let backend_subscription = cx.subscribe(&backend_input, |this, _, event, cx| {
            if matches!(event, InputEvent::Change) && this.backend_notice.take().is_some() {
                cx.notify();
            }
        });
        Self {
            preferences,
            folder: game_folder::GameFolder::new(window, cx),
            telemetry: telemetry::Telemetry::new(window, cx),
            journal_status: None,
            preferences_error,
            backend_input,
            backend_testing: false,
            backend_notice: None,
            token_input,
            auth_busy: false,
            auth_error: None,
            session: None,
            configuring: false,
            notification_types: notifications::default_notification_types(),
            notification_types_open: false,
            _token_subscription: token_subscription,
            _backend_subscription: backend_subscription,
        }
    }

    pub(crate) fn shares_alert(&self, kind: corpo_core::presence::PlayerAlert) -> bool {
        use corpo_core::presence::PlayerAlert;
        match kind {
            PlayerAlert::Incapacitation => self.preferences.share_incapacitation,
            PlayerAlert::Death => self.preferences.share_death,
        }
    }

    pub fn notifications(&self) -> &NotificationSettings {
        &self.preferences.notifications
    }

    pub fn set_notification_types(
        &mut self,
        types: Vec<NotificationTypeDef>,
        cx: &mut Context<Self>,
    ) {
        if types.is_empty() {
            return;
        }
        let types = notifications::with_local_types(types);
        if self.notification_types != types {
            self.notification_types = types;
            cx.notify();
        }
    }

    #[cfg(windows)]
    pub fn update_options(&self) -> (bool, bool) {
        (
            self.preferences.download_updates,
            self.preferences.install_on_exit,
        )
    }
    #[cfg(windows)]
    pub fn set_update_option(&mut self, download: bool, enabled: bool, cx: &mut Context<Self>) {
        let mut prefs = self.preferences.clone();
        if download {
            prefs.download_updates = enabled
        } else {
            prefs.install_on_exit = enabled
        }
        self.save_preferences(prefs);
        cx.notify();
    }
    #[cfg(windows)]
    pub fn show_intro_videos(&self) -> bool {
        self.preferences.show_intro_videos
    }

    pub fn animate_background(&self) -> bool {
        self.preferences.animate_background
    }

    pub fn accent(&self) -> Accent {
        self.preferences.accent
    }

    pub fn signed_out(&self) -> bool {
        self.session.is_none()
    }

    pub fn member(&self) -> Option<&Member> {
        self.session.as_ref().map(|session| &session.member)
    }

    pub fn api(&self) -> Option<&Arc<Authenticated>> {
        self.session.as_ref().map(|session| &session.api)
    }

    #[cfg(all(test, windows))]
    pub(crate) fn install_test_session(
        &mut self,
        api: Authenticated,
        member: Member,
        cx: &mut Context<Self>,
    ) {
        self.session = Some(Session {
            member,
            api: Arc::new(api),
        });
        cx.notify();
    }

    pub fn endpoint(&self) -> &str {
        &self.preferences.endpoint
    }

    pub fn reject_token(&mut self, api: &Arc<Authenticated>, cx: &mut Context<Self>) {
        if self.api().is_some_and(|current| Arc::ptr_eq(api, current)) {
            self.session = None;
            self.telemetry.stop();
            let _ = forget_matching_token(&self.preferences.endpoint, api.token());
            self.auth_error = Some(ApiError::InvalidToken.message());
            cx.notify();
        }
    }

    pub fn sign_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.telemetry.stop();
        let session = self.session.take();
        self.auth_error = None;
        self.configuring = false;
        if let Some(Session { api, .. }) = session {
            self.auth_error = forget_matching_token(&self.preferences.endpoint, api.token())
                .err()
                .map(|error| format!("Impossible d’effacer le jeton mémorisé. {error}"));
        }
        self.focus_token(window, cx);
        cx.notify();
    }

    pub(crate) fn focus_token(&self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.preferences.endpoint.is_empty() {
            self.token_input.read(cx).focus_handle(cx).focus(window, cx);
        }
    }

    pub fn restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.preferences.endpoint.is_empty() {
            return;
        }
        let url = self.preferences.endpoint.clone();
        let endpoint = match Endpoint::parse(&url) {
            Ok(endpoint) => endpoint,
            Err(error) => {
                self.auth_error = Some(error);
                cx.notify();
                return;
            }
        };
        self.focus_token(window, cx);
        self.start_auth(cx, move || {
            let Some(token) = read_corpo_token(&url)? else {
                return Ok(None);
            };
            let api = Arc::new(Authenticated::new(endpoint, token)?);
            match api.member() {
                Ok(member) => Ok(Some(Session { member, api })),
                Err(ApiError::InvalidToken) => {
                    forget_matching_token(&url, api.token())?;
                    Err(ApiError::InvalidToken.message())
                }
                Err(error) => Err(error.message()),
            }
        });
    }

    fn sign_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.auth_busy || self.configuring || !self.signed_out() {
            return;
        }
        let token = self.token_input.read(cx).value().trim().to_owned();
        if !valid_member_token(&token) {
            self.auth_error = Some("Vérifie le format de ton jeton membre.".into());
            cx.notify();
            return;
        }
        let url = self.preferences.endpoint.clone();
        let endpoint = match Endpoint::parse(&url) {
            Ok(endpoint) => endpoint,
            Err(error) => {
                self.auth_error = Some(error);
                cx.notify();
                return;
            }
        };
        self.token_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.start_auth(cx, move || {
            let api = Arc::new(Authenticated::new(endpoint, token)?);
            let member = api.member().map_err(ApiError::message)?;
            remember_corpo_token(&url, api.token()).map_err(|error| {
                format!("Connexion vérifiée, mais impossible de mémoriser le jeton. {error}")
            })?;
            Ok(Some(Session { member, api }))
        });
    }

    fn start_auth(
        &mut self,
        cx: &mut Context<Self>,
        authenticate: impl FnOnce() -> Result<Option<Session>, String> + Send + 'static,
    ) {
        self.auth_busy = true;
        self.auth_error = None;
        let task = cx.background_spawn(async move { authenticate() });
        cx.spawn(async move |connection, cx| {
            let result = task.await;
            let _ = connection.update(cx, |this, cx| {
                this.auth_busy = false;
                match result {
                    Ok(session) => {
                        this.session = session;
                        if this.session.is_some() {
                            this.restore_telemetry(cx);
                        }
                    }
                    Err(error) => this.auth_error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn configure_backend(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.configuring = true;
        self.backend_notice = None;
        self.token_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        let endpoint = self.preferences.endpoint.clone();
        self.backend_input.update(cx, |input, cx| {
            input.set_value(endpoint, window, cx);
            input.focus_handle(cx).focus(window, cx);
        });
        cx.notify();
    }

    fn test_backend(&mut self, cx: &mut Context<Self>) {
        if self.backend_testing {
            return;
        }
        let endpoint = match Endpoint::parse(self.backend_input.read(cx).value().trim()) {
            Ok(endpoint) => endpoint,
            Err(error) => {
                self.backend_notice = Some((error, true));
                cx.notify();
                return;
            }
        };
        self.backend_testing = true;
        self.backend_notice = None;
        let task = cx.background_spawn(async move { endpoint.probe() });
        cx.spawn(async move |connection, cx| {
            let result = task.await;
            let _ = connection.update(cx, |this, cx| {
                this.backend_testing = false;
                this.backend_notice = Some(match result {
                    Ok(version) => (
                        format!(
                            "Corpo Manager API v{version} prête. Enregistre l’URL pour l’utiliser."
                        ),
                        false,
                    ),
                    Err(error) => (error, true),
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn save_endpoint(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.backend_testing {
            return;
        }
        let url = self.backend_input.read(cx).value().trim().to_owned();
        if !url.is_empty()
            && let Err(error) = Endpoint::parse(&url)
        {
            self.backend_notice = Some((error, true));
            cx.notify();
            return;
        }
        let mut preferences = self.preferences.clone();
        let changed = preferences.endpoint != url;
        preferences.endpoint = url;
        if self.save_preferences(preferences) {
            let message = if self.preferences.endpoint.is_empty() {
                "URL du backend effacée."
            } else {
                "URL du backend enregistrée."
            };
            self.backend_notice = Some((message.into(), false));
            if changed {
                self.session = None;
                self.telemetry.stop();
                self.auth_error = None;
                self.restore(window, cx);
            }
            if self.configuring {
                self.configuring = false;
                self.focus_token(window, cx);
            }
        }
        cx.notify();
    }

    fn save_preferences(&mut self, preferences: Preferences) -> bool {
        match preferences.save() {
            Ok(()) => {
                self.preferences = preferences;
                self.preferences_error = None;
                true
            }
            Err(error) => {
                self.preferences_error =
                    Some(format!("Impossible d’enregistrer les préférences. {error}"));
                false
            }
        }
    }

    fn login(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .size_full()
            .justify_center()
            .items_center()
            .child(
                card()
                    .w(px(448.))
                    .p_8()
                    .gap_4()
                    .shadow_lg()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .size(px(44.))
                                    .rounded(px(12.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .bg(rgb(self.accent().color()))
                                    .text_color(rgb(crate::theme::BACKGROUND))
                                    .font_family("Orbitron")
                                    .font_weight(FontWeight::BOLD)
                                    .child("CM"),
                            )
                            .child(heading("Corpo Manager").text_size(px(25.))),
                    )
                    .child(
                        div()
                            .text_color(rgb(MUTED))
                            .child("Accède à l’espace partagé de ta corporation."),
                    )
                    .when(!self.preferences.endpoint.is_empty(), |form| {
                        form.child(heading("Jeton membre").text_sm())
                            .child(
                                Input::new(&self.token_input)
                                    .accessibility_id("account.token")
                                    .disabled(self.auth_busy),
                            )
                            .child(
                                Button::new("sign-in")
                                    .primary()
                                    .label(if self.auth_busy {
                                        "Connexion…"
                                    } else {
                                        "Se connecter"
                                    })
                                    .disabled(self.auth_busy)
                                    .on_click(
                                        cx.listener(|this, _, window, cx| this.sign_in(window, cx)),
                                    ),
                            )
                    })
                    .when(self.preferences.endpoint.is_empty(), |form| {
                        form.child(div().text_color(rgb(MUTED)).child(
                            "Configure l’URL du serveur dans les paramètres pour te connecter.",
                        ))
                    })
                    .children(
                        self.auth_error
                            .iter()
                            .chain(self.preferences_error.iter())
                            .map(|message| notice("session-error", message, true)),
                    )
                    .child(
                        Button::new("configure-backend")
                            .ghost()
                            .label("Configurer le serveur")
                            .disabled(self.auth_busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.configure_backend(window, cx)
                            })),
                    ),
            )
    }

    fn backend_settings(&self, cx: &mut Context<Self>) -> Div {
        card()
            .min_w_0()
            .child(heading("Serveur backend"))
            .child("URL du serveur")
            .child(
                Input::new(&self.backend_input)
                    .w_full()
                    .accessibility_id("settings.endpoint")
                    .disabled(self.backend_testing),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        Button::new("save-endpoint")
                            .primary()
                            .label("Enregistrer")
                            .disabled(self.backend_testing)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.save_endpoint(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("test-endpoint")
                            .ghost()
                            .label(if self.backend_testing {
                                "Test en cours…"
                            } else {
                                "Tester la connexion"
                            })
                            .disabled(self.backend_testing)
                            .on_click(cx.listener(|this, _, _, cx| this.test_backend(cx))),
                    ),
            )
            .children(
                self.backend_notice
                    .iter()
                    .map(|(message, error)| notice("backend-notice", message, *error)),
            )
            .children(
                self.preferences_error
                    .iter()
                    .map(|message| notice("preferences-error", message, true)),
            )
    }

    fn appearance(&self, cx: &mut Context<Self>) -> impl IntoElement {
        card()
            .flex_1()
            .min_w_0()
            .child(heading("Apparence"))
            .child("Couleur d’accent")
            .child(div().flex().gap_2().children(Accent::ALL.map(|accent| {
                let active = self.accent() == accent;
                Button::new(accent.label())
                    .ghost()
                    .accessibility_label(accent.label())
                    .toggled(active)
                    .p_1()
                    .size(px(34.0))
                    .rounded_full()
                    .tooltip(accent.label())
                    .child(
                        div()
                            .size(px(24.0))
                            .rounded_full()
                            .bg(rgb(accent.color()))
                            .when(active, |swatch| {
                                swatch.border_2().border_color(rgb(HEADING))
                            }),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let mut preferences = this.preferences.clone();
                        preferences.accent = accent;
                        this.save_preferences(preferences);
                        cx.notify();
                    }))
            })))
            .child(div().text_color(rgb(MUTED)).child(self.accent().label()))
            .child(
                Checkbox::new("settings-intro-videos")
                    .label("Afficher les vidéos d'intro au démarrage (AI slop)")
                    .checked(self.preferences.show_intro_videos)
                    .on_click(cx.listener(|this, checked, _, cx| {
                        let mut preferences = this.preferences.clone();
                        preferences.show_intro_videos = *checked;
                        this.save_preferences(preferences);
                        cx.notify();
                    })),
            )
            .child(
                Checkbox::new("settings-background-animation")
                    .label("Animation de fond")
                    .checked(self.preferences.animate_background)
                    .on_click(cx.listener(|this, checked, _, cx| {
                        let mut preferences = this.preferences.clone();
                        preferences.animate_background = *checked;
                        this.save_preferences(preferences);
                        cx.notify();
                    })),
            )
    }

    fn notifications_settings(&self, cx: &mut Context<Self>) -> Div {
        let settings = &self.preferences.notifications;
        let active_duration = settings.clamped_duration_secs();
        let enabled_count = self
            .notification_types
            .iter()
            .filter(|item| settings.is_type_enabled(&item.id))
            .count();
        let total_count = self.notification_types.len();

        card()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(heading("Notifications"))
                    .child(
                        Button::new("settings-test-notification")
                            .ghost()
                            .small()
                            .label("Tester une notification")
                            .on_click(cx.listener(|this, _, _, _| {
                                notifications::show_test_notification(
                                    &this.preferences.notifications,
                                    this.accent().color(),
                                );
                            })),
                    ),
            )
            .child(muted(
                "Les alertes de la corporation s’affichent en temps réel par-dessus le jeu sans voler le focus.",
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_4()
                    .child(
                        Checkbox::new("settings-notif-popup")
                            .label("Afficher la popup de notification")
                            .checked(settings.popup_enabled)
                            .on_click(cx.listener(|this, checked, _, cx| {
                                let mut preferences = this.preferences.clone();
                                preferences.notifications.popup_enabled = *checked;
                                this.save_preferences(preferences);
                                cx.notify();
                            })),
                    )
                    .child(
                        Checkbox::new("settings-notif-sound")
                            .label("Activer le son des notifications")
                            .checked(settings.sound_enabled)
                            .on_click(cx.listener(|this, checked, _, cx| {
                                let mut preferences = this.preferences.clone();
                                preferences.notifications.sound_enabled = *checked;
                                this.save_preferences(preferences);
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().text_sm().text_color(rgb(HEADING)).child("Position à l’écran"))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .children(NotificationPosition::ALL.map(|position| {
                                let selected = settings.position == position;
                                let button = Button::new(SharedString::from(format!(
                                    "settings-notif-pos-{}",
                                    position.label()
                                )))
                                .small()
                                .label(position.label())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let mut preferences = this.preferences.clone();
                                    preferences.notifications.position = position;
                                    this.save_preferences(preferences);
                                    cx.notify();
                                }));
                                if selected {
                                    button.primary()
                                } else {
                                    button.ghost()
                                }
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().text_sm().text_color(rgb(HEADING)).child("Durée d’affichage"))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .children(NotificationSettings::DURATIONS.map(|secs| {
                                let selected = active_duration == secs;
                                let button = Button::new(SharedString::from(format!(
                                    "settings-notif-dur-{secs}"
                                )))
                                .small()
                                .label(format!("{secs} s"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let mut preferences = this.preferences.clone();
                                    preferences.notifications.duration_secs = secs;
                                    this.save_preferences(preferences);
                                    cx.notify();
                                }));
                                if selected {
                                    button.primary()
                                } else {
                                    button.ghost()
                                }
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .rounded(px(10.))
                    .border_1()
                    .border_color(rgba(BORDER))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(HEADING))
                                            .child("Types de notifications"),
                                    )
                                    .child(muted(format!(
                                        "{enabled_count}/{total_count} actifs"
                                    ))),
                            )
                            .child(
                                Button::new("settings-toggle-notif-types")
                                    .ghost()
                                    .small()
                                    .icon(if self.notification_types_open {
                                        IconName::ChevronDown
                                    } else {
                                        IconName::ChevronRight
                                    })
                                    .accessibility_label(if self.notification_types_open {
                                        "Replier les types de notifications"
                                    } else {
                                        "Déployer les types de notifications"
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.notification_types_open =
                                            !this.notification_types_open;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .when(self.notification_types_open, |panel| {
                        panel.children(self.notification_types.iter().map(|item| {
                            let id = item.id.clone();
                            let enabled = settings.is_type_enabled(&item.id);
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .pt_1()
                                .child(
                                    Checkbox::new(SharedString::from(format!(
                                        "settings-notif-type-{}",
                                        item.id
                                    )))
                                    .label(item.label.clone())
                                    .checked(enabled)
                                    .on_click(cx.listener(move |this, checked, _, cx| {
                                        let mut preferences = this.preferences.clone();
                                        preferences
                                            .notifications
                                            .set_type_enabled(&id, *checked);
                                        this.save_preferences(preferences);
                                        cx.notify();
                                    })),
                                )
                                .when(!item.description.trim().is_empty(), |row| {
                                    row.child(
                                        div()
                                            .pl_6()
                                            .text_xs()
                                            .text_color(rgb(MUTED))
                                            .child(item.description.clone()),
                                    )
                                })
                        }))
                    }),
            )
    }
}

impl Render for Connection {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.configuring {
            div()
                .flex()
                .size_full()
                .justify_center()
                .items_center()
                .child(
                    self.backend_settings(cx).w(px(520.0)).p_6().child(
                        Button::new("back-to-login")
                            .ghost()
                            .label("Retour à la connexion")
                            .disabled(self.backend_testing)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.configuring = false;
                                this.focus_token(window, cx);
                                cx.notify();
                            })),
                    ),
                )
                .into_any_element()
        } else if self.needs_game_setup() {
            div()
                .flex()
                .size_full()
                .justify_center()
                .items_center()
                .child(self.star_citizen_settings(cx).w(px(560.)).p_6().shadow_lg())
                .into_any_element()
        } else if self.api().is_some() {
            div()
                .id("settings-scroll")
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .gap_3()
                .overflow_y_scroll()
                .child(
                    div()
                        .flex()
                        .gap_3()
                        .items_start()
                        .child(self.backend_settings(cx).flex_1())
                        .child(self.appearance(cx)),
                )
                .child(self.star_citizen_settings(cx))
                .child(self.telemetry_settings(cx))
                .child(self.notifications_settings(cx))
                .child(
                    card()
                        .child(heading("À propos"))
                        .child(format!(
                            "Corpo Manager v{} · GPUI",
                            env!("CARGO_PKG_VERSION")
                        ))
                        .child(muted(
                            "Catalogue, vaisseaux, prix UEX et actualités · Star Citizen Wiki",
                        ))
                        .child(muted("Fiches 3D · RSI Holoviewer"))
                        .child(muted("Données partagées · Cloudflare Workers et SQLite")),
                )
                .into_any_element()
        } else {
            self.login(cx).into_any_element()
        }
    }
}

fn notice(id: &'static str, message: &str, error: bool) -> impl IntoElement + Styled {
    div()
        .id(id)
        .role(if error { Role::Alert } else { Role::Status })
        .aria_label(message.to_owned())
        .text_color(rgb(if error { 0xff5d6c } else { MUTED }))
        .child(message.to_owned())
}
