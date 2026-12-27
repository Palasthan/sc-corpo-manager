use std::{collections::BTreeSet, sync::Arc};

use gpui_kit::{
    base::Disableable,
    component::{
        Sizable,
        button::{Button, ButtonVariants},
        checkbox::Checkbox,
        input::{Input, InputEvent, InputState},
    },
    prelude::FluentBuilder,
    *,
};
use uuid::Uuid;

use crate::{
    backend::{
        ApiError, Authenticated, CreatedMemberResponse, Member, MemberRole,
        ModerationNotifyRequest, NotificationEvent,
    },
    connection::Connection,
    corporation::Corporation,
    dashboard::muted,
    notifications,
    theme::{BORDER, HEADING, MUTED, TEXT, card, heading},
};

const COLOR_PRESETS: [(&str, Option<(&str, u32)>); 8] = [
    ("Accent", None),
    ("Cyan", Some(("#51d8e6", 0x51d8e6))),
    ("Ambre", Some(("#ffb020", 0xffb020))),
    ("Violet", Some(("#ae95ff", 0xae95ff))),
    ("Vert", Some(("#3ddc97", 0x3ddc97))),
    ("Rose", Some(("#ff5da2", 0xff5da2))),
    ("Rouge", Some(("#ff5d6c", 0xff5d6c))),
    ("Bleu", Some(("#60a5fa", 0x60a5fa))),
];

const FEATURED_LUCIDE_ICONS: &[&str] = &[
    "megaphone",
    "bell",
    "bell-ring",
    "shield",
    "shield-alert",
    "rocket",
    "triangle-alert",
    "flame",
    "star",
    "trophy",
    "swords",
    "target",
    "radio",
    "sparkles",
    "flag",
    "calendar",
    "coins",
    "gem",
    "wrench",
    "heart-pulse",
    "skull",
    "info",
    "zap",
    "radar",
    "compass",
    "crown",
    "gift",
    "map-pin",
    "users",
    "crosshair",
];

const MAX_DISPLAYED_ICONS: usize = 48;

pub struct Moderation {
    api: Arc<Authenticated>,
    data: Entity<Corporation>,
    account: WeakEntity<Connection>,
    title_input: Entity<InputState>,
    body_input: Entity<InputState>,
    color_hex_input: Entity<InputState>,
    icon_search_input: Entity<InputState>,
    new_member_handle_input: Entity<InputState>,
    new_member_display_input: Entity<InputState>,
    creating_member: bool,
    created_member: Option<CreatedMemberResponse>,
    create_member_feedback: Option<(String, bool)>,
    member_search_input: Entity<InputState>,
    selected_color: Option<String>,
    selected_icon: Option<String>,
    /// `Some(sound_name)` or `None` for silent.
    selected_sound: Option<String>,
    all_members: bool,
    selected_member_ids: BTreeSet<String>,
    sending: bool,
    sending_update: bool,
    update_feedback: Option<(String, bool)>,
    notify_feedback: Option<(String, bool)>,
    updating_role_id: Option<String>,
    role_feedback: Option<(String, bool)>,
    _subscriptions: Vec<Subscription>,
}

