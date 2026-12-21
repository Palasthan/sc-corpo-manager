use std::time::Duration;

use corpo_core::member_token::{forget_telemetry_key, read_telemetry_key, remember_telemetry_key};
use gpui_kit::{
    base::Disableable,
    component::{
        button::{Button, ButtonVariants},
        checkbox::Checkbox,
        input::{Input, InputEvent, InputState},
    },
    prelude::FluentBuilder,
    *,
};

use super::{Connection, notice};
use crate::{
    dashboard::muted,
    telemetry::{self, Reading, Status},
    theme::{card, heading},
};

pub(super) struct Telemetry {
    input: Entity<InputState>,
    status: Status,
    task: Option<Task<()>>,
    key: Option<String>,
    pending_save: bool,
    storage_error: Option<&'static str>,
}

impl Telemetry {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Connection>) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("Passphrase de télémétrie")
        });
        cx.subscribe_in(&input, window, |account, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                account.verify_telemetry(window, cx);
            } else if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        Self {
            input,
            status: Status::Missing,
            task: None,
            key: None,
            pending_save: false,
            storage_error: None,
        }
    }

    pub(super) fn stop(&mut self) {
        self.task = None;
        self.status = Status::Missing;
        self.key = None;
        self.pending_save = false;
        self.storage_error = None;
    }

    fn description(&self) -> &'static str {
        match &self.status {
            Status::Missing if self.key.is_some() => {
                "Utilisation désactivée. Vérifie le flux pour la réactiver."
            }
            Status::Missing => "Saisis la passphrase indiquée dans les options du jeu.",
            Status::Checking => "Vérification du flux local…",
            Status::Unreachable => {
                "Serveur local inaccessible. Vérifie que Star Citizen est lancé."
            }
            Status::Inactive => {
                "Aucune trame récente. Vérifie que Game Telemetry est activé dans le jeu."
            }
            Status::Rejected => "Passphrase refusée. Copie la passphrase actuelle depuis le jeu.",
            Status::Unavailable => "Service gRPC indisponible. Réessaie dans quelques instants.",
            Status::Available => "Dernier test réussi. Utilisation désactivée.",
            Status::Live(reading) => match reading.state {
                1 => "Télémétrie active · Menu principal",
                2 => "Télémétrie active · Chargement",
                3 => "Télémétrie active · En jeu",
                _ => "Télémétrie active",
            },
        }
    }
}

impl EventEmitter<telemetry::Alert> for Connection {}

impl Connection {
    pub(crate) fn watching_telemetry(&self) -> bool {
        self.preferences.use_telemetry && matches!(self.telemetry.status, Status::Live(_))
    }

    pub(super) fn restore_telemetry(&mut self, cx: &mut Context<Self>) {
        self.telemetry.stop();
        match read_telemetry_key() {
            Ok(Some(key)) => {
                self.telemetry.key = Some(key);
                if self.preferences.use_telemetry {
                    self.start_telemetry(cx);
                }
            }
            Err(_) => {
                self.telemetry.storage_error = Some("Impossible de lire la passphrase protégée.")
            }
            Ok(None) => {}
        }
    }

