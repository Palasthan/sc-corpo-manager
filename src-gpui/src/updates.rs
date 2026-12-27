use crate::{
    Page, Shell,
    backend::NotificationEvent,
    notifications::deliver_notification,
    theme::{card, heading},
};
use gpui_kit::{
    base::Disableable,
    component::{
        WindowExt,
        button::{Button, ButtonVariants},
        checkbox::Checkbox,
    },
    prelude::FluentBuilder,
    *,
};
use signed::{REPO, VERSION, client, read_small};
use std::{
    fs::File,
    sync::{
        OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

mod manager;
mod release_notes;
mod signed;
pub(crate) mod splash;
pub(crate) use release_notes::ReleaseNotesState;
pub(crate) use signed::hash;

#[derive(serde::Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
}

static WRITES: AtomicUsize = AtomicUsize::new(0);
static APPLYING: AtomicBool = AtomicBool::new(false);
static INSTANCE: OnceLock<File> = OnceLock::new();
pub fn applying() -> bool {
    APPLYING.load(Ordering::Acquire)
}
pub struct PendingWrite;
impl PendingWrite {
    pub fn new() -> Self {
        WRITES.fetch_add(1, Ordering::AcqRel);
        Self
    }
}
impl Drop for PendingWrite {
    fn drop(&mut self) {
        WRITES.fetch_sub(1, Ordering::AcqRel);
    }
}

pub fn initialize() -> bool {
    velopack::VelopackApp::build()
        .set_auto_apply_on_startup(false)
        .run();
    if !manager::installed() {
        return true;
    }
    let Ok(root) = std::env::current_exe().and_then(|p| {
        p.parent()
            .and_then(|p| p.parent())
            .map(|p| p.to_owned())
            .ok_or(std::io::ErrorKind::NotFound.into())
    }) else {
        return true;
    };
    let Ok(lock) = File::options()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(root.join("instances.lock"))
    else {
        return true;
    };
    if lock.try_lock_shared().is_err() {
        return false;
    }
    let _ = INSTANCE.set(lock);
    true
}
fn exclusive() -> bool {
    let Some(f) = INSTANCE.get() else {
        return false;
    };
    if f.unlock().is_err() {
        return false;
    }
    if f.try_lock().is_ok() {
        return true;
    }
    let _ = f.try_lock_shared();
    false
}

pub enum State {
    Idle,
    Checking,
    Current,
    Available(String),
    Downloading(String, u8),
    Verifying,
    Ready(manager::Ready, Option<&'static str>),
    Applying,
    Failed,
}

struct UpdateReady;
impl EventEmitter<UpdateReady> for Shell {}

impl State {
    fn ready_notification(&self) -> Option<NotificationEvent> {
        let Self::Ready(ready, None) = self else {
            return None;
        };
        Some(NotificationEvent {
            check_for_update: false,
            id: format!("update-ready-{}", ready.version),
            category: "announcement".into(),
            badge: "Corpo Manager".into(),
            title: "Mise à jour prête".into(),
            body: format!(
                "Clique sur « Redémarrer » pour installer la version {}.",
                ready.version
            ),
            color: None,
            sound: false,
            sound_name: None,
            image_url: None,
            icon: Some("download".into()),
        })
    }
}

fn retry_delay(errors: usize) -> Duration {
    Duration::from_secs(match errors {
        0 => 7200,
        1 => 300,
        2 => 900,
        _ => 3600,
    })
}

impl Shell {
    pub fn start_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !manager::installed() || INSTANCE.get().is_none() {
            return;
        }
        let view = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            view.update(cx, |s, cx| {
                if matches!(s.update, State::Applying) {
                    return false;
                }
                if s.account.read(cx).update_options().1 && matches!(s.update, State::Ready(..)) {
                    return !s.apply(false, window, cx) && WRITES.load(Ordering::Acquire) == 0;
                }
                true
            })
            .unwrap_or(true)
        });
        cx.subscribe_in(&cx.entity(), window, |s, _, _: &UpdateReady, window, cx| {
            let Some(event) = s.update.ready_notification() else {
                return;
            };
            if s.intro.is_some()
                || WRITES.load(Ordering::Acquire) > 0
                || s.restart_blocker(window, cx).is_some()
            {
                // A download can finish while the member is editing or capturing.
                // Recheck local readiness without starting another download.
                cx.spawn(async move |view, cx| {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    let _ = view.update(cx, |_, cx| cx.emit(UpdateReady));
                })
                .detach();
                return;
            }
            let account = s.account.read(cx);
            let settings = account.notifications().clone();
            let accent = account.accent().color();
            cx.background_spawn(async move { deliver_notification(&event, &settings, accent) })
                .detach();
        })
        .detach();
        self.check_for_update(false, cx);
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(30))
                    .await;
                if view
                    .update(cx, |s, cx| {
                        if s.next_check <= Instant::now() {
                            s.check_for_update(false, cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn check_for_update(&mut self, force_download: bool, cx: &mut Context<Self>) {
        if !manager::installed()
            || INSTANCE.get().is_none()
            || !matches!(
                self.update,
                State::Idle | State::Current | State::Available(_) | State::Failed
            )
        {
            return;
        }
        self.update = State::Checking;
        let auto = force_download || self.account.read(cx).update_options().0;
        let (tx, rx) = async_channel::unbounded();
        let task =
            cx.background_spawn(async move { manager::check(auto, tx).unwrap_or(State::Failed) });
        cx.spawn(async move |view, cx| {
            while let Ok(event) = rx.recv().await {
                if view
                    .update(cx, |s, cx| {
                        s.update = event;
                        cx.notify()
                    })
                    .is_err()
                {
                    return;
                }
            }
            let result = task.await;
            let _ = view.update(cx, |s, cx| {
                s.update_errors = if matches!(result, State::Failed) {
                    s.update_errors.saturating_add(1)
                } else {
                    0
                };
                s.next_check = Instant::now() + retry_delay(s.update_errors);
                s.update = result;
                if matches!(s.update, State::Ready(_, None)) {
                    cx.emit(UpdateReady);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify()
    }

    fn restart_blocker(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<&'static str> {
        if crate::stock_ocr::capture_active() {
            Some("Termine la capture OCR pour redémarrer.")
        } else if window.has_active_dialog(cx)
            || window.has_active_sheet(cx)
            || self
                .tricount
                .as_ref()
                .is_some_and(|t| t.read(cx).editing(cx))
            || self.stock.as_ref().is_some_and(|t| t.read(cx).editing(cx))
        {
            Some("Termine la saisie en cours avant de redémarrer.")
        } else {
            None
        }
    }

    fn apply(&mut self, restart: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let blocker = self.restart_blocker(window, cx);
        let State::Ready(_, reason) = &mut self.update else {
            return false;
        };
        *reason = blocker;
        if reason.is_some() {
            cx.notify();
            return false;
        }
        let State::Ready(ready, _) = std::mem::replace(&mut self.update, State::Applying) else {
            unreachable!()
        };
        let args = restart.then(|| {
            format!(
                "--corpo-resume={}",
                serde_json::to_string(&self.page).unwrap().trim_matches('"')
            )
        });
        APPLYING.store(true, Ordering::Release);
        let verify = cx.background_spawn(async move {
            let verified_file = ready.validate();
            (ready, verified_file)
        });
        crate::ship_detail::close_viewers();
        cx.spawn(async move |view, cx| {
            let (ready, verified_file) = verify.await;
            let valid = verified_file.is_ok();
            let deadline = Instant::now() + Duration::from_secs(15);
            while valid
                && (WRITES.load(Ordering::Acquire) > 0 || crate::ship_detail::viewers_active())
                && Instant::now() < deadline
            {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
            }
            let _ = view.update(cx, |s, cx| {
                if !valid {
                    s.update = State::Failed;
                } else if WRITES.load(Ordering::Acquire) > 0
                    || crate::stock_ocr::capture_active()
                    || !exclusive()
                {
                    s.update = State::Ready(
                        ready,
                        Some(
                            "Termine les opérations et ferme les autres fenêtres de Corpo Manager.",
                        ),
                    );
                } else if ready
                    .apply(args, s.account.read(cx).accent().color())
                    .is_ok()
                {
                    drop(verified_file);
                    cx.quit();
                    return;
                } else {
                    if let Some(lock) = INSTANCE.get() {
                        let _ = lock.unlock();
                        let _ = lock.try_lock_shared();
                    }
                    s.update = State::Ready(
                        ready,
                        Some("Installation impossible. Réessaie depuis les paramètres."),
                    );
                }
                APPLYING.store(false, Ordering::Release);
                if !restart && WRITES.load(Ordering::Acquire) == 0 {
                    cx.quit()
                } else {
                    cx.notify()
                }
            });
        })
        .detach();
        cx.notify();
        true
    }

    pub fn update_dock(&self, expanded: bool, cx: &Context<Self>) -> Option<AnyElement> {
        let (label, icon, hint, ready) = match &self.update {
            State::Available(v) => (
                "↓  Télécharger".into(),
                "↓",
                format!("Télécharger la version {v}"),
                false,
            ),
            State::Downloading(v, p) => (
                format!("↓  {p} %"),
                "↓",
                format!("Téléchargement de la version {v} · {p} %"),
                false,
            ),
            State::Verifying => (
                "Vérification…".into(),
                "…",
                "Vérification de la mise à jour".into(),
                false,
            ),
            State::Ready(r, reason) => (
                "↻  Redémarrer".into(),
                "↻",
                reason
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("Installer la version {}", r.version)),
                true,
            ),
            State::Failed if self.update_errors >= 2 => (
                "⚠  Mise à jour".into(),
                "⚠",
                "Mise à jour indisponible".into(),
                false,
            ),
            _ => return None,
        };
        let button = Button::new("dock-update")
            .ghost()
            .w_full()
            .label(if expanded { label } else { icon.into() })
            .tooltip(hint)
            .when(ready, |b| b.bg(rgb(0x146342)).text_color(rgb(0xeafff3)))
            .on_click(cx.listener(move |s, _, window, cx| {
                if ready {
                    s.apply(true, window, cx);
                } else if matches!(s.update, State::Available(_)) {
                    s.check_for_update(true, cx);
                } else {
                    s.navigate(Page::Settings, window, cx)
                }
            }));
        Some(if ready {
            div()
                .child(button)
                .with_animation(
                    "update-ready",
                    Animation::new(Duration::from_millis(330)),
                    |row, t| row.opacity(0.45 + 0.55 * t),
                )
                .into_any_element()
        } else {
            button.into_any_element()
        })
    }

    pub fn update_settings(&self, cx: &Context<Self>) -> Div {
        let (message, action) = match &self.update {
            State::Idle if !manager::installed() || INSTANCE.get().is_none() => (
                "Mises à jour disponibles avec l’installation Velopack.".into(),
                None,
            ),
            State::Idle => (String::new(), Some("Vérifier les mises à jour")),
            State::Current => ("À jour".into(), Some("Vérifier les mises à jour")),
            State::Available(v) => (format!("Version {v} disponible"), Some("Télécharger")),
            State::Checking => ("Recherche de mises à jour…".into(), None),
            State::Downloading(v, p) => (format!("Téléchargement de la version {v} · {p} %"), None),
            State::Verifying => ("Vérification du paquet…".into(), None),
            State::Ready(r, reason) => (
                reason
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("Version {} prête", r.version)),
                Some("Redémarrer"),
            ),
            State::Applying => ("Installation…".into(), None),
            State::Failed => (
                "Impossible de vérifier ou télécharger la mise à jour.".into(),
                Some("Réessayer"),
            ),
        };
        let (auto, close) = self.account.read(cx).update_options();
        card()
            .flex_shrink_0()
            .gap_2()
            .child(heading("Mises à jour"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(format!("Version {VERSION}"))
                    .child(
                        Button::new("app-release-notes")
                            .ghost()
                            .label("Nouveautés")
                            .disabled(self.checking_release_notes)
                            .on_click(cx.listener(|s, _, w, cx| s.load_release_notes(true, w, cx))),
                    )
                    .children(action.map(|label| {
                        Button::new("app-update")
                            .primary()
                            .label(label)
                            .on_click(cx.listener(|s, _, w, cx| {
                                if matches!(s.update, State::Ready(..)) {
                                    s.apply(true, w, cx);
                                } else {
                                    s.check_for_update(matches!(s.update, State::Available(_)), cx)
                                }
                            }))
                    })),
            )
            .child(message)
            .children(self.release_notes_feedback().map(|message| {
                div()
                    .id("release-notes-status")
                    .role(Role::Status)
                    .child(message)
            }))
            .children(
                [
                    (true, "Télécharger automatiquement", auto),
                    (false, "Installer à la fermeture", close),
                ]
                .into_iter()
                .map(|(download, label, checked)| {
                    Checkbox::new(("update-option", download as usize))
                        .checked(checked)
                        .label(label)
                        .on_click(cx.listener(move |s, checked: &bool, _, cx| {
                            s.account
                                .update(cx, |a, cx| a.set_update_option(download, *checked, cx));
                            if download && *checked {
                                s.check_for_update(false, cx)
                            }
                            cx.notify()
                        }))
                }),
            )
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn retry_does_not_poll_continuously() {
        assert_eq!(
            [0, 1, 2, 3, 4].map(|n| super::retry_delay(n).as_secs()),
            [7200, 300, 900, 3600, 3600]
        );
    }
}
