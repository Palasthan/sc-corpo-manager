use std::path::Path;

use corpo_core::{blueprint_import, blueprint_monitor::Detection};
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
    theme::{card, heading},
};

pub(super) struct GameFolder {
    input: Entity<InputState>,
    active: Option<String>,
    error: Option<String>,
    task: Option<FolderTask>,
    deferred: bool,
    initial_import: InitialImport,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InitialImport {
    Returning,
    Pending,
    Dismissed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FolderTask {
    Restore,
    Browse,
    Save,
}

impl GameFolder {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Connection>) -> Self {
        let (path, error) = match blueprint_import::blueprint_folder() {
            Ok(path) => (path.trim().to_owned(), None),
            Err(error) => (String::new(), Some(error)),
        };
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(path.clone())
                .placeholder("Dossier StarCitizen ou LIVE")
        });
        cx.subscribe(&input, |account, _, event, cx| match event {
            InputEvent::PressEnter { .. } => account.save_game_folder(cx),
            InputEvent::Change => {
                account.folder.error = None;
                cx.notify();
            }
            _ => {}
        })
        .detach();
        let initial_import = if path.is_empty() {
            InitialImport::Pending
        } else {
            InitialImport::Returning
        };
        let task = (!path.is_empty()).then(|| {
            Self::check(path, false, cx);
            FolderTask::Restore
        });
        Self {
            input,
            active: None,
            error,
            task,
            deferred: false,
            initial_import,
        }
    }

    fn check(path: String, save: bool, cx: &mut Context<Connection>) {
        let task = cx.background_spawn(async move {
            let result = if save {
                blueprint_import::save_blueprint_folder(&path)
            } else {
                blueprint_import::validate_game_folder(&path)
            };
            result.map(|_| path)
        });
        cx.spawn(async move |account, cx| {
            let result = task.await;
            let _ = account.update(cx, |account, cx| {
                account.folder.task = None;
                match result {
                    Ok(path) => {
                        if account.folder.active.as_ref() != Some(&path) {
                            account.journal_status = None;
                        }
                        account.folder.active = Some(path);
                        account.folder.error = None;
                    }
                    Err(error) => account.folder.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Connection {
    pub(crate) fn blueprint_detection(&self) -> Detection {
        if !self.preferences.detect_blueprints {
            Detection::Off
        } else if self.folder.initial_import == InitialImport::Returning {
            Detection::WithHistory
        } else {
            // Dismissing the offer must not start a catch-up scan in this launch.
            Detection::LiveOnly
        }
    }

    pub(crate) fn offers_blueprint_import(&self) -> bool {
        self.folder.active.is_some() && self.folder.initial_import == InitialImport::Pending
    }

    pub(crate) fn dismiss_blueprint_import(&mut self, cx: &mut Context<Self>) {
        if self.offers_blueprint_import() {
            self.folder.initial_import = InitialImport::Dismissed;
            cx.notify();
        }
    }

    pub(crate) fn game_folder(&self) -> Option<String> {
        self.folder.active.clone()
    }

    pub(crate) fn needs_game_setup(&self) -> bool {
        !self.signed_out() && self.folder.active.is_none() && !self.folder.deferred
    }

    pub(crate) fn defer_game_folder(&mut self, cx: &mut Context<Self>) {
        self.folder.deferred = true;
        cx.notify();
    }

    fn save_game_folder(&mut self, cx: &mut Context<Self>) {
        if self.folder.task.is_some() {
            return;
        }
        let path = self.folder.input.read(cx).value().trim().to_owned();
        self.folder.task = Some(FolderTask::Save);
        self.folder.error = None;
        GameFolder::check(path, true, cx);
        cx.notify();
    }

    fn browse_game_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.folder.task.is_some() {
            return;
        }
        self.folder.task = Some(FolderTask::Browse);
        let path = self.folder.input.read(cx).value().trim().to_owned();
        let task = cx.background_spawn(async move {
            let mut dialog = rfd::FileDialog::new().set_title("Choisir le dossier Star Citizen");
            if !path.is_empty() && Path::new(&path).is_dir() {
                dialog = dialog.set_directory(path);
            }
            dialog.pick_folder()
        });
        cx.spawn_in(window, async move |account, cx| {
            let selected = task.await;
            let _ = cx.update(|window, cx| {
                let _ = account.update(cx, |account, cx| {
                    account.folder.task = None;
                    if let Some(path) = selected {
                        account.folder.input.update(cx, |input, cx| {
                            input.set_value(path.to_string_lossy().into_owned(), window, cx);
                        });
                    }
                    cx.notify();
                });
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn star_citizen_settings(&self, cx: &Context<Self>) -> Div {
        let setup = self.needs_game_setup();
        if self.folder.task == Some(FolderTask::Restore) {
            return card()
                .child(heading("Star Citizen"))
                .child(muted("Vérification de Game.log…"));
        }
        let busy = self.folder.task.is_some();
        let path = self.folder.input.read(cx).value();
        let saved = self.folder.active.as_deref() == Some(path.trim());
        let input = Input::new(&self.folder.input)
            .w_full()
            .accessibility_id("settings.game-folder")
            .disabled(busy);
        let browse = Button::new("browse-game-folder")
            .ghost()
            .label("Parcourir…")
            .disabled(busy)
            .on_click(cx.listener(|this, _, window, cx| this.browse_game_folder(window, cx)));
        let detect = Checkbox::new("settings-blueprint-monitor")
            .label("Détecter les blueprints acquis en jeu")
            .checked(self.preferences.detect_blueprints)
            .on_click(cx.listener(|this, checked, _, cx| {
                let mut prefs = this.preferences.clone();
                prefs.detect_blueprints = *checked;
                this.save_preferences(prefs);
                cx.notify();
            }));
        let save = Button::new("save-game-folder")
            .primary()
            .label(if self.folder.task == Some(FolderTask::Save) {
                "Vérification…"
            } else if setup {
                "Enregistrer et continuer"
            } else {
                "Enregistrer le dossier"
            })
            .disabled(busy || path.trim().is_empty() || saved)
            .on_click(cx.listener(|this, _, _, cx| this.save_game_folder(cx)));
        card()
            .child(heading("Star Citizen"))
            .child("Dossier du jeu")
            .child(muted("Choisis le dossier StarCitizen ou son sous-dossier LIVE contenant Game.log."))
            .child(div().flex().items_center().gap_2()
                .child(div().flex_1().min_w_0().child(input))
                .child(browse))
            .children(self.folder.error.iter().map(|message| notice("game-folder-error", message, true)))
            .child(detect)
            .child(muted("Le journal sert aussi à importer les blueprints et à partager ta shard et ta position avec la corporation, même si la détection est désactivée."))
            .child(Checkbox::new("settings-share-incapacitation")
                .label("Prévenir la corporation lorsque je suis incapacité")
                .checked(self.preferences.share_incapacitation)
                .on_click(cx.listener(|this, checked, _, cx| {
                    let mut prefs = this.preferences.clone();
                    prefs.share_incapacitation = *checked;
                    this.save_preferences(prefs);
                    cx.notify();
                })))
            .child(Checkbox::new("settings-share-death")
                .label("Prévenir la corporation lorsque je meurs")
                .checked(self.preferences.share_death)
                .on_click(cx.listener(|this, checked, _, cx| {
                    let mut prefs = this.preferences.clone();
                    prefs.share_death = *checked;
                    this.save_preferences(prefs);
                    cx.notify();
                })))
            .child(muted("Dans l’univers persistant, ces alertes utilisent la télémétrie ou, à défaut, Game.log. Les autres membres connectés voient uniquement ton pseudo dans le message."))
            .when_some(self.folder.active.as_ref(), |panel, active| {
                panel.when(!saved, |panel| panel.child(muted(format!("Dossier utilisé · {active}"))))
                    .child(muted(self.journal_status.as_deref().unwrap_or("Démarrage de la surveillance…")))
            })
            .when(setup, |panel| panel.child(muted("« Plus tard » reporte ce réglage au prochain lancement.")))
            .child(div().flex().gap_2().justify_end()
                .when(setup, |row| row.child(Button::new("defer-game-folder")
                    .ghost()
                    .label("Plus tard")
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| this.defer_game_folder(cx)))))
                .child(save))
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::{Connection, Detection, blueprint_import};
    use crate::backend::tests::fixture;
    use gpui_kit::{App, AppContext, Entity, Window, WindowOptions};
    use std::{fs, time::Duration};

    impl Connection {
        pub(crate) fn set_test_game_folder(
            &mut self,
            path: &std::path::Path,
            window: &mut Window,
            cx: &mut gpui_kit::Context<Self>,
        ) {
            self.folder.input.update(cx, |field, cx| {
                field.set_value(path.to_string_lossy().into_owned(), window, cx);
            });
            self.save_game_folder(cx);
        }
    }

    fn signed_in(window: &mut Window, cx: &mut App) -> Entity<Connection> {
        let account = cx.new(|cx| Connection::new(window, cx));
        let (api, server) = fixture(Vec::<serde_json::Value>::new());
        server.join().unwrap();
        let member = serde_json::from_value(serde_json::json!({
            "id": "test", "handle": "Ada", "display_name": "Ada"
        }))
        .unwrap();
        account.update(cx, |a, cx| a.install_test_session(api, member, cx));
        account
    }

    #[test]
    #[ignore = "requires the Windows desktop and a temporary LOCALAPPDATA directory"]
    fn game_folder_setup_retries_after_deferral_and_rechecks_saved_paths() {
        assert!(
            corpo_core::storage::app_data_dir()
                .unwrap()
                .starts_with(std::env::temp_dir())
        );
        assert!(blueprint_import::blueprint_folder().unwrap().is_empty());
        let game = tempfile::tempdir().unwrap();
        let live = game.path().join("LIVE");
        fs::create_dir(&live).unwrap();
        let log = live.join("Game.log");
        gpui_kit::application()
            .with_assets(crate::navigation::AppAssets)
            .run(move |cx| {
                gpui_kit::init(cx);
                let mut first = None;
                let (window, _) =
                    gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                        let account = signed_in(window, cx);
                        first = Some(account.clone());
                        account
                    })
                    .unwrap();
                let mut account = first.unwrap();
                let executor = cx.background_executor().clone();
                cx.spawn(async move |cx| {
                    for step in 0..6 {
                        for _ in 0..100 {
                            executor.timer(Duration::from_millis(50)).await;
                            if cx.update(|cx| account.read(cx).folder.task.is_none()) {
                                break;
                            }
                        }
                        cx.update(|cx| {
                            cx.update_window(window, |_, window, cx| {
                                assert!(account.read(cx).folder.task.is_none());
                                match step {
                                    0 => {
                                        assert!(account.read(cx).needs_game_setup());
                                        account.update(cx, |a, cx| a.defer_game_folder(cx));
                                        assert!(!account.read(cx).needs_game_setup());
                                        account = signed_in(window, cx);
                                    }
                                    1 => {
                                        assert!(account.read(cx).needs_game_setup());
                                        account.update(cx, |a, cx| {
                                            a.set_test_game_folder(game.path(), window, cx);
                                        });
                                    }
                                    2 => {
                                        assert!(account.read(cx).needs_game_setup());
                                        assert!(!account.read(cx).offers_blueprint_import());
                                        assert!(account.read(cx).folder.error.is_some());
                                        assert!(
                                            blueprint_import::blueprint_folder()
                                                .unwrap()
                                                .is_empty()
                                        );
                                        fs::write(&log, "").unwrap();
                                        account.update(cx, |a, cx| a.save_game_folder(cx));
                                    }
                                    3 | 4 => {
                                        assert!(!account.read(cx).needs_game_setup());
                                        assert_eq!(
                                            account.read(cx).game_folder().as_deref(),
                                            game.path().to_str()
                                        );
                                        if step == 3 {
                                            assert!(account.read(cx).offers_blueprint_import());
                                            assert_eq!(
                                                account.read(cx).blueprint_detection(),
                                                Detection::LiveOnly
                                            );
                                            account
                                                .update(cx, |a, cx| a.dismiss_blueprint_import(cx));
                                            assert!(!account.read(cx).offers_blueprint_import());
                                            assert_eq!(
                                                account.read(cx).blueprint_detection(),
                                                Detection::LiveOnly
                                            );
                                        } else {
                                            assert!(!account.read(cx).offers_blueprint_import());
                                            assert_eq!(
                                                account.read(cx).blueprint_detection(),
                                                Detection::WithHistory
                                            );
                                            fs::remove_file(&log).unwrap();
                                        }
                                        account = signed_in(window, cx);
                                    }
                                    _ => {
                                        assert!(account.read(cx).needs_game_setup());
                                        assert!(account.read(cx).game_folder().is_none());
                                        assert!(
                                            account
                                                .read(cx)
                                                .folder
                                                .error
                                                .as_ref()
                                                .unwrap()
                                                .contains("Game.log")
                                        );
                                    }
                                }
                            })
                            .unwrap()
                        });
                    }
                    cx.update(|cx| cx.quit());
                })
                .detach();
            });
    }
}