impl Moderation {
    pub fn new(
        api: Arc<Authenticated>,
        data: Entity<Corporation>,
        account: WeakEntity<Connection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let title_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Ex. Départ flotte Pyro dans 10 min")
        });
        let body_input = cx
            .new(|cx| InputState::new(window, cx).placeholder("Détails de l’annonce (optionnel)…"));
        let color_hex_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("#RRGGBB (optionnel)"));
        let icon_search_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Rechercher une icône Lucide (ex. megaphone, bell, rocket, alert)…")
        });
        let new_member_handle_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Ex. NovaPilot (sans espaces)"));
        let new_member_display_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Par défaut, le handle"));
        let member_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Filtrer un membre…"));

        let mut subscriptions = Vec::new();
        for input in [
            &title_input,
            &body_input,
            &icon_search_input,
            &member_search_input,
        ] {
            subscriptions.push(cx.subscribe(input, |this, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    this.notify_feedback = None;
                    cx.notify();
                }
            }));
        }
        for input in [&new_member_handle_input, &new_member_display_input] {
            subscriptions.push(
                cx.subscribe_in(input, window, |this, _, event, window, cx| match event {
                    InputEvent::Change => {
                        this.create_member_feedback = None;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => this.create_member(window, cx),
                    _ => {}
                }),
            );
        }
        subscriptions.push(cx.subscribe(&color_hex_input, |this, input, event, cx| {
            if matches!(event, InputEvent::Change) {
                let raw = input.read(cx).value().trim().to_owned();
                if raw.is_empty() {
                    this.selected_color = None;
                } else if valid_hex_color(&raw) {
                    this.selected_color = Some(raw.to_ascii_lowercase());
                }
                cx.notify();
            }
        }));
        subscriptions.push(cx.observe(&data, |_, _, cx| cx.notify()));

        Self {
            api,
            data,
            account,
            title_input,
            body_input,
            color_hex_input,
            icon_search_input,
            new_member_handle_input,
            new_member_display_input,
            creating_member: false,
            created_member: None,
            create_member_feedback: None,
            member_search_input,
            selected_color: None,
            selected_icon: Some("megaphone".into()),
            selected_sound: Some("03-balise".into()),
            all_members: true,
            selected_member_ids: BTreeSet::new(),
            sending: false,
            sending_update: false,
            update_feedback: None,
            notify_feedback: None,
            updating_role_id: None,
            role_feedback: None,
            _subscriptions: subscriptions,
        }
    }

    fn current_member(&self, cx: &App) -> Option<Member> {
        let base = self.account.upgrade()?.read(cx).member()?.clone();
        if let Some(live) = self
            .data
            .read(cx)
            .members
            .as_ref()
            .and_then(|s| s.rows.iter().find(|m| m.id == base.id))
        {
            Some(live.clone())
        } else {
            Some(base)
        }
    }

    fn effective_color_hex(&self, cx: &App) -> Result<Option<String>, String> {
        let raw = self.color_hex_input.read(cx).value().trim().to_owned();
        if !raw.is_empty() {
            if valid_hex_color(&raw) {
                return Ok(Some(raw.to_ascii_lowercase()));
            }
            return Err("Couleur personnalisée invalide (format attendu : #RRGGBB).".into());
        }
        Ok(self.selected_color.clone())
    }

    fn preview_color_rgb(&self, cx: &App) -> u32 {
        let fallback = self
            .account
            .upgrade()
            .map_or(0x51d8e6, |a| a.read(cx).accent().color());
        let hex = self.effective_color_hex(cx).ok().flatten();
        notifications::parse_hex_color(hex.as_deref(), fallback)
    }

    fn filtered_icons(&self, cx: &App) -> (Vec<&'static str>, usize) {
        let all = notifications::available_lucide_icons();
        let query = self
            .icon_search_input
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();
        if query.is_empty() {
            let featured: Vec<&'static str> = FEATURED_LUCIDE_ICONS
                .iter()
                .filter_map(|name| all.binary_search_by(|item| item.as_str().cmp(name)).ok())
                .map(|idx| all[idx].as_str())
                .collect();
            return (featured, all.len());
        }
        let mut exact_prefix = Vec::new();
        let mut contains = Vec::new();
        for item in all {
            if item.starts_with(&query) {
                exact_prefix.push(item.as_str());
            } else if item.contains(&query) {
                contains.push(item.as_str());
            }
        }
        let total = exact_prefix.len() + contains.len();
        let results = exact_prefix
            .into_iter()
            .chain(contains)
            .take(MAX_DISPLAYED_ICONS)
            .collect();
        (results, total)
    }

    fn test_overlay_locally(&mut self, cx: &mut Context<Self>) {
        let Some(account) = self.account.upgrade() else {
            return;
        };
        let color = match self.effective_color_hex(cx) {
            Ok(color) => color,
            Err(err) => {
                self.notify_feedback = Some((err, true));
                cx.notify();
                return;
            }
        };
        let author = self
            .current_member(cx)
            .map(|m| m.display_name)
            .unwrap_or_else(|| "Modération".into());
        let title = self.title_input.read(cx).value().trim().to_owned();
        let body = self.body_input.read(cx).value().trim().to_owned();
        let event = NotificationEvent {
            check_for_update: false,
            id: format!("mod_preview_{}", Uuid::new_v4()),
            category: "announcement".into(),
            badge: format!("Annonce · {author}"),
            title: if title.is_empty() {
                "Aperçu de ton annonce".into()
            } else {
                title
            },
            body: if body.is_empty() {
                "Voici comment les membres verront cette notification en jeu.".into()
            } else {
                body
            },
            color,
            sound: self.selected_sound.is_some(),
            sound_name: self.selected_sound.clone(),
            image_url: None,
            icon: self.selected_icon.clone(),
        };
        let session = account.read(cx);
        notifications::show_preview_notification(
            &event,
            session.notifications(),
            session.accent().color(),
        );
    }

    fn send_notification(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sending {
            return;
        }
        let title = self.title_input.read(cx).value().trim().to_owned();
        if title.is_empty() {
            self.notify_feedback = Some(("Saisis un titre pour la notification.".into(), true));
            cx.notify();
            return;
        }
        let color = match self.effective_color_hex(cx) {
            Ok(color) => color,
            Err(err) => {
                self.notify_feedback = Some((err, true));
                cx.notify();
                return;
            }
        };
        let member_ids = if self.all_members {
            None
        } else {
            let ids: Vec<String> = self.selected_member_ids.iter().cloned().collect();
            if ids.is_empty() {
                self.notify_feedback = Some((
                    "Sélectionne au moins un membre ou choisis Toute la corporation.".into(),
                    true,
                ));
                cx.notify();
                return;
            }
            Some(ids)
        };
        let body = self.body_input.read(cx).value().trim().to_owned();
        let request = ModerationNotifyRequest {
            title,
            body,
            color,
            icon: self.selected_icon.clone(),
            sound: self.selected_sound.clone(),
            member_ids,
        };

        self.sending = true;
        self.notify_feedback = None;
        let api = self.api.clone();
        let task = cx.background_spawn(async move { api.send_moderation_notification(&request) });
        let window_handle = window.window_handle();
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                this.sending = false;
                match result {
                    Ok(res) => {
                        let msg = if res.delivered == 0 {
                            "Notification envoyée (aucun membre actuellement connecté en temps réel).".into()
                        } else if res.delivered == 1 {
                            "Notification envoyée à 1 session connectée.".into()
                        } else {
                            format!("Notification envoyée à {} sessions connectées.", res.delivered)
                        };
                        this.notify_feedback = Some((msg, false));
                        let _ = window_handle.update(cx, |_, window, cx| {
                            this.title_input
                                .update(cx, |input, cx| input.set_value("", window, cx));
                            this.body_input
                                .update(cx, |input, cx| input.set_value("", window, cx));
                        });
                    }
                    Err(ApiError::InvalidToken) => {
                        if let Some(account) = this.account.upgrade() {
                            account.update(cx, |account, cx| account.reject_token(&this.api, cx));
                        }
                    }
                    Err(error) => {
                        this.notify_feedback = Some((error.message(), true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn create_member(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.creating_member {
            return;
        }
        let handle = self
            .new_member_handle_input
            .read(cx)
            .value()
            .trim()
            .to_owned();
        if handle.is_empty() {
            self.create_member_feedback = Some((
                "Saisis le handle Corpo Manager du nouveau membre.".into(),
                true,
            ));
            cx.notify();
            return;
        }
        if handle.chars().any(char::is_whitespace) {
            self.create_member_feedback =
                Some(("Le handle ne doit pas contenir d’espaces.".into(), true));
            cx.notify();
            return;
        }
        let display_name = self
            .new_member_display_input
            .read(cx)
            .value()
            .trim()
            .to_owned();

        self.creating_member = true;
        self.create_member_feedback = None;
        let api = self.api.clone();
        let task = cx.background_spawn(async move {
            api.create_member(
                &handle,
                (!display_name.is_empty()).then_some(display_name.as_str()),
            )
        });
        let window_handle = window.window_handle();
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                this.creating_member = false;
                match result {
                    Ok(created) => {
                        let summary = format!(
                            "Membre {} (@{}) créé. Copie son jeton maintenant pour le lui transmettre.",
                            created.member.display_name, created.member.handle
                        );
                        this.data.update(cx, |data, cx| {
                            data.apply_member_role(created.member.clone(), cx)
                        });
                        this.created_member = Some(created);
                        this.create_member_feedback = Some((summary, false));
                        let _ = window_handle.update(cx, |_, window, cx| {
                            this.new_member_handle_input
                                .update(cx, |input, cx| input.set_value("", window, cx));
                            this.new_member_display_input
                                .update(cx, |input, cx| input.set_value("", window, cx));
                        });
                    }
                    Err(ApiError::InvalidToken) => {
                        if let Some(account) = this.account.upgrade() {
                            account.update(cx, |account, cx| account.reject_token(&this.api, cx));
                        }
                    }
                    Err(error) => {
                        this.create_member_feedback = Some((error.message(), true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn notify_client_update(&mut self, cx: &mut Context<Self>) {
        if self.sending_update || !self.current_member(cx).is_some_and(|m| m.role.is_admin()) {
            return;
        }
        self.sending_update = true;
        self.update_feedback = None;
        let api = self.api.clone();
        let task = cx.background_spawn(async move { api.request_client_update() });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                this.sending_update = false;
                this.update_feedback = match result {
                    Ok(response) => Some((
                        match response.delivered {
                            0 => "Aucune session connectée.".into(),
                            1 => "Demande envoyée à 1 session connectée.".into(),
                            n => format!("Demande envoyée à {n} sessions connectées."),
                        },
                        false,
                    )),
                    Err(ApiError::InvalidToken) => {
                        if let Some(account) = this.account.upgrade() {
                            account.update(cx, |account, cx| account.reject_token(&this.api, cx));
                        }
                        None
                    }
                    Err(error) => Some((error.message(), true)),
                };
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn render_client_update(&self, cx: &Context<Self>) -> Div {
        card().flex_shrink_0()
            .child(heading("Administration · Mise à jour de Corpo Manager"))
            .child(muted("Les clients connectés vérifient la dernière version stable et la téléchargent selon leurs réglages. Les versions compatibles affichent une notification quand la mise à jour est prête à installer."))
            .child(div().child(
                Button::new("mod-notify-client-update")
                    .primary()
                    .label(if self.sending_update { "Envoi en cours…" } else { "Notifier tous les clients connectés" })
                    .disabled(self.sending_update)
                    .on_click(cx.listener(|this, _, _, cx| this.notify_client_update(cx))),
            ))
            .children(self.update_feedback.iter().map(|(msg, error)| {
                status_banner("mod-client-update-feedback", msg, *error)
            }))
    }

    fn change_member_role(&mut self, member_id: String, role: MemberRole, cx: &mut Context<Self>) {
        if self.updating_role_id.is_some() {
            return;
        }
        self.updating_role_id = Some(member_id.clone());
        self.role_feedback = None;
        let api = self.api.clone();
        let task = cx.background_spawn(async move { api.set_member_role(&member_id, role) });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                this.updating_role_id = None;
                match result {
                    Ok(updated) => {
                        let verb = if updated.role == MemberRole::Moderator {
                            "est maintenant modérateur."
                        } else {
                            "n’est plus modérateur."
                        };
                        this.role_feedback =
                            Some((format!("{} {verb}", updated.display_name), false));
                        this.data
                            .update(cx, |data, cx| data.apply_member_role(updated, cx));
                    }
                    Err(ApiError::InvalidToken) => {
                        if let Some(account) = this.account.upgrade() {
                            account.update(cx, |account, cx| account.reject_token(&this.api, cx));
                        }
                    }
                    Err(error) => {
                        this.role_feedback = Some((error.message(), true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn render_preview(&self, author: &str, cx: &Context<Self>) -> Div {
        let accent_rgb = self.preview_color_rgb(cx);
        let title_raw = self.title_input.read(cx).value().trim().to_owned();
        let body_raw = self.body_input.read(cx).value().trim().to_owned();
        let title = if title_raw.is_empty() {
            "Titre de l’annonce".to_owned()
        } else {
            title_raw
        };
        let badge = format!("ANNONCE · {}", author.to_uppercase());

        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("Aperçu en jeu"),
            )
            .child(
                div()
                    .w(px(if self.selected_icon.is_some() {
                        376.
                    } else {
                        340.
                    }))
                    .max_w_full()
                    .p_3()
                    .rounded(px(12.))
                    .bg(rgb(0x141e2b))
                    .border_1()
                    .border_color(rgb(0x38506b))
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .w(px(4.))
                            .h(px(54.))
                            .rounded_full()
                            .flex_shrink_0()
                            .bg(rgb(accent_rgb)),
                    )
                    .when_some(self.selected_icon.clone(), |row, icon_name| {
                        row.child(
                            div()
                                .size(px(52.))
                                .flex_shrink_0()
                                .rounded(px(10.))
                                .bg(rgb(0x0d1520))
                                .border_1()
                                .border_color(rgb(0x283b52))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    svg()
                                        .path(format!("icons/{icon_name}.svg"))
                                        .size(px(30.))
                                        .text_color(rgb(accent_rgb)),
                                ),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(accent_rgb))
                                    .child(badge),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(HEADING))
                                    .child(title),
                            )
                            .when(!body_raw.is_empty(), |col| {
                                col.child(div().text_xs().text_color(rgb(TEXT)).child(body_raw))
                            }),
                    ),
            )
    }

    fn render_notification_composer(
        &self,
        author: &str,
        members: &[Member],
        cx: &mut Context<Self>,
    ) -> Div {
        let accent_rgb = self.preview_color_rgb(cx);
        let (icons, total_icons) = self.filtered_icons(cx);
        let search_empty = self.icon_search_input.read(cx).value().trim().is_empty();
        let sounds = notifications::available_sound_names();

        card()
            .child(heading("Créer une notification"))
            .child(muted(
                "Envoie une annonce personnalisée en temps réel aux membres ayant l’application ouverte.",
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().text_sm().text_color(rgb(HEADING)).child("Titre"))
                    .child(Input::new(&self.title_input).disabled(self.sending))
                    .child(div().text_sm().text_color(rgb(HEADING)).child("Texte"))
                    .child(Input::new(&self.body_input).disabled(self.sending)),
            )
            // Couleur
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().text_sm().text_color(rgb(HEADING)).child("Couleur"))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .children(COLOR_PRESETS.iter().map(|(label, hex_opt)| {
                                let is_selected = match hex_opt {
                                    None => {
                                        self.selected_color.is_none()
                                            && self.color_hex_input.read(cx).value().trim().is_empty()
                                    }
                                    Some((hex, _)) => {
                                        self.selected_color.as_deref() == Some(*hex)
                                    }
                                };
                                let swatch_rgb = hex_opt
                                    .map(|(_, rgb_val)| rgb_val)
                                    .unwrap_or(accent_rgb);
                                let hex_owned = hex_opt.map(|(h, _)| (*h).to_owned());
                                let btn = Button::new(SharedString::from(format!(
                                    "mod-color-{label}"
                                )))
                                .small()
                                .tooltip(*label)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.selected_color = hex_owned.clone();
                                    this.color_hex_input.update(cx, |input, cx| {
                                        input.set_value("", window, cx);
                                    });
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .child(
                                            div()
                                                .size(px(12.))
                                                .rounded_full()
                                                .bg(rgb(swatch_rgb)),
                                        )
                                        .child(*label),
                                );
                                if is_selected {
                                    btn.primary()
                                } else {
                                    btn.ghost()
                                }
                            }))
                            .child(
                                div()
                                    .w(px(145.))
                                    .child(Input::new(&self.color_hex_input).disabled(self.sending)),
                            ),
                    ),
            )
            // Icône Lucide
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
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
                                            .text_color(rgb(HEADING))
                                            .child("Icône (Lucide Icons)"),
                                    )
                                    .child(muted(match &self.selected_icon {
                                        Some(name) => format!("Sélectionnée : {name}"),
                                        None => "Aucune icône".into(),
                                    })),
                            )
                            .child(
                                Button::new("mod-icon-none")
                                    .small()
                                    .label("Sans icône")
                                    .when(self.selected_icon.is_none(), ButtonVariants::primary)
                                    .when(self.selected_icon.is_some(), ButtonVariants::ghost)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.selected_icon = None;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(Input::new(&self.icon_search_input).disabled(self.sending))
                    .child(muted(if search_empty {
                        format!(
                            "Suggestions rapides · tape un mot-clé pour chercher parmi {total_icons} icônes Lucide"
                        )
                    } else if total_icons == 0 {
                        "Aucune icône Lucide ne correspond à cette recherche.".into()
                    } else if total_icons > icons.len() {
                        format!(
                            "{} icônes affichées sur {total_icons} résultats — affine ta recherche",
                            icons.len()
                        )
                    } else {
                        format!("{total_icons} icône(s) trouvée(s)")
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_1()
                            .p_2()
                            .rounded(px(10.))
                            .border_1()
                            .border_color(rgba(BORDER))
                            .bg(rgb(0x0d1520))
                            .children(icons.into_iter().map(|name| {
                                let selected = self.selected_icon.as_deref() == Some(name);
                                let icon_id = name.to_owned();
                                Button::new(SharedString::from(format!("mod-icon-{name}")))
                                    .ghost()
                                    .tooltip(name)
                                    .accessibility_label(name)
                                    .size(px(36.))
                                    .p_0()
                                    .rounded(px(8.))
                                    .when(selected, |b| {
                                        b.bg(rgba((accent_rgb << 8) | 0x2b))
                                            .border_1()
                                            .border_color(rgb(accent_rgb))
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.selected_icon = Some(icon_id.clone());
                                        cx.notify();
                                    }))
                                    .child(
                                        svg()
                                            .path(format!("icons/{name}.svg"))
                                            .size(px(18.))
                                            .text_color(rgb(if selected {
                                                accent_rgb
                                            } else {
                                                TEXT
                                            })),
                                    )
                            })),
                    ),
            )
            // Son
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(div().text_sm().text_color(rgb(HEADING)).child("Son"))
                            .when_some(self.selected_sound.clone(), |row, sound_name| {
                                row.child(
                                    Button::new("mod-sound-preview")
                                        .ghost()
                                        .small()
                                        .label("Écouter")
                                        .on_click(move |_, _, _| {
                                            notifications::play_sound_preview(Some(&sound_name));
                                        }),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child({
                                let btn = Button::new("mod-sound-mute")
                                    .small()
                                    .label("Silencieux")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.selected_sound = None;
                                        cx.notify();
                                    }));
                                if self.selected_sound.is_none() {
                                    btn.primary()
                                } else {
                                    btn.ghost()
                                }
                            })
                            .children(sounds.into_iter().map(|name| {
                                let selected = self.selected_sound.as_deref() == Some(name);
                                let owned = name.to_owned();
                                let btn = Button::new(SharedString::from(format!(
                                    "mod-sound-{name}"
                                )))
                                .small()
                                .label(name)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.selected_sound = Some(owned.clone());
                                    cx.notify();
                                }));
                                if selected {
                                    btn.primary()
                                } else {
                                    btn.ghost()
                                }
                            })),
                    ),
            )
            // Destinataires
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().text_sm().text_color(rgb(HEADING)).child("Destinataires"))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child({
                                let btn = Button::new("mod-target-all")
                                    .small()
                                    .label("Toute la corporation")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.all_members = true;
                                        cx.notify();
                                    }));
                                if self.all_members {
                                    btn.primary()
                                } else {
                                    btn.ghost()
                                }
                            })
                            .child({
                                let btn = Button::new("mod-target-select")
                                    .small()
                                    .label(if self.selected_member_ids.is_empty() {
                                        "Membres choisis".into()
                                    } else {
                                        format!(
                                            "Membres choisis ({})",
                                            self.selected_member_ids.len()
                                        )
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.all_members = false;
                                        cx.notify();
                                    }));
                                if !self.all_members {
                                    btn.primary()
                                } else {
                                    btn.ghost()
                                }
                            }),
                    )
                    .when(!self.all_members, |col| {
                        col.child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap_3()
                                .p_2()
                                .rounded(px(10.))
                                .border_1()
                                .border_color(rgba(BORDER))
                                .children(members.iter().map(|member| {
                                    let id = member.id.clone();
                                    let checked = self.selected_member_ids.contains(&member.id);
                                    Checkbox::new(SharedString::from(format!(
                                        "mod-recipient-{}",
                                        member.id
                                    )))
                                    .label(member.display_name.clone())
                                    .checked(checked)
                                    .on_click(cx.listener(move |this, is_checked, _, cx| {
                                        if *is_checked {
                                            this.selected_member_ids.insert(id.clone());
                                        } else {
                                            this.selected_member_ids.remove(&id);
                                        }
                                        cx.notify();
                                    }))
                                })),
                        )
                    }),
            )
            .child(self.render_preview(author, cx))
            .children(self.notify_feedback.iter().map(|(msg, is_error)| {
                status_banner("mod-notify-feedback", msg, *is_error)
            }))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        Button::new("mod-send-notification")
                            .primary()
                            .label(if self.sending {
                                "Envoi en cours…"
                            } else {
                                "Envoyer la notification"
                            })
                            .disabled(self.sending)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.send_notification(window, cx);
                            })),
                    )
                    .child(
                        Button::new("mod-test-overlay")
                            .ghost()
                            .label("Tester l’overlay ici")
                            .disabled(self.sending)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.test_overlay_locally(cx);
                            })),
                    ),
            )
    }

    fn render_member_creator(&self, cx: &mut Context<Self>) -> Div {
        let endpoint = self
            .account
            .upgrade()
            .map(|a| a.read(cx).endpoint().to_owned())
            .unwrap_or_default();

        card()
            .child(heading("Créer un membre"))
            .child(muted(
                "Choisis un handle unique pour identifier le membre dans Corpo Manager. Son jeton de connexion sera généré à la création du compte.",
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(200.))
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(HEADING))
                                    .child("Handle Corpo Manager"),
                            )
                            .child(
                                Input::new(&self.new_member_handle_input)
                                    .disabled(self.creating_member),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(200.))
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(div().text_sm().text_color(rgb(HEADING)).child("Nom affiché"))
                            .child(
                                Input::new(&self.new_member_display_input)
                                    .disabled(self.creating_member),
                            ),
                    ),
            )
            .child(
                div().flex().child(
                    Button::new("mod-create-member")
                        .primary()
                        .label(if self.creating_member {
                            "Création en cours…"
                        } else {
                            "Créer le membre et générer son jeton"
                        })
                        .disabled(self.creating_member)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.create_member(window, cx);
                        })),
                ),
            )
            .children(self.create_member_feedback.iter().map(|(msg, is_error)| {
                status_banner("mod-create-member-feedback", msg, *is_error)
            }))
            .when_some(self.created_member.clone(), |card, created| {
                let token_only = created.token.clone();
                let invite_bundle = if endpoint.is_empty() {
                    created.token.clone()
                } else {
                    format!(
                        "Serveur Corpo Manager : {endpoint}\nJeton membre ({}) : {}",
                        created.member.handle, created.token
                    )
                };
                card.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .p_3()
                        .rounded(px(10.))
                        .bg(rgb(0x0d1520))
                        .border_1()
                        .border_color(rgb(0x3ddc97))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(HEADING))
                                        .child(format!(
                                            "Jeton généré pour {} (@{})",
                                            created.member.display_name, created.member.handle
                                        )),
                                )
                                .child(
                                    Button::new("mod-clear-created-token")
                                        .ghost()
                                        .small()
                                        .label("Masquer")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.created_member = None;
                                            cx.notify();
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .px_3()
                                .py_2()
                                .rounded(px(8.))
                                .bg(rgb(0x090f18))
                                .border_1()
                                .border_color(rgba(BORDER))
                                .font_family("Consolas")
                                .text_xs()
                                .text_color(rgb(0x9ef0d1))
                                .child(created.token),
                        )
                        .child(muted(
                            "Par sécurité, ce jeton n’est affiché qu’une seule fois et n’est pas conservé en clair sur le serveur.",
                        ))
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap_2()
                                .child(
                                    Button::new("mod-copy-token")
                                        .primary()
                                        .small()
                                        .label("Copier le jeton")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                token_only.clone(),
                                            ));
                                            this.create_member_feedback = Some((
                                                "Jeton copié dans le presse-papiers.".into(),
                                                false,
                                            ));
                                            cx.notify();
                                        })),
                                )
                                .when(!endpoint.is_empty(), |row| {
                                    row.child(
                                        Button::new("mod-copy-invite")
                                            .ghost()
                                            .small()
                                            .label("Copier URL + jeton")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    invite_bundle.clone(),
                                                ));
                                                this.create_member_feedback = Some((
                                                    "URL du serveur et jeton copiés dans le presse-papiers."
                                                        .into(),
                                                    false,
                                                ));
                                                cx.notify();
                                            })),
                                    )
                                }),
                        ),
                )
            })
    }

    fn render_role_manager(&self, members: &[Member], cx: &mut Context<Self>) -> Div {
        let query = self
            .member_search_input
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();
        let mut sorted: Vec<&Member> = members
            .iter()
            .filter(|m| {
                query.is_empty()
                    || m.display_name.to_ascii_lowercase().contains(&query)
                    || m.handle.to_ascii_lowercase().contains(&query)
            })
            .collect();
        sorted.sort_by(|a, b| {
            let order = |r: MemberRole| match r {
                MemberRole::Admin => 0,
                MemberRole::Moderator => 1,
                MemberRole::Member => 2,
            };
            order(a.role).cmp(&order(b.role)).then_with(|| {
                a.display_name
                    .to_lowercase()
                    .cmp(&b.display_name.to_lowercase())
            })
        });

        card()
            .child(heading("Administration · Modérateurs"))
            .child(muted(
                "Attribue ou révoque le rôle Modérateur. Les changements s’appliquent immédiatement en temps réel.",
            ))
            .child(Input::new(&self.member_search_input))
            .children(self.role_feedback.iter().map(|(msg, is_error)| {
                status_banner("mod-role-feedback", msg, *is_error)
            }))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .when(sorted.is_empty(), |col| {
                        col.child(muted("Aucun membre trouvé."))
                    })
                    .children(sorted.into_iter().map(|member| {
                        let member_id = member.id.clone();
                        let role = member.role;
                        let busy = self.updating_role_id.is_some();
                        let is_this_busy =
                            self.updating_role_id.as_deref() == Some(member.id.as_str());
                        let (badge_bg, badge_fg) = match role {
                            MemberRole::Admin => (0xffb02029u32, 0xffb020u32),
                            MemberRole::Moderator => (0x51d8e629u32, 0x51d8e6u32),
                            MemberRole::Member => (0x859ec21cu32, MUTED),
                        };

                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .px_3()
                            .py_2()
                            .rounded(px(10.))
                            .border_1()
                            .border_color(rgba(BORDER))
                            .bg(rgb(0x0d1520))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(HEADING))
                                            .child(member.display_name.clone()),
                                    )
                                    .when(
                                        !member.handle.eq_ignore_ascii_case(&member.display_name),
                                        |row| row.child(muted(format!("@{}", member.handle))),
                                    )
                                    .child(
                                        div()
                                            .px_2()
                                            .py(px(2.))
                                            .rounded_full()
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .bg(rgba(badge_bg))
                                            .text_color(rgb(badge_fg))
                                            .child(role.label()),
                                    ),
                            )
                            .child(match role {
                                MemberRole::Admin => div()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child("Administrateur serveur")
                                    .into_any_element(),
                                MemberRole::Moderator => Button::new(SharedString::from(format!(
                                    "mod-revoke-{}",
                                    member.id
                                )))
                                .ghost()
                                .small()
                                .disabled(busy)
                                .label(if is_this_busy {
                                    "Mise à jour…"
                                } else {
                                    "Révoquer modérateur"
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.change_member_role(
                                        member_id.clone(),
                                        MemberRole::Member,
                                        cx,
                                    );
                                }))
                                .into_any_element(),
                                MemberRole::Member => Button::new(SharedString::from(format!(
                                    "mod-grant-{}",
                                    member.id
                                )))
                                .primary()
                                .small()
                                .disabled(busy)
                                .label(if is_this_busy {
                                    "Mise à jour…"
                                } else {
                                    "Nommer modérateur"
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.change_member_role(
                                        member_id.clone(),
                                        MemberRole::Moderator,
                                        cx,
                                    );
                                }))
                                .into_any_element(),
                            })
                    })),
            )
    }
}

