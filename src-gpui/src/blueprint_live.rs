mod player_alerts;

use std::{
    collections::{HashSet, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use corpo_core::{
    blueprint_import,
    blueprint_monitor::{Catalog, Detection, Event, Monitor},
    presence::PresenceSnapshot,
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
    corporation::Corporation,
    dashboard::muted,
    expense_queue::{PendingEntry, PendingQueue},
    theme::{BACKGROUND, card, heading},
};

#[derive(Clone, Deserialize, Serialize)]
struct Pending {
    id: String,
    payload: Value,
    #[serde(default)]
    recovered_name: Option<String>,
    #[serde(default)]
    cached_recipe: Option<blueprint_import::CachedRecipe>,
}

impl PendingEntry for Pending {
    const DIRECTORY: &'static str = "pending-blueprint-imports";
    const ID_PREFIX: &'static str = "bp_";
    fn id(&self) -> &str {
        &self.id
    }
}

struct Acquisition {
    serial: Option<u64>,
    id: String,
    name: String,
    unidentified: Option<Arc<Catalog>>,
    status: String,
    recipe: Option<Result<Option<blueprint_wiki::Recipe>, String>>,
}

#[derive(Default)]
struct PresenceQueue {
    live: Option<crate::telemetry::Reading>,
    log_shard: String,
    pending: Option<(PresenceSnapshot, Instant)>,
    last_sent: Option<PresenceSnapshot>,
    last_post: Option<(String, bool, Instant)>,
    sending: bool,
    disabled: bool,
}

impl PresenceQueue {
    fn sync_telemetry(
        &mut self,
        reading: Option<&crate::telemetry::Reading>,
        now: Instant,
        realtime: bool,
    ) {
        if self.live.as_ref() == reading {
            return;
        }
        // Cancel delayed updates from the previous source.
        if self.live.is_some() != reading.is_some() {
            self.pending = None;
        }
        self.live = reading.cloned();
        self.queue_telemetry(now, realtime);
    }

    fn sync_log_shard(&mut self, shard: String, now: Instant, realtime: bool) {
        if self.log_shard == shard {
            return;
        }
        self.log_shard = shard;
        if self.live.as_ref().is_some_and(|r| r.shard.is_empty()) {
            self.queue_telemetry(now, realtime);
        }
    }

    fn queue_telemetry(&mut self, now: Instant, realtime: bool) {
        if let Some(reading) = self.live.as_ref().filter(|r| !r.position.is_empty()) {
            self.push(
                PresenceSnapshot {
                    telemetry: true,
                    position: reading.position.clone(),
                    shard: reading.shard_or(&self.log_shard).to_owned(),
                    updated_at: jiff::Timestamp::now().to_string(),
                },
                now,
                realtime,
            );
        }
    }

    fn push(&mut self, snapshot: PresenceSnapshot, now: Instant, realtime: bool) {
        if self.disabled || snapshot.telemetry != self.live.is_some() {
            return;
        }
        let mut due = now + Duration::from_secs(if realtime { 1 } else { 5 });
        if !realtime
            && let Some((shard, telemetry, posted)) = &self.last_post
            && *telemetry == snapshot.telemetry
            && (snapshot.shard.is_empty() || *shard == snapshot.shard)
        {
            due = due.max(*posted + Duration::from_secs(60));
        }
        self.pending = Some((snapshot, due));
    }

    fn redundant(&self, next: &PresenceSnapshot, server: Option<&crate::backend::Member>) -> bool {
        let (shard, position, telemetry) = if let Some(m) = server {
            let time = |s: &str| s.parse::<jiff::Timestamp>().ok();
            if time(&m.presence_at) > time(&next.updated_at) {
                return true;
            }
            (&m.shard, &m.position, m.telemetry)
        } else if let Some(last) = &self.last_sent {
            (&last.shard, &last.position, last.telemetry)
        } else {
            return false;
        };
        // As in updateMemberPresenceV2, omitted fields are retained and a
        // shard-only update keeps the source of the last known position.
        (next.shard.is_empty() || &next.shard == shard)
            && (next.position.is_empty()
                || (next.telemetry == telemetry && &next.position == position))
    }

    fn failed(&mut self, error: &ApiError, snapshot: PresenceSnapshot, now: Instant) {
        match error {
            ApiError::UnknownAction | ApiError::InvalidToken => {
                self.disabled = true;
                self.pending = None;
            }
            ApiError::Backend(_) => {
                if snapshot.telemetry == self.live.is_some() {
                    self.pending
                        .get_or_insert((snapshot, now + Duration::from_secs(120)));
                }
            }
        }
    }
}

pub struct LiveBlueprints {
    corporation: Entity<Corporation>,
    member_id: String,
    presence: PresenceQueue,
    alert_filter: player_alerts::AlertFilter,
    alert_task: Option<Task<()>>,
    presence_timer: Option<Task<()>>,
    detection: Detection,
    account: WeakEntity<Connection>,
    api: Arc<Authenticated>,
    folder: Option<String>,
    listener: Option<(Monitor, Task<()>)>,
    history: Option<Task<()>>,
    cards: VecDeque<Acquisition>,
    search: Entity<InputState>,
    outbox: Option<Arc<PendingQueue<Pending>>>,
    pending: VecDeque<Pending>,
    sending: bool,
    backoff: Duration,
}

impl EventEmitter<Imported> for LiveBlueprints {}

impl LiveBlueprints {
    pub fn new(
        corporation: Entity<Corporation>,
        account: Entity<Connection>,
        api: Arc<Authenticated>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.subscribe(&account, |this, _, event: &crate::telemetry::Alert, cx| {
            this.player_alert(event.kind, event.time, true, false, cx);
        })
        .detach();
        let session = account.read(cx);
        let member_id = session.member().expect("authenticated member").id.clone();
        let outbox = PendingQueue::open(session.endpoint(), &member_id);
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Rechercher une recette du Wiki"));
        cx.subscribe(&search, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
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
            corporation,
            member_id,
            presence: PresenceQueue::default(),
            alert_filter: Default::default(),
            alert_task: None,
            presence_timer: None,
            detection: Detection::Off,
            api,
            account: account.downgrade(),
            folder: None,
            listener: None,
            history: None,
            search,
            cards: VecDeque::new(),
            outbox: outbox.map(Arc::new),
            pending: entries.into(),
            sending: false,
            backoff: Duration::from_secs(3),
        };
        this.flush(cx);
        this
    }

    pub fn watch(&mut self, folder: Option<String>, detection: Detection, cx: &mut Context<Self>) {
        if self.folder == folder && self.detection == detection {
            return;
        }
        self.detection = detection;
        if self.folder != folder {
            self.presence.sync_log_shard(
                String::new(),
                Instant::now(),
                self.corporation.read(cx).presence_synced,
            );
            if self.presence.live.is_none() {
                self.presence_timer = None;
                self.presence.pending = None;
            } else {
                self.schedule_presence(cx);
            }
        }
        self.listener = None;
        self.history = None;
        self.folder = folder.clone();
        let Some(folder) = folder else { return };
        let (tx, rx) = async_channel::unbounded();
        // Keep the requested mode stable when saving completion, so the live tail isn't restarted.
        let detection = if detection == Detection::WithHistory
            && self
                .account
                .upgrade()
                .is_some_and(|a| a.read(cx).needs_blueprint_history(&self.member_id))
        {
            Detection::FullHistory
        } else {
            detection
        };
        let monitor = Monitor::start(
            folder,
            detection,
            self.presence.live.is_none(),
            move |event| {
                let _ = tx.try_send(event);
            },
        );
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

    pub fn log_shard(&self) -> &str {
        &self.presence.log_shard
    }

    pub fn sync_telemetry(
        &mut self,
        reading: Option<&crate::telemetry::Reading>,
        cx: &mut Context<Self>,
    ) {
        if let Some((monitor, _)) = &mut self.listener {
            monitor.set_log_positions(reading.is_none());
        }
        self.presence.sync_telemetry(
            reading,
            Instant::now(),
            self.corporation.read(cx).presence_synced,
        );
        self.schedule_presence(cx);
    }

    fn on_event(&mut self, event: Event, cx: &mut Context<Self>) {
        if !self.current_session(cx) {
            return;
        }
        match event {
            Event::LogShard(shard) => {
                self.presence.sync_log_shard(
                    shard,
                    Instant::now(),
                    self.corporation.read(cx).presence_synced,
                );
                self.schedule_presence(cx);
            }
            Event::RefineryCompleted(completion) => {
                if let Some(account) = self.account.upgrade() {
                    let session = account.read(cx);
                    crate::notifications::deliver_notification(
                        &crate::notifications::refinery_notification(completion),
                        session.notifications(),
                        session.accent().color(),
                    );
                }
            }
            Event::PlayerAlert {
                kind,
                occurred_at,
                historical,
            } => {
                if let Ok(time) = occurred_at.parse() {
                    self.player_alert(kind, time, false, historical, cx);
                }
            }
            Event::Presence(snapshot) => {
                self.presence.push(
                    snapshot,
                    Instant::now(),
                    self.corporation.read(cx).presence_synced,
                );
                self.schedule_presence(cx);
            }
            Event::Status(message) => {
                let _ = self.account.update(cx, |account, cx| {
                    account.journal_status = Some(message);
                    cx.notify();
                });
            }
            Event::History {
                keys,
                catalog,
                full_scan_complete,
            } => self.recover(keys, catalog, full_scan_complete, cx),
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
                    if let Some(card) = self.cards.iter_mut().find(|c| c.serial == Some(serial)) {
                        id = card.id.clone();
                        card.unidentified = Some(catalog.clone());
                        card.status = prompt.into();
                    }
                } else {
                    self.cards.push_back(Acquisition {
                        serial: Some(serial),
                        id: id.clone(),
                        name: label,
                        unidentified: Some(catalog.clone()),
                        status: prompt.into(),
                        recipe: None,
                    });
                }
                if let Some(key) = key {
                    let toast_body = (!revisited)
                        .then(|| "Nouveau blueprint acquis et ajouté à tes blueprints.".to_owned());
                    self.resolve(&id, &key, &catalog, toast_body, cx);
                } else if !revisited && let Some(card) = self.cards.iter().find(|c| c.id == id) {
                    let title = card.name.clone();
                    self.notify_acquisition(
                        &title,
                        "Nouveau blueprint détecté — sélectionne la recette dans l’application.",
                        None,
                        cx,
                    );
                }
                cx.notify();
            }
        }
    }

    fn recover(
        &mut self,
        keys: Vec<String>,
        catalog: Arc<Catalog>,
        full_scan_complete: bool,
        cx: &mut Context<Self>,
    ) {
        let Some((member_id, handle)) = self.account.upgrade().and_then(|account| {
            account
                .read(cx)
                .member()
                .map(|m| (m.id.clone(), m.handle.clone()))
        }) else {
            return;
        };
        let api = self.api.clone();
        if keys.is_empty() {
            if full_scan_complete {
                let _ = self
                    .account
                    .update(cx, |a, cx| a.mark_blueprint_history(&member_id, cx));
            }
            return;
        }
        let outbox = self.outbox.clone();
        self.history = Some(cx.spawn(async move |view, cx| {
            let mut delay = Duration::from_secs(3);
            let rows = loop {
                let api = api.clone();
                match cx.background_spawn(async move { api.blueprints() }).await {
                    Ok(rows) => break rows,
                    Err(ApiError::InvalidToken) => {
                        let _ = view.update(cx, |this, cx| {
                            let _ = this
                                .account
                                .update(cx, |account, cx| account.reject_token(&this.api, cx));
                        });
                        return;
                    }
                    Err(error) => {
                        let retry = matches!(error, ApiError::Backend(_));
                        let message = format!(
                            "Vérification des blueprints en attente · {}",
                            error.message()
                        );
                        if view
                            .update(cx, |this, cx| this.on_event(Event::Status(message), cx))
                            .is_err()
                            || !retry
                        {
                            return;
                        }
                        cx.background_executor().timer(delay).await;
                        delay = (delay * 2).min(Duration::from_secs(120));
                    }
                }
            };
            let Ok(Some(missing)) = view.update(cx, |this, cx| {
                if !this.current_session(cx) || this.detection != Detection::WithHistory {
                    return None;
                }
                if delay > Duration::from_secs(3) {
                    this.on_event(Event::Status("Surveillance du journal active.".into()), cx);
                }
                let owned = rows
                    .iter()
                    .filter(|row| row.held_by(&member_id, &handle))
                    .map(|row| row.name.as_str());
                let pending = this
                    .pending
                    .iter()
                    .filter_map(|entry| entry.payload["blueprints"][0]["name"].as_str());
                let known: HashSet<_> = owned
                    .chain(pending)
                    .filter_map(|name| catalog.canonical_key(&blueprint_import::recipe_key(name)))
                    .collect();
                Some(
                    keys.into_iter()
                        .filter(|key| !known.contains(key.as_str()))
                        .collect::<Vec<_>>(),
                )
            }) else {
                return;
            };

            let mut complete = full_scan_complete;
            for key in missing {
                let payload =
                    match blueprint_import::prepare_payload(&catalog, std::slice::from_ref(&key)) {
                        Ok(payload) => payload,
                        Err(error) => {
                            complete = false;
                            let _ =
                                view.update(cx, |this, cx| this.on_event(Event::Status(error), cx));
                            continue;
                        }
                    };
                let entry = Pending {
                    id: format!("bp_{}", Uuid::new_v4()),
                    payload,
                    recovered_name: Some(catalog.names[&key].clone()),
                    cached_recipe: catalog.recipes.get(&key).cloned(),
                };
                // Archive imports can involve hundreds of atomic disk writes.
                let queue = outbox.clone();
                let (entry, saved) = cx
                    .background_spawn(async move {
                        let saved = queue.is_some_and(|q| q.save(&entry).is_ok());
                        (entry, saved)
                    })
                    .await;
                complete &= saved;
                if view
                    .update(cx, |this, cx| {
                        this.pending.push_back(entry);
                        this.flush(cx);
                    })
                    .is_err()
                {
                    return;
                }
            }
            if complete {
                let _ = view.update(cx, |this, cx| {
                    if this.current_session(cx) {
                        let _ = this
                            .account
                            .update(cx, |a, cx| a.mark_blueprint_history(&member_id, cx));
                    }
                });
            }
        }));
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

    fn schedule_presence(&mut self, cx: &mut Context<Self>) {
        #[cfg(windows)]
        if crate::updates::applying() {
            return;
        }
        if self.presence.sending || !self.current_session(cx) {
            return;
        }
        let Some((next, due)) = &self.presence.pending else {
            return;
        };
        let data = self.corporation.read(cx);
        let own = data
            .members
            .as_ref()
            .and_then(|s| s.rows.iter().find(|m| m.id == self.member_id));
        if self.presence.redundant(next, own) {
            self.presence.pending = None;
            self.presence_timer = None;
            return;
        }
        let mut wait = due.saturating_duration_since(Instant::now());
        if data.reading && data.members.is_none() {
            wait = wait.max(Duration::from_secs(1))
        }
        if !wait.is_zero() {
            let timer = cx.background_executor().timer(wait);
            self.presence_timer = Some(cx.spawn(async move |view, cx| {
                timer.await;
                let _ = view.update(cx, |this, cx| this.schedule_presence(cx));
            }));
            return;
        }
        let (snapshot, _) = self.presence.pending.take().unwrap();
        self.presence.sending = true;
        self.presence.last_post =
            Some((snapshot.shard.clone(), snapshot.telemetry, Instant::now()));
        let link = data.presence_link.clone();
        let api = self.api.clone();
        #[cfg(windows)]
        let write = crate::updates::PendingWrite::new();
        let request = cx.background_spawn(async move {
            #[cfg(windows)]
            let _write = write;
            let result = link
                .send(&snapshot)
                .map(Ok)
                .unwrap_or_else(|| api.update_member_presence(&snapshot));
            (snapshot, result)
        });
        cx.spawn(async move |view, cx| {
            let (snapshot, result) = request.await;
            let _ = view.update(cx, |this, cx| {
                if !this.current_session(cx) {
                    return;
                }
                this.presence.sending = false;
                match result {
                    Ok(saved) => {
                        this.presence.last_sent = Some(snapshot);
                        if saved.id == this.member_id {
                            this.corporation
                                .update(cx, |data, cx| data.apply_presence(saved, cx));
                        }
                    }
                    Err(error) => {
                        this.presence.failed(&error, snapshot, Instant::now());
                        if matches!(error, ApiError::InvalidToken) {
                            let _ = this
                                .account
                                .update(cx, |a, cx| a.reject_token(&this.api, cx));
                            return;
                        }
                    }
                }
                this.schedule_presence(cx);
            });
        })
        .detach();
    }

    fn current_session(&self, cx: &App) -> bool {
        self.account.upgrade().is_some_and(|a| {
            a.read(cx)
                .api()
                .is_some_and(|api| Arc::ptr_eq(api, &self.api))
        })
    }

    fn notify_acquisition(&self, title: &str, body: &str, image: Option<&RenderImage>, cx: &App) {
        let Some(account) = self.account.upgrade() else {
            return;
        };
        let session = account.read(cx);
        let event = crate::backend::NotificationEvent {
            check_for_update: false,
            id: format!("bp_notif_{}", Uuid::new_v4()),
            category: "blueprint_acquired".into(),
            badge: "Blueprints · Acquisition".into(),
            title: title.to_owned(),
            body: body.to_owned(),
            color: None,
            sound: true,
            sound_name: Some("blueprint-acquired".into()),
            image_url: None,
            icon: None,
        };
        let thumb =
            image.and_then(|img| crate::notifications::ToastImage::from_render_image(img, 56));
        crate::notifications::deliver_notification_with_image(
            &event,
            thumb,
            session.notifications(),
            session.accent().color(),
        );
    }

    fn queue_import(&mut self, pending: Pending, cx: &mut Context<Self>) -> bool {
        let saved = self
            .outbox
            .as_ref()
            .is_some_and(|q| q.save(&pending).is_ok());
        self.pending.push_back(pending);
        self.flush(cx);
        saved
    }

    fn resolve(
        &mut self,
        id: &str,
        key: &str,
        catalog: &Catalog,
        toast_body: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let payload = match blueprint_import::prepare_payload(catalog, &[key.to_owned()]) {
            Ok(payload) => payload,
            Err(message) => {
                if let Some(card) = self.cards.iter_mut().find(|c| c.id == id) {
                    card.status = message;
                    let title = card.name.clone();
                    if let Some(body) = toast_body {
                        self.notify_acquisition(&title, &body, None, cx);
                    }
                }
                return;
            }
        };
        let name = catalog.names[key].clone();
        let cached_recipe = catalog.recipes.get(key).cloned();
        let id = id.to_owned();
        let pending = Pending {
            id: id.clone(),
            payload,
            recovered_name: None,
            cached_recipe: None,
        };
        let saved = self.queue_import(pending, cx);
        if let Some(card) = self.cards.iter_mut().find(|c| c.id == id) {
            card.name = name.clone();
            card.unidentified = None;
            card.status = if saved {
                "Enregistrement en attente…"
            } else {
                "Sauvegarde locale indisponible. Enregistrement en attente…"
            }
            .into();
            self.load_recipe(id, name, cached_recipe, toast_body, cx);
        } else if let Some(body) = toast_body {
            self.notify_acquisition(&name, &body, None, cx);
        }
    }

    fn load_recipe(
        &mut self,
        id: String,
        name: String,
        cached_recipe: Option<blueprint_import::CachedRecipe>,
        toast_body: Option<String>,
        cx: &mut Context<Self>,
    ) {
        const IMAGE_WAIT_TIMEOUT: Duration = Duration::from_millis(1500);
        let delivered = Arc::new(AtomicBool::new(false));
        if let Some(body) = toast_body.clone() {
            let delivered_timeout = delivered.clone();
            let title_timeout = name.clone();
            let timer = cx.background_executor().timer(IMAGE_WAIT_TIMEOUT);
            cx.spawn(async move |view, cx| {
                timer.await;
                if !delivered_timeout.swap(true, Ordering::AcqRel) {
                    let _ = view.update(cx, |this, cx| {
                        this.notify_acquisition(&title_timeout, &body, None, cx);
                    });
                }
            })
            .detach();
        }
        let title_for_toast = name.clone();
        let recipe_id = cached_recipe.as_ref().and_then(|r| r.uuid.parse().ok());
        if let Some(summary) = cached_recipe
            && let Some(recipe) = blueprint_wiki::catalog_recipe_preview(&name, summary)
            && let Some(card) = self.cards.iter_mut().find(|c| c.id == id)
        {
            card.recipe = Some(Ok(Some(recipe)));
        }
        let request = cx.background_spawn(async move { blueprint_wiki::recipe(&name, recipe_id) });
        cx.spawn(async move |view, cx| {
            let recipe = request.await;
            let _ = view.update(cx, |this, cx| {
                if let Some(body) = toast_body
                    && !delivered.swap(true, Ordering::AcqRel)
                {
                    let image = recipe
                        .as_ref()
                        .ok()
                        .and_then(|opt| opt.as_ref())
                        .and_then(|r| r.image.as_deref());
                    this.notify_acquisition(&title_for_toast, &body, image, cx);
                }
                if let Some(card) = this.cards.iter_mut().find(|c| c.id == id) {
                    // A failed enrichment must never replace a usable local preview.
                    if card.recipe.is_none()
                        || matches!(&recipe, Ok(Some(r)) if r.notice.is_none() && !r.ingredients.is_empty())
                    {
                        card.recipe = Some(recipe);
                    }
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
                    self.resolve(&id, key, &catalog, None, cx);
                }
                self.search
                    .update(cx, |input, cx| input.set_value("", window, cx));
            }
            Err(error) => card.status = error,
        }
        cx.notify();
    }

    fn flush(&mut self, cx: &mut Context<Self>) {
        #[cfg(windows)]
        if crate::updates::applying() {
            return;
        }
        if self.sending || !self.current_session(cx) {
            return;
        }
        let Some(entry) = self.pending.front().cloned() else {
            return;
        };
        self.sending = true;
        let api = self.api.clone();
        #[cfg(windows)]
        let write = crate::updates::PendingWrite::new();
        let request = cx.background_spawn(async move {
            #[cfg(windows)]
            let _write = write;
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
                        // A live acquisition or another client may have imported it since the scan.
                        if result.added > 0
                            && let Some(name) = entry.recovered_name
                            && this.current_session(cx)
                        {
                            this.cards.push_back(Acquisition {
                                serial: None,
                                id: entry.id.clone(),
                                name: name.clone(),
                                unidentified: None,
                                status: message.clone(),
                                recipe: None,
                            });
                            this.load_recipe(
                                entry.id.clone(),
                                name,
                                entry.cached_recipe,
                                Some(message.clone()),
                                cx,
                            );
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
                    .when_some(recipe.notice, |d, message| d.child(muted(message)))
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

#[cfg(all(test, windows))]
mod tests {
    use super::{Catalog, Connection, Detection, LiveBlueprints};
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
    fn presence_reaches_member_list_with_blueprint_detection_off() {
        check_presence_upload(None);
    }

    #[test]
    #[ignore = "requires Windows desktop and LOCALAPPDATA in an isolated temporary directory"]
    fn presence_reaches_member_list_from_telemetry_even_when_logs_disagree() {
        check_presence_upload(Some("pub_use1b_1_422"));
    }

    #[test]
    #[ignore = "requires Windows desktop and LOCALAPPDATA in an isolated temporary directory"]
    fn presence_reaches_member_list_with_log_shard_and_telemetry_location() {
        check_presence_upload(Some(""));
    }

    #[test]
    #[ignore = "requires Windows desktop and LOCALAPPDATA in an isolated temporary directory"]
    fn player_alerts_preserve_order_and_use_the_signed_in_account() {
        use crate::corporation::Corporation;
        use corpo_core::{blueprint_monitor::Event, presence::PlayerAlert};
        let local = std::env::var_os("LOCALAPPDATA").unwrap();
        assert!(std::path::Path::new(&local).starts_with(std::env::temp_dir()));
        let (api, server) = fixture_with_timeout(vec![json!({}); 4], Duration::from_secs(10));
        gpui_kit::application()
            .with_assets(gpui_kit::assets::Assets)
            .run(move |cx| {
                gpui_kit::init(cx);
                let mut session = None;
                gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                    let account = cx.new(|cx| Connection::new(window, cx));
                    let profile = serde_json::from_value(
                        json!({"id":"pilot-1","handle":"Ada","display_name":"Ada"}),
                    )
                    .unwrap();
                    account.update(cx, |a, cx| a.install_test_session(api, profile, cx));
                    let api = account.read(cx).api().unwrap().clone();
                    let data = cx.new(|_| Corporation::new(api.clone(), account.downgrade()));
                    let live =
                        cx.new(|cx| LiveBlueprints::new(data, account.clone(), api, window, cx));
                    let now = jiff::Timestamp::now();
                    let kinds = [PlayerAlert::Incapacitation, PlayerAlert::Death];
                    live.update(cx, |v, cx| {
                        for kind in kinds {
                            v.on_event(
                                Event::PlayerAlert {
                                    kind,
                                    occurred_at: (now - jiff::SignedDuration::from_secs(5))
                                        .to_string(),
                                    historical: false,
                                },
                                cx,
                            );
                        }
                    });
                    account.update(cx, |a, cx| {
                        for (status, alerts) in crate::telemetry::tests::stationary_player_updates()
                        {
                            a.accept_telemetry_update(status, alerts, cx);
                        }
                    });
                    session = Some(account);
                    live
                })
                .unwrap();
                cx.spawn(async move |cx| {
                    let requests = cx
                        .background_spawn(async move { server.join().unwrap() })
                        .await;
                    let mut sources = Vec::new();
                    for request in requests {
                        assert_eq!(request.method, "POST");
                        assert_eq!(request.body.as_object().unwrap().len(), 3);
                        assert!(request.body.get("handle").is_none());
                        sources.push((request.path, request.body["telemetry"].as_bool().unwrap()));
                    }
                    assert_eq!(
                        sources,
                        [
                            ("/v1/incapacitation".to_string(), false),
                            ("/v1/death".to_string(), false),
                            ("/v1/incapacitation".to_string(), true),
                            ("/v1/death".to_string(), true)
                        ]
                    );
                    drop(session);
                    cx.update(|cx| cx.quit());
                })
                .detach();
            });
    }

    fn check_presence_upload(telemetry_shard: Option<&'static str>) {
        let telemetry = telemetry_shard.is_some();
        use crate::corporation::{Corporation, View};
        let local = std::env::var_os("LOCALAPPDATA").unwrap();
        assert!(std::path::Path::new(&local).starts_with(std::env::temp_dir()));
        let directory = tempfile::tempdir().unwrap();
        let folder = directory.path().join("LIVE");
        fs::create_dir(&folder).unwrap();
        let time = "2026-01-01T10:00:00.123Z";
        fs::write(
            folder.join("Game.log"),
            format!(
                "<{time}> [Notice] <Join PU> shard[pub_euw1b_1_510]\n\
             <{time}> [Notice] <RequestLocationInventory> Location[Stanton2_Orison]\n"
            ),
        )
        .unwrap();
        storage::write_json(
            &storage::app_data_dir().unwrap().join("locations-cache.json"),
            &json!([{"name":"Orison","parent":"Crusader","system":"Stanton","label":"Orison · Crusader · Stanton"}]),
        ).unwrap();
        let member = json!({"id":"pilot-1","handle":"Ada","display_name":"Ada"});
        let (shard, location, parent, system, label) = if telemetry {
            (
                telemetry_shard
                    .filter(|s| !s.is_empty())
                    .unwrap_or("pub_euw1b_1_510"),
                "Rayari Embleton Hub",
                "Nyx I",
                "Nyx",
                "Rayari Embleton Hub · Nyx I · Nyx",
            )
        } else {
            (
                "pub_euw1b_1_510",
                "Orison",
                "Crusader",
                "Stanton",
                "Orison · Crusader · Stanton",
            )
        };
        let saved = json!({
            "id":"pilot-1", "shard":shard, "telemetry":telemetry,
            "location_name":location, "parent_name":parent, "system_name":system, "presence_at":time
        });
        let (api, server) =
            fixture_with_timeout(vec![json!([member]), saved], Duration::from_secs(20));
        gpui_kit::application()
            .with_assets(gpui_kit::assets::Assets)
            .run(move |cx| {
                gpui_kit::init(cx);
                let mut entities = None;
                gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                    let account = cx.new(|cx| Connection::new(window, cx));
                    let profile = serde_json::from_value(member).unwrap();
                    account.update(cx, |a, cx| a.install_test_session(api, profile, cx));
                    let api = account.read(cx).api().unwrap().clone();
                    let data = cx.new(|_| Corporation::new(api.clone(), account.downgrade()));
                    let live = cx.new(|cx| {
                        LiveBlueprints::new(data.clone(), account.clone(), api, window, cx)
                    });
                    data.update(cx, |d, cx| d.visit(Some(View::Members), cx));
                    live.update(cx, |v, cx| {
                        if let Some(telemetry_shard) = telemetry_shard {
                            v.sync_telemetry(
                                Some(&crate::telemetry::Reading {
                                    state: 3,
                                    shard: telemetry_shard.into(),
                                    position: corpo_core::presence::Position {
                                        system_name: system.into(),
                                        parent_name: parent.into(),
                                        location_name: location.into(),
                                    },
                                }),
                                cx,
                            );
                        }
                        v.watch(
                            Some(folder.to_string_lossy().into_owned()),
                            Detection::Off,
                            cx,
                        );
                    });
                    entities = Some((account, data));
                    live
                })
                .unwrap();
                let (account, data) = entities.unwrap();
                let executor = cx.background_executor().clone();
                cx.spawn(async move |cx| {
                    for _ in 0..300 {
                        executor.timer(Duration::from_millis(50)).await;
                        if cx.update(|cx| {
                            data.read(cx).members.as_ref().is_some_and(|s| {
                                s.rows
                                    .iter()
                                    .any(|m| m.presence_at == time && m.location == label)
                            })
                        }) {
                            break;
                        }
                    }
                    cx.update(|cx| {
                        let row = &data.read(cx).members.as_ref().unwrap().rows[0];
                        assert_eq!(row.shard, shard);
                        assert_eq!(row.telemetry, telemetry);
                        assert_eq!(row.presence_at, time);
                        assert_eq!(row.location, label);
                        drop(account);
                        cx.quit();
                    });
                })
                .detach();
            });
        let requests = server.join().unwrap();
        assert_eq!(requests[1].method, "PUT");
        assert_eq!(requests[1].path, "/v1/presence/v2");
        if telemetry {
            assert_ne!(requests[1].body["presence_at"], time);
        } else {
            assert_eq!(requests[1].body["presence_at"], time);
        }
        assert_eq!(requests[1].body["telemetry"], telemetry);
        assert_eq!(requests[1].body["location_name"], location);
        assert_eq!(requests[1].body["parent_name"], parent);
        assert!(requests[1].body.get("location_id").is_none());
        assert_eq!(requests[1].body["system_name"], system);
        assert!(requests[1].body.get("location").is_none());
        assert_eq!(requests[1].body["shard"], shard);
    }

    #[test]
    #[ignore = "requires Windows desktop and LOCALAPPDATA in an isolated temporary directory"]
    fn startup_notifies_only_for_confirmed_new_personal_blueprints() {
        use crate::backend::tests::MockResponse;
        let local = std::env::var_os("LOCALAPPDATA").unwrap();
        assert!(std::path::Path::new(&local).starts_with(std::env::temp_dir()));
        let directory = tempfile::tempdir().unwrap();
        let folder = directory.path().join("LIVE");
        fs::create_dir_all(folder.join("logbackups")).unwrap();
        let notice = |name: &str| {
            format!(
                "<time> [Notice] <SHUDEvent_OnNotification> Added notification \"Received Blueprint: {name}: \" [42] to queue.\n"
            )
        };
        fs::write(
            folder.join("Game.log"),
            notice("Owned") + &notice("Concurrent"),
        )
        .unwrap();
        let mut archive = fs::File::create(folder.join("logbackups/old.log")).unwrap();
        std::io::Write::write_all(&mut archive, notice("Surveyor").repeat(2).as_bytes()).unwrap();
        archive
            .set_modified(std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1700000000))
            .unwrap();
        drop(archive);
        for n in 0..5 {
            fs::write(folder.join(format!("logbackups/recent-{n}.log")), "").unwrap();
        }
        storage::write_json(
            &storage::app_data_dir()
                .unwrap()
                .join("blueprint-categories.json"),
            &Catalog {
                recipes: [(
                    "surveyor".into(),
                    corpo_core::blueprint_import::CachedRecipe {
                        uuid: uuid::Uuid::nil().to_string(),
                        ingredients: Some(vec![json!({"name":"Ouratite", "quantity_scu":0.03})]),
                    },
                )]
                .into(),
                names: ["Owned", "Concurrent", "Surveyor"]
                    .into_iter()
                    .map(|name| (name.to_lowercase(), name.to_owned()))
                    .collect(),
                ..Default::default()
            },
        )
        .unwrap();
        let (api, server) = fixture_with_timeout(
            vec![
                MockResponse::status(
                    503,
                    json!({"error":{"code":"temporary","message":"temporary"}}),
                ),
                MockResponse::ok(json!([
                    {"name":"Owned [BP]","holders":"Lin, OldName","holder_ids":["pilot-2","pilot-1"]},
                    {"name":"Surveyor","holders":"Ada, Lin","holder_ids":["pilot-3","pilot-2"]}
                ])),
                MockResponse::ok(json!({"player":"Ada","added":0,"existing":1})),
                MockResponse::ok(
                    json!({"player":"Ada","added":1,"existing":0,"wishlist_removed":1}),
                ),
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
                gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                    let member: Member = serde_json::from_value(
                        json!({"id":"pilot-1","handle":"Ada","display_name":"Pilot"}),
                    )
                    .unwrap();
                    let account = cx.new(|cx| Connection::new(window, cx));
                    account.update(cx, |a, cx| a.install_test_session(api, member, cx));
                    let api = account.read(cx).api().unwrap().clone();
                    let data = cx.new(|_| {
                        crate::corporation::Corporation::new(api.clone(), account.downgrade())
                    });
                    let live =
                        cx.new(|cx| LiveBlueprints::new(data, account.clone(), api, window, cx));
                    entities = Some((account, live.clone()));
                    live
                })
                .unwrap();
                let (account, live) = entities.unwrap();
                live.update(cx, |v, cx| {
                    v.watch(
                        Some(folder.to_string_lossy().into_owned()),
                        Detection::WithHistory,
                        cx,
                    )
                });
                let executor = cx.background_executor().clone();
                cx.spawn(async move |cx| {
                    for _ in 0..400 {
                        executor.timer(Duration::from_millis(50)).await;
                        if cx.update(|cx| {
                            let v = live.read(cx);
                            !v.cards.is_empty() && v.pending.is_empty()
                        }) {
                            break;
                        }
                    }
                    cx.update(|cx| {
                        let v = live.read(cx);
                        assert_eq!(v.cards.len(), 1, "{:?}", account.read(cx).journal_status);
                        assert!(
                            !Preferences::load()
                                .unwrap()
                                .needs_blueprint_history("pilot-1")
                        );
                        assert_eq!(v.cards[0].name, "Surveyor");
                        let Some(Ok(Some(preview))) = &v.cards[0].recipe else {
                            panic!("Missing materials from the queued acquisition");
                        };
                        assert_eq!(preview.ingredients[0].name, "Ouratite");
                        assert_eq!(preview.ingredients[0].quantity_scu, Some(0.03));
                        assert_eq!(
                            v.cards[0].status,
                            "Ajouté à tes blueprints. Retiré de ta wishlist."
                        );
                        assert!(v.outbox.as_ref().unwrap().load().unwrap().0.is_empty());
                        cx.quit();
                    });
                })
                .detach();
            });
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 4);
        for request in &requests[..2] {
            assert_eq!(request.method, "GET");
            assert_eq!(request.path, "/v1/blueprints");
        }
        assert_eq!(requests[2].body["blueprints"][0]["name"], "Concurrent");
        assert_eq!(requests[3].body["blueprints"][0]["name"], "Surveyor");
    }

    #[test]
    #[ignore = "requires Windows desktop and LOCALAPPDATA in an isolated temporary directory"]
    fn acquisitions_while_minimized_retry_and_keep_their_cards_until_dismissed() {
        let local = std::env::var_os("LOCALAPPDATA").unwrap();
        assert!(std::path::Path::new(&local).starts_with(std::env::temp_dir()));
        let ok = |added, existing| {
            crate::backend::tests::MockResponse::ok(
                json!({"player":"Ada","added":added,"existing":existing}),
            )
        };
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
                crate::backend::tests::MockResponse::status(
                    503,
                    json!({"error":{"code":"temporary","message":"temporary"}}),
                ),
                crate::backend::tests::MockResponse::ok(
                    json!({"player":"Ada","added":1,"existing":0,"wishlist_removed":1}),
                ),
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
                        let data=cx.new(|_|crate::corporation::Corporation::new(api.clone(),account.downgrade()));
                        let live=cx.new(|cx| LiveBlueprints::new(data,account.clone(), api, window, cx));
                        entities = Some((account, live.clone()));
                        live
                    })
                    .unwrap();
                let (account, live) = entities.unwrap();
                live.update(cx, |v,cx| v.watch(Some(folder.to_string_lossy().into_owned()),Detection::WithHistory,cx));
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
                                // GPUI can retain focus while the native window is minimized.
                                use raw_window_handle::{HasWindowHandle, RawWindowHandle};
                                use windows_sys::Win32::UI::WindowsAndMessaging::IsIconic;
                                let RawWindowHandle::Win32(handle) = HasWindowHandle::window_handle(window).unwrap().as_raw() else {
                                    unreachable!()
                                };
                                // SAFETY: the test window is alive for this update.
                                assert_ne!(unsafe { IsIconic(handle.hwnd.get() as _) }, 0);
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
            assert_eq!(request.method, "POST");
            assert_eq!(request.path, "/v1/blueprints/import");
            assert_eq!(
                request.body["blueprints"],
                json!([{"name":"Surveyor","category":""}])
            );
        }
    }
}

