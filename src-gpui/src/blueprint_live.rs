use std::{collections::VecDeque, sync::Arc, time::Duration};

use corpo_core::{
    blueprint_import,
    blueprint_monitor::{Catalog, Event, Monitor},
};
use gpui_kit::{
    component::{
        button::{Button, ButtonVariants},
        input::{Input, InputEvent, InputState},
    },
    prelude::FluentBuilder,
    *,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::{
    backend::{ApiError, Authenticated},
    blueprint_detail::{ingredient_metadata, resource},
    blueprint_import::Imported,
    blueprint_wiki,
    connection::Connection,
    dashboard::muted,
    expense_queue::{PendingEntry, PendingQueue},
    theme::{BACKGROUND, card, heading},
};

#[derive(Clone, Deserialize, Serialize)]
struct Pending {
    id: String,
    payload: Value,
}

impl PendingEntry for Pending {
    const DIRECTORY: &'static str = "pending-blueprint-imports";
    const ID_PREFIX: &'static str = "bp_";
    fn id(&self) -> &str {
        &self.id
    }
}

struct Acquisition {
    serial: u64,
    id: String,
    name: String,
    unidentified: Option<Arc<Catalog>>,
    status: String,
    recipe: Option<Result<Option<blueprint_wiki::Recipe>, String>>,
}

pub struct LiveBlueprints {
    account: WeakEntity<Connection>,
    api: Arc<Authenticated>,
    folder: Option<String>,
    listener: Option<(Monitor, Task<()>)>,
    cards: VecDeque<Acquisition>,
    search: Entity<InputState>,
    outbox: Option<PendingQueue<Pending>>,
    pending: VecDeque<Pending>,
    sending: bool,
    backoff: Duration,
    chime: async_channel::Sender<()>,
}

impl EventEmitter<Imported> for LiveBlueprints {}

impl LiveBlueprints {
    pub fn new(
        account: Entity<Connection>,
        api: Arc<Authenticated>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let session = account.read(cx);
        let outbox = PendingQueue::open(
            session.endpoint(),
            &session.member().expect("authenticated member").id,
        );
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Rechercher une recette du Wiki"));
        cx.subscribe(&search, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        let (chime, sounds) = async_channel::unbounded();
        // Keep the chime independent of slow Wiki and backend requests in the GPUI executor.
        std::thread::spawn(move || {
            while sounds.recv_blocking().is_ok() && !sounds.is_closed() {
                play_chime();
            }
        });
        let outbox = outbox.ok();
        let (entries, bad) = match outbox.as_ref().map(PendingQueue::load) {
            Some(Ok(entries)) => entries,
            _ => (Vec::new(), 1),
        };
        if bad > 0 {
            account.update(cx, |a, cx| {
                a.journal_status =
                    Some("Certaines acquisitions en attente sont illisibles.".into());
                cx.notify();
            });
        }
        let mut this = Self {
            api,
            account: account.downgrade(),
            folder: None,
            listener: None,
            search,
            cards: VecDeque::new(),
            outbox,
            pending: entries.into(),
            sending: false,
            backoff: Duration::from_secs(3),
            chime,
        };
        this.flush(cx);
        this
    }

    pub fn watch(&mut self, folder: Option<String>, cx: &mut Context<Self>) {
        if self.folder == folder {
            return;
        }
        self.listener = None;
        self.folder = folder.clone();
        let Some(folder) = folder else { return };
        let (tx, rx) = async_channel::unbounded();
        let monitor = Monitor::start(folder, move |event| {
            let _ = tx.try_send(event);
        });
        let task = cx.spawn(async move |view, cx| {
            while let Ok(event) = rx.recv().await {
                if view
                    .update(cx, |this, cx| {
                        this.on_event(event, cx);
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        self.listener = Some((monitor, task));
    }

    fn on_event(&mut self, event: Event, cx: &mut Context<Self>) {
        if !self.current_session(cx) {
            return;
        }
        match event {
            Event::Status(message) => {
                let _ = self.account.update(cx, |account, cx| {
                    account.journal_status = Some(message);
                    cx.notify();
                });
            }
            Event::Acquisition {
                serial,
                label,
                key,
                catalog,
                revisited,
            } => {
                let mut id = format!("bp_{}", Uuid::new_v4());
                let prompt = if catalog.names.is_empty() {
                    "Référentiel Wiki indisponible. Identification en attente."
                } else {
                    "Choisis la recette à associer."
                };
                if revisited {
                    if let Some(card) = self.cards.iter_mut().find(|c| c.serial == serial) {
                        id = card.id.clone();
                        card.unidentified = Some(catalog.clone());
                        card.status = prompt.into();
                    }
                } else {
                    self.cards.push_back(Acquisition {
                        serial,
                        id: id.clone(),
                        name: label,
                        unidentified: Some(catalog.clone()),
                        status: prompt.into(),
                        recipe: None,
                    });
                    let _ = self.chime.try_send(());
                }
                if let Some(key) = key {
                    self.resolve(&id, &key, &catalog, cx);
                }
                cx.notify();
            }
        }
    }

    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(mut card) = self.cards.pop_front()
            && let Some(Ok(Some(recipe))) = &mut card.recipe
        {
            crate::image_cache::release_images(recipe.take_images(), cx);
        }
        self.search
            .update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }

    fn current_session(&self, cx: &App) -> bool {
        self.account.upgrade().is_some_and(|a| {
            a.read(cx)
                .api()
                .is_some_and(|api| Arc::ptr_eq(api, &self.api))
        })
    }

    fn resolve(&mut self, id: &str, key: &str, catalog: &Catalog, cx: &mut Context<Self>) {
        let card = self.cards.iter_mut().find(|c| c.id == id);
        let payload = match blueprint_import::prepare_payload(catalog, &[key.to_owned()]) {
            Ok(payload) => payload,
            Err(message) => {
                if let Some(card) = card {
                    card.status = message;
                }
                return;
            }
        };
        let name = catalog.names[key].clone();
        let id = id.to_owned();
        let pending = Pending {
            id: id.clone(),
            payload,
        };
        let saved = self
            .outbox
            .as_ref()
            .is_some_and(|q| q.save(&pending).is_ok());
        let visible = card.is_some();
        if let Some(card) = card {
            card.name = name.clone();
            card.unidentified = None;
            card.status = if saved {
                "Enregistrement en attente…"
            } else {
                "Sauvegarde locale indisponible. Enregistrement en attente…"
            }
            .into();
        }
        self.pending.push_back(pending);
        self.flush(cx);
        if !visible {
            return;
        }
        let request = cx.background_spawn(async move { blueprint_wiki::recipe(&name, None) });
        cx.spawn(async move |view, cx| {
            let recipe = request.await;
            let _ = view.update(cx, |this, cx| {
                if let Some(card) = this.cards.iter_mut().find(|c| c.id == id) {
                    card.recipe = Some(recipe);
                    crate::image_cache::flush_gpu_drops(cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn associate(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = self.cards.front_mut() else {
            return;
        };
        let Some(catalog) = card.unidentified.clone() else {
            return;
        };
        let source = blueprint_import::recipe_key(&card.name);
        match blueprint_import::save_association(&source, key, &catalog) {
            Ok(()) => {
                let matching: Vec<_> = self
                    .cards
                    .iter()
                    .filter(|c| {
                        c.unidentified.is_some() && blueprint_import::recipe_key(&c.name) == source
                    })
                    .map(|c| c.id.clone())
                    .collect();
                for id in matching {
                    self.resolve(&id, key, &catalog, cx);
                }
                self.search
                    .update(cx, |input, cx| input.set_value("", window, cx));
            }
            Err(error) => card.status = error,
        }
        cx.notify();
    }

    fn flush(&mut self, cx: &mut Context<Self>) {
        if self.sending || !self.current_session(cx) {
            return;
        }
        let Some(entry) = self.pending.front().cloned() else {
            return;
        };
        self.sending = true;
        let api = self.api.clone();
        let request = cx.background_spawn(async move {
            #[cfg(windows)]
            let _write = crate::updates::PendingWrite::new();
            api.import_blueprints(entry.payload)
        });
        cx.spawn(async move |view, cx| {
            let result = request.await;
            let _ = view.update(cx, |this, cx| {
                let mut message: String;
                match result {
                    Ok(result) => {
                        message = if result.added > 0 {
                            "Ajouté à tes blueprints."
                        } else {
                            "Déjà recensé dans tes blueprints."
                        }
                        .into();
                        if result.wishlist_removed > 0 {
                            message.push_str(" Retiré de ta wishlist.");
                        }
                        // The backend deduplicates possession if cleanup fails or the app exits mid-request.
                        if let Some(outbox) = &this.outbox {
                            let _ = outbox.remove(&entry.id);
                        }
                        this.pending.pop_front();
                        this.sending = false;
                        this.backoff = Duration::from_secs(3);
                        cx.emit(Imported {
                            wishlist_removed: result.wishlist_removed,
                        });
                    }
                    Err(ApiError::InvalidToken) => {
                        let _ = this
                            .account
                            .update(cx, |account, cx| account.reject_token(&this.api, cx));
                        return;
                    }
                    Err(error) => {
                        message = format!("En attente de réessai · {}", error.message());
                        let timer = cx.background_executor().timer(this.backoff);
                        this.backoff = (this.backoff * 2).min(Duration::from_secs(120));
                        cx.spawn(async move |view, cx| {
                            timer.await;
                            let _ = view.update(cx, |this, cx| {
                                this.sending = false;
                                if let (Some(outbox), Some(pending)) =
                                    (&this.outbox, this.pending.front())
                                {
                                    let _ = outbox.save(pending);
                                }
                                this.flush(cx);
                            });
                        })
                        .detach();
                    }
                }
                if let Some(card) = this.cards.iter_mut().find(|c| c.id == entry.id) {
                    card.status = message;
                }
                this.flush(cx);
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for LiveBlueprints {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(first) = self.cards.front() else {
            return div().absolute();
        };
        let count = self.cards.len();
        let width = (window.viewport_size().width - px(56.))
            .min(px(420.))
            .max(px(100.));
        let height = (window.viewport_size().height - px(84.)).max(px(80.));
        let query = blueprint_import::recipe_key(&self.search.read(cx).value());
        let accent = self
            .account
            .upgrade()
            .map_or(0x5aaaff, |c| c.read(cx).accent().color());
        let thumbnail = match &first.recipe {
            Some(Ok(Some(recipe))) => recipe.image.clone(),
            _ => None,
        };
        let body = card()
            .occlude()
            .bg(rgb(0x101a2d))
            .border_color(rgb(accent))
            .shadow_lg()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(heading(if count == 1 {
                        "Blueprint acquis".into()
                    } else {
                        format!("Blueprint acquis · 1 / {count}")
                    }))
                    .child(
                        Button::new("dismiss-acquisition")
                            .ghost()
                            .bg(rgb(accent))
                            .text_color(rgb(BACKGROUND))
                            .label("Fermer")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.dismiss(window, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .when_some(thumbnail, |row, thumbnail| {
                        row.child(
                            img(thumbnail)
                                .size(px(88.))
                                .flex_shrink_0()
                                .object_fit(ObjectFit::Contain)
                                .rounded_md(),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div()
                                    .text_lg()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(first.name.clone()),
                            )
                            .child(muted(first.status.clone())),
                    ),
            );
        let mut content = div()
            .id("live-blueprint-contents")
            .min_h_0()
            .overflow_y_scroll();
        if let Some(catalog) = &first.unidentified {
            if !catalog.names.is_empty() {
                content = content.child(Input::new(&self.search));
            }
            if !query.is_empty() {
                let mut matches = catalog
                    .names
                    .iter()
                    .filter(|(k, _)| k.contains(&query))
                    .take(12)
                    .peekable();
                if matches.peek().is_none() {
                    content = content.child(muted("Aucune recette correspondante."));
                }
                for (i, (key, name)) in matches.enumerate() {
                    let key = key.clone();
                    content = content.child(
                        div().child(
                            Button::new(("associate-live", i))
                                .label(name.clone())
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.associate(&key, window, cx)
                                })),
                        ),
                    );
                }
            }
        } else {
            content = match &first.recipe {
                None => content.child(muted("Chargement de la recette…")),
                Some(Ok(None)) => content.child(muted("Recette introuvable sur le Wiki.")),
                Some(Err(message)) => {
                    content.child(muted(format!("Recette indisponible · {message}")))
                }
                Some(Ok(Some(recipe))) => content
                    .child(heading("Matériaux nécessaires"))
                    .when(recipe.ingredients.is_empty(), |d| {
                        d.child(muted("Aucun matériau répertorié."))
                    })
                    .children(recipe.ingredients.iter().map(|ingredient| {
                        div()
                            .flex()
                            .justify_between()
                            .gap_2()
                            .child(resource(&ingredient.name))
                            .child(muted(ingredient_metadata(ingredient)))
                    })),
            };
        }
        div()
            .absolute()
            .top(px(20.))
            .right(px(30.))
            .w(width)
            .children((1..count.min(3)).rev().map(|i| {
                let offset = px(i as f32 * 6.);
                div()
                    .absolute()
                    .top(offset)
                    .left(offset)
                    .size_full()
                    .rounded_lg()
                    .bg(rgb(0x17273b))
                    .border_1()
                    .border_color(rgb(accent))
            }))
            .child(body.relative().max_h(height).child(content))
    }
}

#[cfg(windows)]
fn play_chime() {
    use windows_sys::Win32::Media::Audio::{PlaySoundA, SND_MEMORY, SND_NODEFAULT, SND_SYNC};
    static WAVE: &[u8] = include_bytes!("../assets/blueprint-acquired.wav");
    // Synchronous on the audio worker so bursts play in order. The WAV lives for the process lifetime.
    unsafe {
        PlaySoundA(
            WAVE.as_ptr(),
            std::ptr::null_mut(),
            SND_MEMORY | SND_NODEFAULT | SND_SYNC,
        );
    }
}

#[cfg(not(windows))]
fn play_chime() {}

#[cfg(all(test, windows))]
mod tests {
    use super::{Catalog, Connection, LiveBlueprints};
    use crate::{
        backend::{Member, tests::fixture_with_timeout},
        theme::{self, Preferences},
    };
    use corpo_core::storage;
    use gpui_kit::component::theme::{Theme, ThemeMode};
    use gpui_kit::{AppContext, WindowOptions};
    use serde_json::json;
    use std::{fs, time::Duration};

    #[test]
    fn old_preferences_enable_the_monitor_and_opt_out_round_trips() {
        let prefs: Preferences = serde_json::from_value(json!({"endpoint": ""})).unwrap();
        assert!(prefs.detect_blueprints && Preferences::default().detect_blueprints);
        let disabled = Preferences {
            detect_blueprints: false,
            ..prefs
        };
        assert!(
            !serde_json::from_value::<Preferences>(serde_json::to_value(disabled).unwrap())
                .unwrap()
                .detect_blueprints
        );
    }

    #[test]
    #[ignore = "requires Windows desktop and LOCALAPPDATA in an isolated temporary directory"]
    fn acquisitions_while_minimized_retry_and_keep_their_cards_until_dismissed() {
        let local = std::env::var_os("LOCALAPPDATA").unwrap();
        assert!(std::path::Path::new(&local).starts_with(std::env::temp_dir()));
        let ok =
            |added, existing| json!({"ok":true,"player":"Ada","added":added,"existing":existing});
        let directory = tempfile::tempdir().unwrap();
        let folder = directory.path().join("LIVE");
        fs::create_dir(&folder).unwrap();
        let root = storage::app_data_dir().unwrap();
        storage::write_json(
            &root.join("blueprint-categories.json"),
            &Catalog {
                names: [("surveyor".into(), "Surveyor".into())].into(),
                ..Default::default()
            },
        )
        .unwrap();
        storage::write_json(
            &root.join("blueprint-labels.json"),
            &json!({"item_radar":"Surveyor"}),
        )
        .unwrap();
        let (api, server) = fixture_with_timeout(
            vec![
                json!({"ok":false,"error":"temporary"}),
                json!({"ok":true,"player":"Ada","added":1,"existing":0,"wishlist_removed":1}),
                ok(0, 1),
                ok(1, 0),
            ],
            Duration::from_secs(30),
        );
        gpui_kit::application()
            .with_assets(gpui_kit::assets::Assets)
            .run(move |cx| {
                gpui_kit::init(cx);
                Theme::change(ThemeMode::Dark, None, cx);
                theme::load_fonts(cx).unwrap();
                let mut entities = None;
                let (handle, _) =
                    gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                        let member: Member = serde_json::from_value(
                            json!({"id":"pilot-1","handle":"Ada","display_name":"Ada"}),
                        )
                        .unwrap();
                        let account = cx.new(|cx| Connection::new(window, cx));
                        account.update(cx, |a, cx| a.install_test_session(api, member, cx));
                        let api = account.read(cx).api().unwrap().clone();
                        let live =
                            cx.new(|cx| LiveBlueprints::new(account.clone(), api, window, cx));
                        entities = Some((account, live.clone()));
                        live
                    })
                    .unwrap();
                let (account, live) = entities.unwrap();
                live.update(cx, |v,cx| v.watch(Some(folder.to_string_lossy().into_owned()),cx));
                let executor = cx.background_executor().clone();
                cx.spawn(async move |cx| {
                    for _ in 0..200 {
                        executor.timer(Duration::from_millis(50)).await;
                        if cx.update(|cx| account.read(cx).journal_status.is_some()) { break; }
                    }
                    assert!(cx.update(|cx| account.read(cx).journal_status.is_some()));
                    cx.update(|cx| cx.update_window(handle, |_, window, _| window.minimize_window()).unwrap());
                    let notices = ["Received Blueprint: Surveyor", "Received Blueprint: Surveyor", "Plan Reçu : Mon radar"]
                        .map(|label| format!("<time> [Notice] <SHUDEvent_OnNotification> Added notification \"{label}: \" [42] to queue.\n")).concat();
                    fs::write(folder.join("Game.log"), notices).unwrap();
                    for _ in 0..400 {
                        executor.timer(Duration::from_millis(50)).await;
                        if cx.update(|cx| live.read(cx).cards.len() == 3) { break; }
                    }
                    cx.update(|cx| {
                        let v = live.read(cx);
                        assert_eq!(v.cards.len(),3);
                        assert_eq!(v.outbox.as_ref().unwrap().load().unwrap().0.len(),2);
                    });
                    // Wait for the simulated failure, its retry and both acknowledgements.
                    for _ in 0..100 {
                        executor.timer(Duration::from_millis(50)).await;
                        if cx.update(|cx| live.read(cx).pending.is_empty()) {
                            break;
                        }
                    }
                    cx.update(|cx| {
                        cx.update_window(handle, |_, window, cx| {
                            live.update(cx, |v, cx| {
                                assert!(!window.is_window_active());
                                assert_eq!(v.cards[0].status, "Ajouté à tes blueprints. Retiré de ta wishlist.");
                                assert_eq!(v.cards[1].status, "Déjà recensé dans tes blueprints.");
                                v.dismiss(window, cx);
                                v.dismiss(window, cx);
                                assert_eq!(v.cards[0].name, "Mon radar");
                                v.associate("surveyor", window, cx);
                                assert_eq!(v.cards[0].name, "Surveyor");
                                v.dismiss(window, cx);
                            })
                        })
                        .unwrap()
                    });
                    for _ in 0..50 {
                        executor.timer(Duration::from_millis(50)).await;
                        if cx.update(|cx| live.read(cx).pending.is_empty()) {
                            break;
                        }
                    }
                    cx.update(|cx| {
                        let v = live.read(cx);
                        assert!(v.cards.is_empty() && v.pending.is_empty());
                        assert!(v.outbox.as_ref().unwrap().load().unwrap().0.is_empty());
                        cx.quit();
                    });
                })
                .detach();
            });
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 4);
        for request in requests {
            assert_eq!(request["action"], "blueprints_import");
            assert_eq!(
                request["blueprints"],
                json!([{"name":"Surveyor","category":""}])
            );
        }
    }
}