    fn verify_telemetry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.signed_out() || matches!(self.telemetry.status, Status::Checking) {
            return;
        }
        let typed = self.telemetry.input.read(cx).value().trim().to_owned();
        if !typed.is_empty() {
            self.telemetry
                .input
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.telemetry.key = Some(typed);
            self.telemetry.pending_save = true;
        } else if matches!(self.telemetry.status, Status::Rejected) {
            return;
        }
        self.start_telemetry(cx);
    }

    fn accept_status(&mut self, status: Status, cx: &mut Context<Self>) {
        let state = &mut self.telemetry;
        if status.active()
            && state.pending_save
            && let Some(key) = &state.key
        {
            state.storage_error = remember_telemetry_key(key)
                .err()
                .map(|_| "Passphrase utilisable pour cette session seulement.");
            state.pending_save = false;
        }
        state.status = status;
        cx.notify();
    }

    pub(crate) fn accept_telemetry_update(
        &mut self,
        status: Status,
        alerts: Vec<telemetry::Alert>,
        cx: &mut Context<Self>,
    ) {
        self.accept_status(status, cx);
        if self.local_telemetry().is_some() {
            for alert in alerts {
                cx.emit(alert);
            }
        }
    }

    fn start_telemetry(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.telemetry.key.clone() else {
            return;
        };
        // Dropping the previous GPUI task closes its receiver, stopping that stream.
        self.telemetry.task = None;
        self.telemetry.status = Status::Checking;
        let watch = self.preferences.use_telemetry;
        let executor = cx.background_executor().clone();
        self.telemetry.task = Some(cx.spawn(async move |account, cx| {
            loop {
                let updates = telemetry::start(key.clone(), watch);
                while let Ok((status, alerts)) = updates.recv().await {
                    let stop = !watch || matches!(status, Status::Rejected);
                    let updated = account.update(cx, |this, cx| {
                        this.accept_telemetry_update(status, alerts, cx);
                    });
                    if updated.is_err() || stop {
                        return;
                    }
                }
                executor.timer(Duration::from_secs(10)).await;
            }
        }));
        cx.notify();
    }

    fn set_telemetry(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if !self.telemetry.status.active() {
            return;
        }
        let mut prefs = self.preferences.clone();
        prefs.use_telemetry = enabled;
        if self.save_preferences(prefs) {
            if enabled {
                self.start_telemetry(cx);
            } else {
                self.telemetry.task = None;
                self.telemetry.status = Status::Available;
            }
        }
        cx.notify();
    }

    pub(crate) fn local_telemetry(&self) -> Option<&Reading> {
        let Status::Live(reading) = &self.telemetry.status else {
            return None;
        };
        (self.preferences.use_telemetry && reading.state == 3 && self.member().is_some())
            .then_some(reading)
    }

    fn forget_telemetry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.telemetry.stop();
        self.telemetry
            .input
            .update(cx, |input, cx| input.set_value("", window, cx));
        if forget_telemetry_key().is_err() {
            self.telemetry.storage_error = Some("Impossible d’effacer la passphrase protégée.");
        }
        cx.notify();
    }

    pub(super) fn telemetry_settings(&self, cx: &Context<Self>) -> Div {
        let state = &self.telemetry;
        let busy = matches!(state.status, Status::Checking);
        let highlight = matches!(state.status, Status::Live(_))
            || (matches!(state.status, Status::Missing) && state.key.is_none());
        let status = notice(
            "telemetry-status",
            state.description(),
            matches!(state.status, Status::Rejected),
        )
        .when(highlight, |line| {
            line.text_color(rgb(self.accent().color()))
        });
        let can_verify = (state.key.is_some() && !matches!(state.status, Status::Rejected))
            || !state.input.read(cx).value().trim().is_empty();
        card()
            .child(heading("Télémétrie Star Citizen"))
            .child(muted("Dans les options du jeu, active Game Telemetry et copie Game Telemetry Passphrase. La passphrase vérifiée est protégée par Windows sur ce PC."))
            .child(div().flex().gap_2().items_center()
                .child(div().flex_1().min_w_0().child(Input::new(&state.input)
                    .accessibility_id("settings.telemetry-passphrase").w_full().disabled(busy)))
                .child(Button::new("verify-telemetry").primary()
                    .label(if busy { "Vérification…" } else { "Vérifier la télémétrie" })
                    .disabled(busy || !can_verify)
                    .on_click(cx.listener(|this, _, window, cx| this.verify_telemetry(window, cx))))
                .when(state.key.is_some(), |row| row.child(Button::new("forget-telemetry")
                    .ghost().label("Oublier").disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| this.forget_telemetry(window, cx))))))
            .child(status)
            .when_some(state.storage_error, |panel, error| panel.child(notice("telemetry-storage", error, true)))
            .child(Checkbox::new("settings-use-telemetry")
                .label("Utiliser la télémétrie pour la position et les alertes activées")
                .checked(self.preferences.use_telemetry)
                .disabled(!state.status.active())
                .on_click(cx.listener(|this, checked, _, cx| this.set_telemetry(*checked, cx))))
            .when(self.local_telemetry().is_some_and(|r| r.shard.is_empty()), |panel| {
                panel.child(muted("Pour afficher la shard, active Game Telemetry Debug Info dans le jeu."))
            })
            .child(muted("La position, la shard et les alertes activées sont associées au compte connecté à Corpo Manager, même si ton pseudo en jeu est différent. La passphrase reste sur ton PC."))
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::{backend::tests::fixture, theme::Preferences};

    #[::core::prelude::v1::test]
    #[ignore = "requires a Windows desktop and a fresh temporary LOCALAPPDATA"]
    fn telemetry_settings_remember_only_verified_keys_and_honor_opt_out() {
        let root = Preferences::directory().unwrap();
        assert!(root.starts_with(std::env::temp_dir()) && !root.exists());
        assert!(read_telemetry_key().unwrap().is_none());
        gpui_kit::application()
            .with_assets(crate::navigation::AppAssets)
            .run(move |cx| {
                gpui_kit::init(cx);
                gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                    let account = cx.new(|cx| Connection::new(window, cx));
                    let (api, server) = fixture(Vec::<serde_json::Value>::new());
                    server.join().unwrap();
                    let member = serde_json::from_value(serde_json::json!({
                        "id": "test", "handle": "Ada", "display_name": "Ada"
                    }))
                    .unwrap();
                    account.update(cx, |a, cx| {
                        a.install_test_session(api, member, cx);
                        a.defer_game_folder(cx);
                        assert!(a.preferences.use_telemetry);
                        a.telemetry.key = Some("test-telemetry-key".into());
                        a.telemetry.pending_save = true;
                        a.accept_status(Status::Inactive, cx);
                        assert!(!a.telemetry.status.active());
                        a.set_telemetry(false, cx);
                        assert!(a.preferences.use_telemetry);
                        assert!(read_telemetry_key().unwrap().is_none());
                        a.accept_status(
                            Status::Live(Reading {
                                state: 3,
                                ..Default::default()
                            }),
                            cx,
                        );
                        assert!(a.local_telemetry().is_some());
                        assert!(read_telemetry_key().unwrap().is_some());
                        a.set_telemetry(false, cx);
                        assert!(a.local_telemetry().is_none());
                        assert!(!Preferences::load().unwrap().use_telemetry);
                        assert!(
                            !std::fs::read_to_string(root.join("preferences.json"))
                                .unwrap()
                                .contains("test-telemetry-key")
                        );
                        a.restore_telemetry(cx);
                        assert!(a.telemetry.key.is_some() && a.telemetry.task.is_none());
                        a.forget_telemetry(window, cx);
                        assert!(read_telemetry_key().unwrap().is_none());
                    });
                    account
                })
                .unwrap();
                cx.quit();
            });
    }
}