impl Render for Moderation {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.current_member(cx);
        let role = current.as_ref().map_or(MemberRole::Member, |m| m.role);
        let author = current
            .as_ref()
            .map(|m| m.display_name.as_str())
            .unwrap_or("Modération");

        if !role.can_moderate() {
            return card()
                .child(heading("Modération"))
                .child(muted(
                    "Cet espace est réservé aux modérateurs et administrateurs de la corporation.",
                ))
                .into_any_element();
        }

        let mut members: Vec<Member> = self
            .data
            .read(cx)
            .members
            .as_ref()
            .map(|s| s.rows.clone())
            .unwrap_or_default();
        members.sort_by(|a, b| {
            a.display_name
                .to_lowercase()
                .cmp(&b.display_name.to_lowercase())
        });

        div()
            .id("moderation-scroll")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_3()
            .overflow_y_scroll()
            .when(role.is_admin(), |col| {
                col.child(self.render_client_update(cx))
            })
            .child(self.render_notification_composer(author, &members, cx))
            .child(self.render_member_creator(cx))
            .when(role.is_admin(), |col| {
                col.child(self.render_role_manager(&members, cx))
            })
            .into_any_element()
    }
}

fn valid_hex_color(value: &str) -> bool {
    value
        .strip_prefix('#')
        .is_some_and(|hex| hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn status_banner(id: &'static str, message: &str, error: bool) -> Stateful<Div> {
    let (bg, border, text) = if error {
        (0x3a1820, 0x993346, 0xffb3bf)
    } else {
        (0x132b24, 0x266b57, 0x9ef0d1)
    };
    div()
        .id(id)
        .px_3()
        .py_2()
        .rounded(px(8.))
        .bg(rgb(bg))
        .border_1()
        .border_color(rgb(border))
        .text_sm()
        .text_color(rgb(text))
        .child(message.to_owned())
}

#[cfg(test)]
mod tests {
    use super::{FEATURED_LUCIDE_ICONS, valid_hex_color};
    use crate::notifications;

    #[test]
    fn hex_color_validation_and_lucide_catalog_are_valid() {
        assert!(valid_hex_color("#51d8e6"));
        assert!(valid_hex_color("#AABBCC"));
        assert!(!valid_hex_color("51d8e6"));
        assert!(!valid_hex_color("#12345"));
        assert!(!valid_hex_color("#zzzzzz"));

        let icons = notifications::available_lucide_icons();
        assert!(icons.len() > 50, "expected bundled Lucide icons");
        assert!(icons.iter().any(|name| name == "megaphone"));
        assert!(icons.iter().any(|name| name == "shield"));
        // At least half of featured icons should be present in the bundled Lucide set.
        let found = FEATURED_LUCIDE_ICONS
            .iter()
            .filter(|name| icons.binary_search_by(|i| i.as_str().cmp(name)).is_ok())
            .count();
        assert!(found >= 15);
    }
}