#[cfg(test)]
mod presence_tests {
    use super::{ApiError, Duration, Instant, PresenceQueue, PresenceSnapshot};

    #[test]
    fn a_live_stream_without_a_location_still_blocks_log_positions() {
        let mut q = PresenceQueue::default();
        let now = Instant::now();
        let log = PresenceSnapshot {
            shard: "a".into(),
            ..Default::default()
        };
        q.push(log.clone(), now, true);
        assert!(q.pending.is_some());
        for state in [3, 2, 1] {
            let reading = crate::telemetry::Reading {
                state,
                ..Default::default()
            };
            q.sync_telemetry(Some(&reading), now, true);
            q.push(log.clone(), now, true);
            q.failed(&ApiError::Backend("busy".into()), log.clone(), now);
            assert!(q.pending.is_none());
        }
        q.sync_telemetry(None, now, true);
        q.push(log.clone(), now, true);
        assert_eq!(q.pending.unwrap().0, log);
    }

    #[test]
    fn log_shard_changes_republish_only_the_telemetry_location_when_debug_is_off() {
        let now = Instant::now();
        let mut q = PresenceQueue::default();
        let mut reading = crate::telemetry::Reading {
            state: 3,
            position: corpo_core::presence::Position {
                location_name: "Station".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        q.sync_telemetry(Some(&reading), now, true);
        q.sync_log_shard("a".into(), now, true);
        let (first, _) = q.pending.take().unwrap();
        assert_eq!(first.shard, "a");
        assert!(first.telemetry);
        q.last_sent = Some(first);
        q.sync_log_shard("b".into(), now, true);
        let (changed, _) = q.pending.take().unwrap();
        assert!(!q.redundant(&changed, None));
        assert_eq!(changed.shard, "b");
        assert_eq!(changed.position, reading.position);
        assert!(changed.telemetry);
        q.sync_log_shard("b".into(), now, true);
        assert!(q.pending.is_none());
        reading.shard = "debug".into();
        q.sync_telemetry(Some(&reading), now, true);
        assert_eq!(q.pending.take().unwrap().0.shard, "debug");
        q.sync_log_shard("c".into(), now, true);
        assert!(q.pending.is_none());
        reading.shard.clear();
        q.sync_telemetry(Some(&reading), now, true);
        assert_eq!(q.pending.take().unwrap().0.shard, "c");
    }

    #[test]
    fn stationary_player_events_do_not_queue_another_position() {
        let mut q = PresenceQueue::default();
        let now = Instant::now();
        let mut uploads = 0;
        let mut alerts = 0;
        for (status, events) in crate::telemetry::tests::stationary_player_updates() {
            let crate::telemetry::Status::Live(reading) = status else {
                panic!("expected live telemetry");
            };
            alerts += events.len();
            q.sync_telemetry(Some(&reading), now, true);
            if q.pending.take().is_some() {
                uploads += 1;
            }
        }
        assert_eq!(uploads, 1);
        assert_eq!(alerts, 2);
    }

    #[test]
    fn partial_updates_do_not_resend_the_same_presence() {
        let member: crate::backend::Member = serde_json::from_value(serde_json::json!({
            "id":"1","handle":"Ada","display_name":"Ada","shard":"a",
            "location_name":"Orison","telemetry":true
        }))
        .unwrap();
        let mut q = PresenceQueue::default();
        let mut shard_only = PresenceSnapshot {
            shard: "a".into(),
            ..Default::default()
        };
        assert!(q.redundant(&shard_only, Some(&member)));
        shard_only.shard = "b".into();
        assert!(!q.redundant(&shard_only, Some(&member)));

        let mut position_only = PresenceSnapshot {
            telemetry: true,
            position: member.position.clone(),
            ..Default::default()
        };
        q.last_sent = Some(PresenceSnapshot {
            shard: "a".into(),
            ..position_only.clone()
        });
        assert!(q.redundant(&position_only, None));
        position_only.telemetry = false;
        assert!(!q.redundant(&position_only, None));
        position_only.position.location_name = "Daymar".into();
        position_only.telemetry = true;
        assert!(!q.redundant(&position_only, None));
    }

    #[test]
    fn telemetry_supersedes_logs_and_source_changes_are_not_duplicates() {
        let now = Instant::now();
        let log = PresenceSnapshot {
            shard: "a".into(),
            ..Default::default()
        };
        let reading = crate::telemetry::Reading {
            position: corpo_core::presence::Position {
                location_name: "Rayari Embleton Hub".into(),
                ..Default::default()
            },
            shard: "a".into(),
            ..Default::default()
        };
        let mut q = PresenceQueue::default();
        q.push(log.clone(), now, true);
        q.sync_telemetry(Some(&reading), now, true);
        q.push(log.clone(), now, true);
        q.sync_telemetry(Some(&reading), now + Duration::from_secs(1), true);
        q.sync_telemetry(
            Some(&crate::telemetry::Reading::default()),
            now + Duration::from_secs(1),
            true,
        );
        q.push(log.clone(), now + Duration::from_secs(1), true);
        let (snapshot, due) = q.pending.take().unwrap();
        assert_eq!(snapshot.position, reading.position);
        assert!(snapshot.telemetry);
        assert_eq!(due, now + Duration::from_secs(1));
        let mut member: crate::backend::Member = serde_json::from_value(serde_json::json!({
            "id":"1","handle":"Ada","display_name":"Ada","shard":"a","location_name":"Rayari Embleton Hub"
        })).unwrap();
        assert!(!q.redundant(&snapshot, Some(&member)));
        member.telemetry = true;
        assert!(q.redundant(&snapshot, Some(&member)));
        q.sync_telemetry(None, now, true);
        q.failed(&ApiError::Backend("busy".into()), snapshot, now);
        assert!(q.pending.is_none());
        q.push(log.clone(), now, true);
        assert_eq!(q.pending.unwrap().0, log);
    }

    #[test]
    fn coalesces_latest_position_except_when_shard_changes() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let event = |shard: &str, place: &str| PresenceSnapshot {
            telemetry: false,
            shard: shard.into(),
            position: corpo_core::presence::Position {
                location_name: place.into(),
                ..Default::default()
            },
            updated_at: "2026-01-01T00:00:00Z".into(),
        };
        let mut q = PresenceQueue::default();
        q.push(event("a", ""), start, false);
        q.push(event("a", "Orison"), at(2), false);
        let (next, due) = q.pending.take().unwrap();
        assert_eq!(due, at(7));
        assert_eq!(next.position.location_name, "Orison");
        let mut member: crate::backend::Member = serde_json::from_value(serde_json::json!({
            "id":"1", "handle":"Ada", "display_name":"Ada", "shard":"a", "location_name":"Orison"
        }))
        .unwrap();
        assert!(q.redundant(&next, Some(&member)));
        member.position.location_name = "Daymar".into();
        member.presence_at = "2026-01-02T00:00:00Z".into();
        assert!(q.redundant(&next, Some(&member)));
        q.last_sent = Some(next.clone());
        q.last_post = Some(("a".into(), false, due));
        assert!(q.redundant(&next, None));
        q.push(event("a", "Daymar"), at(12), false);
        q.push(event("a", "Yela"), at(17), false);
        assert_eq!(q.pending, Some((event("a", "Yela"), at(67))));
        q.push(event("a", "Yela"), at(17), true);
        assert_eq!(q.pending.as_ref().unwrap().1, at(18));
        q.push(event("b", "Yela"), at(18), false);
        assert_eq!(q.pending.take(), Some((event("b", "Yela"), at(23))));
        q.failed(&ApiError::Backend("busy".into()), next.clone(), at(24));
        assert_eq!(q.pending.as_ref().unwrap().1, at(144));
        q.failed(&ApiError::UnknownAction, next.clone(), at(145));
        q.push(next, at(146), false);
        assert!(q.disabled && q.pending.is_none());
    }
}
