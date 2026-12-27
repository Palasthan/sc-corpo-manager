use std::{
    collections::VecDeque,
    io,
    pin::pin,
    sync::{
        Arc, Mutex, OnceLock, RwLock,
        atomic::{AtomicU32, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use futures_lite::future::FutureExt as _;
use gpui_kit::{AppContext, AssetSource, RenderImage, assets::AllAssets};
use image::{ImageBuffer, Rgba, imageops::FilterType};
use native_tls::TlsConnector;
use reqwest::Url;
use serde::Deserialize;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
    sync::Notify,
    time::{Instant, sleep_until, timeout},
};
use uuid::Uuid;

use crate::{
    backend::{
        ApiError, Authenticated, Member, NotificationEvent, NotificationTypeDef, PlayerAlertReport,
        SavedPresence,
    },
    image_cache::{self, ImageSpec},
    theme::NotificationSettings,
};

const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;
const PING_INTERVAL: Duration = Duration::from_secs(45);
const PONG_TIMEOUT: Duration = Duration::from_secs(15);
const IO_TIMEOUT: Duration = Duration::from_secs(10);
const TOAST_THUMB_BOX: u32 = 56;
const IMAGE_FETCH_TIMEOUT: Duration = Duration::from_millis(1500);

#[derive(Clone)]
pub struct ToastImage {
    pub width: u32,
    pub height: u32,
    /// Straight-alpha BGRA8 pixels (`width * height * 4`).
    pub bgra: Vec<u8>,
}

impl ToastImage {
    pub fn from_render_image(image: &RenderImage, max_size: u32) -> Option<Self> {
        let size = image.size(0);
        let src_w = u32::try_from(size.width.0).ok()?;
        let src_h = u32::try_from(size.height.0).ok()?;
        if src_w == 0 || src_h == 0 || max_size == 0 {
            return None;
        }
        let raw = image.as_bytes(0)?;
        let expected = (src_w as usize)
            .checked_mul(src_h as usize)?
            .checked_mul(4)?;
        if raw.len() < expected {
            return None;
        }
        let (dst_w, dst_h) = if src_w <= max_size && src_h <= max_size {
            (src_w, src_h)
        } else {
            let scale = (max_size as f32 / src_w as f32).min(max_size as f32 / src_h as f32);
            (
                ((src_w as f32 * scale).round() as u32).clamp(1, max_size),
                ((src_h as f32 * scale).round() as u32).clamp(1, max_size),
            )
        };
        if dst_w == src_w && dst_h == src_h {
            return Some(Self {
                width: src_w,
                height: src_h,
                bgra: raw[..expected].to_vec(),
            });
        }
        // Per-channel triangle resize is channel-order invariant (works directly on BGRA bytes).
        let buf =
            ImageBuffer::<Rgba<u8>, Vec<u8>>::from_raw(src_w, src_h, raw[..expected].to_vec())?;
        let resized = image::imageops::resize(&buf, dst_w, dst_h, FilterType::Triangle);
        Some(Self {
            width: dst_w,
            height: dst_h,
            bgra: resized.into_raw(),
        })
    }
}

pub fn available_lucide_icons() -> &'static [String] {
    static ICONS: OnceLock<Vec<String>> = OnceLock::new();
    ICONS.get_or_init(|| {
        let mut names: Vec<String> = AllAssets
            .list("icons/")
            .unwrap_or_default()
            .into_iter()
            .filter_map(|path| {
                let stem = path.strip_prefix("icons/")?.strip_suffix(".svg")?;
                if !stem.is_empty()
                    && stem.len() <= 64
                    && stem
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                {
                    Some(stem.to_owned())
                } else {
                    None
                }
            })
            .collect();
        names.sort();
        names.dedup();
        names
    })
}

pub fn available_sound_names() -> Vec<&'static str> {
    EMBEDDED_SOUNDS.iter().map(|(name, _)| *name).collect()
}

pub fn play_sound_preview(sound_name: Option<&str>) {
    play_notification_sound(sound_name);
}

pub fn show_preview_notification(
    event: &NotificationEvent,
    settings: &NotificationSettings,
    accent_rgb: u32,
) {
    let color = parse_hex_color(event.color.as_deref(), accent_rgb);
    let image = event
        .icon
        .as_deref()
        .and_then(|name| toast_icon(name, color));
    overlay::show(
        truncate_chars(&event.badge, 48),
        truncate_chars(&event.title, 80),
        truncate_chars(&event.body, 220),
        color,
        settings.position,
        Duration::from_secs(u64::from(settings.clamped_duration_secs())),
        image,
    );
    if event.sound && settings.sound_enabled {
        play_notification_sound(event.sound_name.as_deref());
    }
}

// Only resolve bundled Lucide names. A server cannot provide an SVG, path or URL here.
fn toast_icon(name: &str, color: u32) -> Option<ToastImage> {
    if name.is_empty()
        || name.len() > 64
        || !name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return None;
    }
    let bytes = AllAssets.load(&format!("icons/{name}.svg")).ok()??;
    let tree = resvg::usvg::Tree::from_data(&bytes, &Default::default()).ok()?;
    let size = TOAST_THUMB_BOX;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(size, size)?;
    let scale = size as f32 / tree.size().width().max(tree.size().height());
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    // Lucide icons are monochrome. Preserve the antialiased mask in straight-alpha BGRA.
    let mut bgra = pixmap.take();
    for pixel in bgra.chunks_exact_mut(4) {
        pixel[..3].copy_from_slice(&color.to_le_bytes()[..3]);
    }
    Some(ToastImage {
        width: size,
        height: size,
        bgra,
    })
}

fn fetch_toast_image_with_timeout(url_str: &str) -> Option<ToastImage> {
    let url = Url::parse(url_str).ok()?;
    if url.scheme() != "https" {
        return None;
    }
    let (tx, rx) = std::sync::mpsc::sync_channel::<Option<ToastImage>>(1);
    let _ = thread::Builder::new()
        .name("corpo-notif-image".into())
        .spawn(move || {
            let loaded = image_cache::load(url, ImageSpec::ICON)
                .and_then(|render| ToastImage::from_render_image(&render, TOAST_THUMB_BOX));
            let _ = tx.send(loaded);
        });
    rx.recv_timeout(IMAGE_FETCH_TIMEOUT).ok().flatten()
}

const REFINERY_COMPLETE: &str = "refinery_complete";

// Keep local Game.log options visible when the server refreshes its catalog.
pub fn with_local_types(mut types: Vec<NotificationTypeDef>) -> Vec<NotificationTypeDef> {
    if !types.iter().any(|item| item.id == REFINERY_COMPLETE) {
        types.push(NotificationTypeDef {
            id: REFINERY_COMPLETE.into(),
            label: "Raffinage terminé".into(),
            description: "Quand une ou plusieurs de tes commandes de raffinage sont terminées."
                .into(),
            default_enabled: true,
        });
    }
    types
}

pub fn refinery_notification(
    completion: corpo_core::presence::RefineryCompletion,
) -> NotificationEvent {
    NotificationEvent {
        check_for_update: false,
        id: format!("refinery_{}", Uuid::new_v4()),
        category: REFINERY_COMPLETE.into(),
        badge: "Raffinage".into(),
        title: match completion.orders {
            Some(1) => "Commande terminée".into(),
            Some(n) => format!("{n} commandes terminées"),
            None => "Commandes terminées".into(),
        },
        body: completion.station.unwrap_or_default(),
        color: None,
        sound: true,
        sound_name: None,
        image_url: None,
        icon: Some("factory".into()),
    }
}

pub fn default_notification_types() -> Vec<NotificationTypeDef> {
    with_local_types(vec![
        NotificationTypeDef {
            id: "planning_invite".into(),
            label: "Invitations aux opérations".into(),
            description: "Quand tu es invité dans une opération du planning.".into(),
            default_enabled: true,
        },
        NotificationTypeDef {
            id: "planning_message".into(),
            label: "Messages du planning".into(),
            description:
                "Quand un message est posté sur une opération où tu es Invité, Peut-être ou Confirmé."
                    .into(),
            default_enabled: true,
        },
        NotificationTypeDef {
            id: "tricount_entry".into(),
            label: "Tricount (dépenses et gains)".into(),
            description: "Quand une dépense ou un gain est créé avec toi comme participant.".into(),
            default_enabled: true,
        },
        NotificationTypeDef {
            id: "tricount_settlement".into(),
            label: "Tricount (règlements reçus)".into(),
            description: "Quand un membre confirme avoir reçu ton règlement Tricount.".into(),
            default_enabled: true,
        },
        NotificationTypeDef {
            id: "blueprint_acquired".into(),
            label: "Acquisition d’un blueprint".into(),
            description: "Quand tu acquiers un nouveau blueprint détecté en jeu.".into(),
            default_enabled: true,
        },
        NotificationTypeDef {
            id: "blueprint_wishlist_unlocked".into(),
            label: "Blueprints en wishlist".into(),
            description:
                "Quand un membre de la corporation débloque un blueprint de ta wishlist.".into(),
            default_enabled: true,
        },
        NotificationTypeDef {
            id: "member_incapacitated".into(),
            label: "Incapacité d’un membre".into(),
            description: "Quand un autre membre est incapacité dans l’univers persistant.".into(),
            default_enabled: true,
        },
        NotificationTypeDef {
            id: "member_dead".into(),
            label: "Mort d’un membre".into(),
            description: "Quand un autre membre meurt dans l’univers persistant.".into(),
            default_enabled: true,
        },
        NotificationTypeDef {
            id: "announcement".into(),
            label: "Annonces de la corporation".into(),
            description: "Annonces générales envoyées par un administrateur.".into(),
            default_enabled: true,
        },
    ])
}

pub fn parse_hex_color(value: Option<&str>, fallback: u32) -> u32 {
    let Some(raw) = value.map(str::trim) else {
        return fallback;
    };
    let Some(hex) = raw.strip_prefix('#') else {
        return fallback;
    };
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return fallback;
    }
    u32::from_str_radix(hex, 16).unwrap_or(fallback)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    let count = trimmed.chars().count();
    if count <= max_chars {
        return trimmed.to_owned();
    }
    let mut out: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    while out.ends_with(char::is_whitespace) {
        out.pop();
    }
    out.push('…');
    out
}

pub fn should_deliver(event: &NotificationEvent, settings: &NotificationSettings) -> (bool, bool) {
    // The server includes text for older clients. On this client the message
    // only requests a check; the verified local package triggers the toast.
    if event.check_for_update
        || (!event.category.is_empty() && !settings.is_type_enabled(&event.category))
    {
        return (false, false);
    }
    let show_popup = settings.popup_enabled;
    let play_sound = settings.sound_enabled && event.sound;
    (show_popup, play_sound)
}

pub fn deliver_notification(
    event: &NotificationEvent,
    settings: &NotificationSettings,
    accent_rgb: u32,
) {
    let (show_popup, play_sound) = should_deliver(event, settings);
    if !show_popup && !play_sound {
        return;
    }
    let image = if show_popup {
        event
            .image_url
            .as_deref()
            .and_then(fetch_toast_image_with_timeout)
            .or_else(|| {
                toast_icon(
                    event.icon.as_deref()?,
                    parse_hex_color(event.color.as_deref(), accent_rgb),
                )
            })
    } else {
        None
    };
    deliver_notification_with_image(event, image, settings, accent_rgb);
}

pub fn deliver_notification_with_image(
    event: &NotificationEvent,
    image: Option<ToastImage>,
    settings: &NotificationSettings,
    accent_rgb: u32,
) {
    let (show_popup, play_sound) = should_deliver(event, settings);
    if show_popup {
        let color = parse_hex_color(event.color.as_deref(), accent_rgb);
        overlay::show(
            truncate_chars(&event.badge, 48),
            truncate_chars(&event.title, 80),
            truncate_chars(&event.body, 220),
            color,
            settings.position,
            Duration::from_secs(u64::from(settings.clamped_duration_secs())),
            image,
        );
    }
    if play_sound {
        play_notification_sound(event.sound_name.as_deref());
    }
}

pub fn show_test_notification(settings: &NotificationSettings, accent_rgb: u32) {
    let sample = NotificationEvent {
        check_for_update: false,
        id: format!("test_{}", Uuid::new_v4()),
        category: "announcement".into(),
        badge: "Corpo Manager · Test".into(),
        title: "Notification en jeu active".into(),
        body: format!(
            "Position : {} · Durée : {} s",
            settings.position.label(),
            settings.clamped_duration_secs()
        ),
        color: None,
        sound: true,
        sound_name: None,
        image_url: None,
        icon: None,
    };
    if settings.popup_enabled {
        let color = parse_hex_color(sample.color.as_deref(), accent_rgb);
        overlay::show(
            truncate_chars(&sample.badge, 48),
            truncate_chars(&sample.title, 80),
            truncate_chars(&sample.body, 220),
            color,
            settings.position,
            Duration::from_secs(u64::from(settings.clamped_duration_secs())),
            None,
        );
    }
    if settings.sound_enabled {
        play_notification_sound(sample.sound_name.as_deref());
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum ServerPush {
    PresenceSync {
        members: Vec<Member>,
    },
    PresenceUpdate {
        position: SavedPresence,
    },
    #[serde(rename = "incapacitation_ack", alias = "death_ack")]
    PlayerAlertAck {
        request_id: String,
        ok: bool,
    },
    PresenceAck {
        request_id: String,
        position: Option<SavedPresence>,
    },
    #[serde(skip)]
    Disconnected,
    #[serde(skip)]
    CheckForUpdate,
    Hello {
        #[serde(default)]
        types: Vec<NotificationTypeDef>,
    },
    Invalidate {
        #[serde(default)]
        resources: Vec<String>,
        #[serde(default)]
        actor_id: Option<String>,
        #[serde(default)]
        operation_id: Option<String>,
    },
    Notification(NotificationEvent),
    #[serde(other)]
    Other,
}

// The log monitor coalesces updates and allows just one write in flight.
// A missing acknowledgement releases the caller to retry over authenticated HTTP.
struct PendingMessage<T> {
    id: String,
    payload: Option<Vec<u8>>,
    reply: mpsc::SyncSender<T>,
}

#[derive(Default)]
struct LinkState {
    ready: bool,
    pending: Option<PendingMessage<Option<SavedPresence>>>,
    alert: Option<PendingMessage<bool>>,
}

#[derive(Clone, Default)]
pub(crate) struct PresenceLink {
    state: Arc<Mutex<LinkState>>,
    wake: Arc<Notify>,
}

impl PresenceLink {
    pub fn send(&self, snapshot: &corpo_core::presence::PresenceSnapshot) -> Option<SavedPresence> {
        let (reply, rx) = mpsc::sync_channel(1);
        let id = Uuid::new_v4().to_string();
        {
            let mut state = self.state.lock().ok()?;
            if !state.ready || state.pending.is_some() {
                return None;
            }
            let mut message = crate::backend::presence_payload(snapshot);
            message["type"] = "presence".into();
            message["request_id"] = id.clone().into();
            let payload = serde_json::to_vec(&message).ok()?;
            state.pending = Some(PendingMessage {
                id: id.clone(),
                payload: Some(payload),
                reply,
            });
        }
        self.wake.notify_one();
        let result = rx.recv_timeout(Duration::from_secs(5)).ok().flatten();
        if let Ok(mut state) = self.state.lock() {
            state.pending.take_if(|p| p.id == id);
        }
        result
    }

    // Independent slot so a position update cannot block an urgent notification.
    pub(crate) fn send_player_alert(&self, report: &PlayerAlertReport, timeout: Duration) -> bool {
        let (reply, rx) = mpsc::sync_channel(1);
        {
            let mut state = self.state.lock().unwrap();
            if !state.ready || state.alert.is_some() {
                return false;
            }
            let mut message = serde_json::json!(report);
            message["type"] = report.event_type().into();
            state.alert = Some(PendingMessage {
                id: report.request_id.clone(),
                payload: Some(message.to_string().into_bytes()),
                reply,
            });
        }
        self.wake.notify_one();
        let ok = rx.recv_timeout(timeout).unwrap_or(false);
        self.state
            .lock()
            .unwrap()
            .alert
            .take_if(|p| p.id == report.request_id);
        ok
    }

    async fn flush(&self, stream: &mut (impl AsyncWrite + Unpin)) -> io::Result<()> {
        // Notify retains a permit even if the worker has not started waiting yet.
        // Drain both slots because two simultaneous notifications can coalesce.
        let (alert, position) = {
            let mut state = self.state.lock().unwrap();
            (
                state.alert.as_mut().and_then(|p| p.payload.take()),
                state.pending.as_mut().and_then(|p| p.payload.take()),
            )
        };
        for bytes in [alert, position].into_iter().flatten() {
            send_client_frame(stream, 1, &bytes).await?;
        }
        Ok(())
    }

    fn disconnect(&self) {
        let mut state = self.state.lock().unwrap();
        state.ready = false;
        state.alert = None;
        state.pending = None;
    }
}

pub struct NotificationClient {
    stop: async_channel::Sender<()>,
    settings: Arc<RwLock<NotificationSettings>>,
    accent: Arc<AtomicU32>,
    _worker: Option<JoinHandle<()>>,
    _delivery: gpui_kit::Task<()>,
}

impl NotificationClient {
    pub fn start(
        cx: &gpui_kit::App,
        api: Arc<Authenticated>,
        initial_settings: NotificationSettings,
        accent_rgb: u32,
        presence: PresenceLink,
        on_push: impl Fn(ServerPush) + Send + Sync + 'static,
    ) -> Self {
        let (stop, shutdown) = async_channel::bounded(1);
        let settings = Arc::new(RwLock::new(initial_settings));
        let accent = Arc::new(AtomicU32::new(accent_rgb));

        let settings_ref = settings.clone();
        let accent_ref = accent.clone();

        // Image loading and native toast startup can block. Deliver in order on
        // GPUI's existing background executor, independently of the socket.
        let (events, inbox) = async_channel::unbounded::<NotificationEvent>();
        let delivery = cx.background_spawn(async move {
            while let Ok(event) = inbox.recv().await {
                let prefs = settings_ref.read().map(|g| g.clone()).unwrap_or_default();
                deliver_notification(&event, &prefs, accent_ref.load(Ordering::Relaxed));
            }
        });

        let worker = thread::Builder::new()
            .name("corpo-notifications-ws".into())
            .spawn(move || {
                run_ws_loop(api, shutdown, events, presence, &on_push);
            })
            .ok();

        Self {
            stop,
            settings,
            accent,
            _worker: worker,
            _delivery: delivery,
        }
    }

    pub fn update_preferences(&self, next: NotificationSettings, accent_rgb: u32) {
        if let Ok(mut guard) = self.settings.write() {
            *guard = next;
        }
        self.accent.store(accent_rgb, Ordering::Relaxed);
    }
}

impl Drop for NotificationClient {
    fn drop(&mut self) {
        self.stop.close();
    }
}

fn run_ws_loop(
    api: Arc<Authenticated>,
    stop: async_channel::Receiver<()>,
    events: async_channel::Sender<NotificationEvent>,
    presence: PresenceLink,
    on_push: &(dyn Fn(ServerPush) + Send + Sync),
) {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return;
    };
    let backoff_wait = |delay| {
        runtime.block_on(async {
            let _ = timeout(delay, stop.recv()).await;
        })
    };
    let mut seen_ids: VecDeque<String> = VecDeque::with_capacity(64);
    let mut backoff = Duration::from_secs(2);

    while !stop.is_closed() {
        let ticket = match api.ws_ticket() {
            Ok(ticket) => ticket,
            Err(ApiError::InvalidToken) | Err(ApiError::UnknownAction) => break,
            Err(_) => {
                backoff_wait(backoff);
                backoff = (backoff * 2).min(Duration::from_secs(30));
                continue;
            }
        };
        let Ok(url) = api.ws_url(&ticket) else {
            break;
        };

        let connected =
            runtime.block_on(run_ws_session(
                &url,
                &stop,
                &presence,
                |message| match message {
                    ServerPush::Notification(event) => {
                        if seen_ids.iter().any(|id| id == &event.id) {
                            return;
                        }
                        if seen_ids.len() >= 64 {
                            seen_ids.pop_front();
                        }
                        seen_ids.push_back(event.id.clone());

                        // Check even when the member has muted announcements.
                        if event.check_for_update {
                            on_push(ServerPush::CheckForUpdate);
                        } else {
                            let _ = events.try_send(event);
                        }
                    }
                    ServerPush::Other => {}
                    other => on_push(other),
                },
            ));
        on_push(ServerPush::Disconnected);

        if connected {
            backoff = Duration::from_secs(2);
        } else {
            backoff = (backoff * 2).min(Duration::from_secs(30));
        }
        backoff_wait(backoff);
    }
}

// --- Minimal RFC 6455 WebSocket client over Tokio TCP / native TLS ---

trait WsTransport: AsyncRead + AsyncWrite + Unpin {}
impl<T: AsyncRead + AsyncWrite + Unpin> WsTransport for T {}

async fn connect_transport(url: &Url) -> io::Result<Box<dyn WsTransport>> {
    let host = url
        .host_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Missing host"))?;
    let port = url
        .port_or_known_default()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Missing port"))?;
    let tcp = TcpStream::connect((host, port)).await?;
    tcp.set_nodelay(true)?;
    let mut stream: Box<dyn WsTransport> = if url.scheme() == "wss" {
        let connector =
            tokio_native_tls::TlsConnector::from(TlsConnector::new().map_err(io::Error::other)?);
        Box::new(
            connector
                .connect(host, tcp)
                .await
                .map_err(io::Error::other)?,
        )
    } else {
        Box::new(tcp)
    };
    perform_handshake(&mut *stream, url).await?;
    Ok(stream)
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

async fn perform_handshake(stream: &mut dyn WsTransport, url: &Url) -> io::Result<()> {
    let host = url.host_str().unwrap_or_default();
    let host_header = match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    };
    let path_and_query = match url.query() {
        Some(q) => format!("{}?{q}", url.path()),
        None => url.path().to_owned(),
    };
    let key = base64_encode(Uuid::new_v4().as_bytes());

    let request = format!(
        "GET {path_and_query} HTTP/1.1\r\n\
         Host: {host_header}\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Key: {key}\r\n\
         Sec-WebSocket-Version: 13\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await?;
    stream.flush().await?;

    let mut response = Vec::with_capacity(512);
    while !response.ends_with(b"\r\n\r\n") {
        if response.len() >= 8192 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "WebSocket header too large",
            ));
        }
        response.push(stream.read_u8().await?);
    }

    let status_line = std::str::from_utf8(&response)
        .unwrap_or_default()
        .lines()
        .next()
        .unwrap_or_default();
    if !status_line.contains(" 101 ") {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("WebSocket upgrade rejected: {status_line}"),
        ));
    }
    Ok(())
}

async fn send_client_frame(
    stream: &mut (impl AsyncWrite + Unpin),
    opcode: u8,
    payload: &[u8],
) -> io::Result<()> {
    let len = payload.len();
    let mut frame = Vec::with_capacity(14 + len);
    frame.push(0x80 | (opcode & 0x0f));
    if len < 126 {
        frame.push(0x80 | (len as u8));
    } else if len <= 0xffff {
        frame.push(0x80 | 126);
        frame.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        frame.push(0x80 | 127);
        frame.extend_from_slice(&(len as u64).to_be_bytes());
    }
    let mask_uuid = Uuid::new_v4();
    let mask = &mask_uuid.as_bytes()[..4];
    frame.extend_from_slice(mask);
    frame.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    timeout(IO_TIMEOUT, async {
        stream.write_all(&frame).await?;
        stream.flush().await
    })
    .await?
}

enum WsFrame {
    Text(String),
    Ping(Vec<u8>),
    Close,
    Ignore,
}

async fn read_frame(stream: &mut (impl AsyncRead + Unpin)) -> io::Result<WsFrame> {
    let opcode = stream.read_u8().await? & 0x0f;
    let flags = stream.read_u8().await?;
    let len = match flags & 0x7f {
        126 => u64::from(stream.read_u16().await?),
        127 => stream.read_u64().await?,
        n => u64::from(n),
    };
    if len > MAX_FRAME_BYTES as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "WebSocket frame too large",
        ));
    }
    let mask = if flags & 0x80 != 0 {
        let mut m = [0u8; 4];
        stream.read_exact(&mut m).await?;
        Some(m)
    } else {
        None
    };
    let mut payload = vec![0u8; len as usize];
    stream.read_exact(&mut payload).await?;
    if let Some(m) = mask {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= m[i % 4];
        }
    }

    Ok(match opcode {
        0x1 => WsFrame::Text(String::from_utf8_lossy(&payload).into_owned()),
        0x8 => WsFrame::Close,
        0x9 => WsFrame::Ping(payload),
        _ => WsFrame::Ignore,
    })
}

async fn run_ws_session(
    url: &Url,
    stop: &async_channel::Receiver<()>,
    presence: &PresenceLink,
    on_message: impl FnMut(ServerPush),
) -> bool {
    let shutdown = async {
        let _ = stop.recv().await;
        None
    };
    let connect = async { timeout(IO_TIMEOUT, connect_transport(url)).await.ok()?.ok() };
    let Some(stream) = shutdown.or(connect).await else {
        return false;
    };
    let _ = exchange_frames(
        stream,
        stop,
        presence,
        on_message,
        PING_INTERVAL,
        PONG_TIMEOUT,
    )
    .await;
    // Release callers waiting for an ACK before reconnecting.
    presence.disconnect();
    true
}

async fn exchange_frames(
    stream: impl WsTransport,
    stop: &async_channel::Receiver<()>,
    presence: &PresenceLink,
    mut on_message: impl FnMut(ServerPush),
    ping_interval: Duration,
    pong_timeout: Duration,
) -> io::Result<()> {
    enum Activity {
        Incoming(io::Result<WsFrame>),
        Outgoing,
        Heartbeat,
        Shutdown,
    }
    let (mut reader, mut writer) = tokio::io::split(stream);
    let mut next_ping = Instant::now() + ping_interval;
    let mut pong_deadline = None;

    loop {
        // read_exact may have consumed part of a frame when an outgoing message
        // wakes us. Keep that same future until the complete frame has arrived.
        let mut incoming = pin!(read_frame(&mut reader));
        let frame = loop {
            let deadline = pong_deadline.unwrap_or(next_ping);
            let shutdown = async {
                let _ = stop.recv().await;
                Activity::Shutdown
            };
            let heartbeat = async {
                sleep_until(deadline).await;
                Activity::Heartbeat
            };
            let outgoing = async {
                presence.wake.notified().await;
                Activity::Outgoing
            };
            let read = async { Activity::Incoming(incoming.as_mut().await) };
            match shutdown.or(heartbeat).or(outgoing).or(read).await {
                Activity::Shutdown => break WsFrame::Close,
                Activity::Incoming(frame) => break frame?,
                Activity::Outgoing => presence.flush(&mut writer).await?,
                Activity::Heartbeat if pong_deadline.is_some() => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "WebSocket pong timeout",
                    ));
                }
                Activity::Heartbeat => {
                    // Cloudflare handles the text ping without waking the Durable Object.
                    send_client_frame(&mut writer, 1, b"ping").await?;
                    let now = Instant::now();
                    next_ping = now + ping_interval;
                    pong_deadline = Some(now + pong_timeout);
                }
            }
        };
        match frame {
            WsFrame::Text(text) => {
                if text == "pong" {
                    pong_deadline = None;
                    continue;
                }
                if let Ok(push) = serde_json::from_str::<ServerPush>(&text) {
                    match push {
                        ServerPush::PlayerAlertAck { request_id, ok } => {
                            let mut state = presence.state.lock().unwrap();
                            if let Some(p) = state.alert.take_if(|p| p.id == request_id) {
                                let _ = p.reply.try_send(ok);
                            }
                        }
                        ServerPush::PresenceAck {
                            request_id,
                            position,
                        } => {
                            let mut state = presence.state.lock().unwrap();
                            if let Some(p) = state.pending.take_if(|p| p.id == request_id) {
                                let _ = p.reply.try_send(position);
                            }
                        }
                        ServerPush::PresenceSync { .. } => {
                            presence.state.lock().unwrap().ready = true;
                            on_message(push);
                        }
                        _ => on_message(push),
                    }
                }
            }
            WsFrame::Ping(data) => send_client_frame(&mut writer, 0xA, &data).await?,
            WsFrame::Close => return send_client_frame(&mut writer, 0x8, &[]).await,
            WsFrame::Ignore => {}
        }
    }
}

include!(concat!(env!("OUT_DIR"), "/notification_sounds.rs"));

static DEFAULT_NOTIFICATION_SOUND_WAVE: &[u8] =
    include_bytes!("../assets/notifications/03-balise.wav");

pub fn resolve_sound_wave(sound_name: Option<&str>) -> &'static [u8] {
    if let Some(raw) = sound_name {
        let normalized = raw.trim().to_ascii_lowercase();
        let key = normalized.strip_suffix(".wav").unwrap_or(&normalized);
        if !key.is_empty()
            && let Some((_, bytes)) = EMBEDDED_SOUNDS.iter().find(|(name, _)| *name == key)
        {
            return bytes;
        }
    }
    DEFAULT_NOTIFICATION_SOUND_WAVE
}

#[cfg(windows)]
fn play_notification_sound(sound_name: Option<&str>) {
    use windows_sys::Win32::Media::Audio::{PlaySoundA, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
    let wave = resolve_sound_wave(sound_name);
    unsafe {
        PlaySoundA(
            wave.as_ptr(),
            std::ptr::null_mut(),
            SND_MEMORY | SND_NODEFAULT | SND_ASYNC,
        );
    }
}

#[cfg(not(windows))]
fn play_notification_sound(_sound_name: Option<&str>) {}

// --- Ephemeral Win32 click-through layered toast overlay (0 RAM / 0 CPU at rest) ---

#[cfg(windows)]
mod overlay {
    use std::{
        collections::VecDeque,
        ffi::c_void,
        ptr::{null, null_mut},
        sync::{Mutex, OnceLock, mpsc},
        thread,
        time::{Duration, Instant},
    };

    use windows_sys::Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
        Graphics::Gdi::{
            AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
            CLEARTYPE_QUALITY, CreateCompatibleDC, CreateDIBSection, CreateFontW, CreatePen,
            CreateSolidBrush, DIB_RGB_COLORS, DT_CALCRECT, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX,
            DT_SINGLELINE, DT_WORDBREAK, DeleteDC, DeleteObject, DrawTextW, FW_BOLD, FW_NORMAL,
            FW_SEMIBOLD, GetDC, GetTextExtentExPointW, HDC, HFONT, PS_SOLID, ReleaseDC, RoundRect,
            SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
            HWND_TOPMOST, KillTimer, MSG, PM_NOREMOVE, PeekMessageW, PostMessageW, PostQuitMessage,
            RegisterClassW, SPI_GETWORKAREA, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOSIZE,
            SetTimer, SetWindowPos, ShowWindow, SystemParametersInfoW, TranslateMessage, ULW_ALPHA,
            UpdateLayeredWindow, WM_APP, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
            WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
        },
    };

    use super::{TOAST_THUMB_BOX, ToastImage};
    use crate::theme::NotificationPosition;

    const TOAST_WIDTH: i32 = 340;
    const TOAST_WIDTH_WITH_IMAGE: i32 = 376;
    const TOAST_GAP: i32 = 10;
    const SCREEN_MARGIN: i32 = 18;
    const MAX_TOASTS: usize = 3;
    const WM_SHOW_TOAST: u32 = WM_APP + 1;
    const TIMER_TICK_ID: usize = 1;

    struct ToastPayload {
        badge: String,
        title: String,
        body: String,
        accent_rgb: u32,
        position: NotificationPosition,
        duration: Duration,
        image: Option<ToastImage>,
    }

    struct ActiveToast {
        hwnd: HWND,
        width: i32,
        height: i32,
        position: NotificationPosition,
        expires_at: Instant,
    }

    struct WorkerHandle {
        tx: mpsc::Sender<ToastPayload>,
        anchor_hwnd: isize,
    }

    static WORKER: OnceLock<Mutex<Option<WorkerHandle>>> = OnceLock::new();
    static CLASS_REGISTERED: OnceLock<()> = OnceLock::new();

    fn worker_slot() -> &'static Mutex<Option<WorkerHandle>> {
        WORKER.get_or_init(|| Mutex::new(None))
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn class_name() -> Vec<u16> {
        wide("CorpoManagerToastWindow")
    }

    unsafe extern "system" fn toast_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    fn ensure_class_registered() {
        CLASS_REGISTERED.get_or_init(|| unsafe {
            let name = class_name();
            let hinstance = GetModuleHandleW(null());
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(toast_wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinstance,
                hIcon: null_mut(),
                hCursor: null_mut(),
                hbrBackground: null_mut(),
                lpszMenuName: null(),
                lpszClassName: name.as_ptr(),
            };
            RegisterClassW(&wc);
        });
    }

    pub fn show(
        badge: String,
        title: String,
        body: String,
        accent_rgb: u32,
        position: NotificationPosition,
        duration: Duration,
        image: Option<ToastImage>,
    ) {
        spawn_or_send(ToastPayload {
            badge,
            title,
            body,
            accent_rgb,
            position,
            duration,
            image,
        });
    }

    fn spawn_or_send(payload: ToastPayload) {
        let mut guard = worker_slot().lock().unwrap_or_else(|err| err.into_inner());
        if let Some(handle) = guard.as_ref() {
            match handle.tx.send(payload) {
                Ok(()) => {
                    unsafe {
                        PostMessageW(handle.anchor_hwnd as HWND, WM_SHOW_TOAST, 0, 0);
                    }
                    return;
                }
                Err(mpsc::SendError(unsent)) => {
                    *guard = None;
                    start_worker(&mut guard, unsent);
                    return;
                }
            }
        }
        start_worker(&mut guard, payload);
    }

    fn start_worker(slot: &mut Option<WorkerHandle>, first: ToastPayload) {
        let (tx, rx) = mpsc::channel::<ToastPayload>();
        let _ = tx.send(first);
        let (ready_tx, ready_rx) = mpsc::sync_channel::<isize>(1);

        let spawned = thread::Builder::new()
            .name("corpo-toast-win32".into())
            .spawn(move || run_toast_thread(rx, ready_tx));

        if spawned.is_ok()
            && let Ok(anchor_hwnd) = ready_rx.recv_timeout(Duration::from_secs(2))
            && anchor_hwnd != 0
        {
            *slot = Some(WorkerHandle { tx, anchor_hwnd });
        }
    }

    fn run_toast_thread(rx: mpsc::Receiver<ToastPayload>, ready_tx: mpsc::SyncSender<isize>) {
        ensure_class_registered();
        unsafe {
            let class = class_name();
            let hinstance = GetModuleHandleW(null());
            let anchor = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class.as_ptr(),
                null(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                null_mut(),
                null_mut(),
                hinstance,
                null(),
            );
            if anchor.is_null() {
                let _ = ready_tx.send(0);
                return;
            }
            // Ensure message queue exists before signalling ready.
            let mut dummy: MSG = std::mem::zeroed();
            PeekMessageW(&mut dummy, null_mut(), 0, 0, PM_NOREMOVE);
            let _ = ready_tx.send(anchor as isize);

            SetTimer(anchor, TIMER_TICK_ID, 250, None);
            let mut active: VecDeque<ActiveToast> = VecDeque::new();

            drain_incoming(&rx, &mut active);

            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                if msg.message == WM_SHOW_TOAST {
                    drain_incoming(&rx, &mut active);
                } else if msg.message == WM_TIMER && msg.wParam == TIMER_TICK_ID {
                    drain_incoming(&rx, &mut active);
                    let now = Instant::now();
                    let mut changed = false;
                    while let Some(pos) = active.iter().position(|t| t.expires_at <= now) {
                        if let Some(expired) = active.remove(pos) {
                            DestroyWindow(expired.hwnd);
                            changed = true;
                        }
                    }
                    if changed {
                        reposition_toasts(&active);
                    }
                    if active.is_empty() {
                        // Atomically detach worker slot if no new items arrived.
                        let mut guard = worker_slot().lock().unwrap_or_else(|err| err.into_inner());
                        drain_incoming(&rx, &mut active);
                        if active.is_empty() {
                            *guard = None;
                            KillTimer(anchor, TIMER_TICK_ID);
                            DestroyWindow(anchor);
                            PostQuitMessage(0);
                            break;
                        }
                    }
                } else {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }

            for toast in active {
                DestroyWindow(toast.hwnd);
            }
        }
    }

    unsafe fn drain_incoming(
        rx: &mpsc::Receiver<ToastPayload>,
        active: &mut VecDeque<ActiveToast>,
    ) {
        let mut added = false;
        while let Ok(payload) = rx.try_recv() {
            while active.len() >= MAX_TOASTS {
                if let Some(oldest) = active.pop_front() {
                    unsafe {
                        DestroyWindow(oldest.hwnd);
                    }
                }
            }
            if let Some(toast) = unsafe { create_toast_window(&payload) } {
                active.push_back(toast);
                added = true;
            }
        }
        if added {
            unsafe {
                reposition_toasts(active);
            }
        }
    }

    fn work_area() -> RECT {
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        unsafe {
            SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut rect as *mut RECT as *mut c_void, 0);
        }
        rect
    }

    unsafe fn reposition_toasts(active: &VecDeque<ActiveToast>) {
        let area = work_area();
        for pos in NotificationPosition::ALL {
            let mut offset = SCREEN_MARGIN;
            for toast in active.iter().filter(|t| t.position == pos) {
                let x = match pos {
                    NotificationPosition::TopRight | NotificationPosition::BottomRight => {
                        area.right - toast.width - SCREEN_MARGIN
                    }
                    NotificationPosition::TopLeft | NotificationPosition::BottomLeft => {
                        area.left + SCREEN_MARGIN
                    }
                };
                let y = match pos {
                    NotificationPosition::TopRight | NotificationPosition::TopLeft => {
                        area.top + offset
                    }
                    NotificationPosition::BottomRight | NotificationPosition::BottomLeft => {
                        area.bottom - offset - toast.height
                    }
                };
                unsafe {
                    SetWindowPos(
                        toast.hwnd,
                        HWND_TOPMOST,
                        x,
                        y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                }
                offset += toast.height + TOAST_GAP;
            }
        }
    }

    fn rgb_to_colorref(rgb: u32) -> COLORREF {
        let r = (rgb >> 16) & 0xff;
        let g = (rgb >> 8) & 0xff;
        let b = rgb & 0xff;
        (b << 16) | (g << 8) | r
    }

    fn body_top(payload: &ToastPayload) -> i32 {
        if payload.title.trim().is_empty() {
            28
        } else {
            50
        }
    }

    fn body_font() -> HFONT {
        unsafe {
            CreateFontW(
                -13,
                0,
                0,
                0,
                FW_NORMAL as i32,
                0,
                0,
                0,
                0,
                0,
                0,
                CLEARTYPE_QUALITY as u32,
                0,
                wide("Segoe UI").as_ptr(),
            )
        }
    }

    // DT_WORDBREAK alone expands the measured rectangle for an unbroken
    // handle wider than the available width. Split just those words first.
    fn body_text(dc: HDC, body: &str, width: i32) -> Vec<u16> {
        let mut text = wide(body);
        let mut start = 0;
        while start < text.len() - 1 {
            let word = &text[start..];
            let length = word.iter().position(|&c| c <= 32).unwrap_or(0);
            let mut fit = 0;
            let mut size = SIZE::default();
            if length > 0
                && unsafe {
                    GetTextExtentExPointW(
                        dc,
                        word.as_ptr(),
                        length as i32,
                        width,
                        &mut fit,
                        null_mut(),
                        &mut size,
                    )
                } != 0
                && fit > 0
                && (fit as usize) < length
            {
                let mut end = start + fit as usize;
                if (0xd800..=0xdbff).contains(&text[end - 1]) {
                    end -= 1;
                }
                if end > start {
                    text.insert(end, b'\n' as u16);
                    start = end + 1;
                    continue;
                }
            }
            start += length + 1;
        }
        text
    }

    fn toast_height(payload: &ToastPayload, width: i32) -> i32 {
        let minimum = if payload.image.is_some() {
            TOAST_THUMB_BOX as i32 + 24
        } else {
            60
        };
        if payload.body.trim().is_empty() {
            return minimum;
        }
        let left = if payload.image.is_some() {
            14 + TOAST_THUMB_BOX as i32 + 12
        } else {
            16
        };
        let mut rect = RECT {
            left,
            top: 0,
            right: width - 14,
            bottom: 0,
        };
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            if dc.is_null() {
                return minimum.max(120);
            }
            let font = body_font();
            let old = SelectObject(dc, font);
            let text = body_text(dc, &payload.body, rect.right - left);
            DrawTextW(
                dc,
                text.as_ptr(),
                (text.len() - 1) as i32,
                &mut rect,
                DT_CALCRECT | DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
            );
            SelectObject(dc, old);
            DeleteObject(font);
            DeleteDC(dc);
        }
        minimum.max(body_top(payload) + rect.bottom + 12)
    }

    #[test]
    fn medical_toast_wraps_without_a_title_gap() {
        let mut payload = ToastPayload {
            badge: "Incapacité".into(),
            title: String::new(),
            body: "Ada a rejoint le mobilier.".into(),
            accent_rgb: 0xff5d6c,
            position: NotificationPosition::TopRight,
            duration: Duration::from_secs(6),
            image: super::toast_icon("briefcase-medical", 0xff5d6c),
        };
        let short = toast_height(&payload, TOAST_WIDTH_WITH_IMAGE);
        assert_eq!(short, 80);
        payload.body = format!(
            "{} a subi une défaillance mécanique de son squelette.",
            "W".repeat(32)
        );
        let long = toast_height(&payload, TOAST_WIDTH_WITH_IMAGE);
        assert!(long > short, "long {long}, short {short}");
        payload.title = "Titre".into();
        assert_eq!(toast_height(&payload, TOAST_WIDTH_WITH_IMAGE), long + 22);
    }

    unsafe fn create_toast_window(payload: &ToastPayload) -> Option<ActiveToast> {
        let has_image = payload.image.is_some();
        let width = if has_image {
            TOAST_WIDTH_WITH_IMAGE
        } else {
            TOAST_WIDTH
        };
        let height = toast_height(payload, width);

        let class = class_name();
        let hinstance = unsafe { GetModuleHandleW(null()) };
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST
                    | WS_EX_NOACTIVATE
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOOLWINDOW
                    | WS_EX_LAYERED,
                class.as_ptr(),
                null(),
                WS_POPUP,
                0,
                0,
                width,
                height,
                null_mut(),
                null_mut(),
                hinstance,
                null(),
            )
        };
        if hwnd.is_null() {
            return None;
        }

        unsafe {
            paint_layered_toast(hwnd, width, height, payload);
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }

        Some(ActiveToast {
            hwnd,
            width,
            height,
            position: payload.position,
            expires_at: Instant::now() + payload.duration,
        })
    }

    unsafe fn paint_layered_toast(hwnd: HWND, width: i32, height: i32, payload: &ToastPayload) {
        unsafe {
            let screen_dc = GetDC(null_mut());
            let mem_dc = CreateCompatibleDC(screen_dc);

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height, // top-down DIB
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    biSizeImage: 0,
                    biXPelsPerMeter: 0,
                    biYPelsPerMeter: 0,
                    biClrUsed: 0,
                    biClrImportant: 0,
                },
                bmiColors: [std::mem::zeroed()],
            };

            let mut bits: *mut c_void = null_mut();
            let dib = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if dib.is_null() || bits.is_null() {
                DeleteDC(mem_dc);
                ReleaseDC(null_mut(), screen_dc);
                return;
            }
            let old_bmp = SelectObject(mem_dc, dib);

            // Clear to transparent black (0x00000000)
            let pixel_count = (width * height) as usize;
            let pixels = std::slice::from_raw_parts_mut(bits as *mut u32, pixel_count);
            pixels.fill(0);

            // Draw card background (#141e2b) with border (#38506b) using GDI
            let bg_brush = CreateSolidBrush(rgb_to_colorref(0x141e2b));
            let border_pen = CreatePen(PS_SOLID, 1, rgb_to_colorref(0x38506b));
            let old_brush = SelectObject(mem_dc, bg_brush);
            let old_pen = SelectObject(mem_dc, border_pen);
            RoundRect(mem_dc, 0, 0, width, height, 14, 14);
            SelectObject(mem_dc, old_brush);
            SelectObject(mem_dc, old_pen);
            DeleteObject(bg_brush);
            DeleteObject(border_pen);

            // Left colored accent stripe
            let accent_brush = CreateSolidBrush(rgb_to_colorref(payload.accent_rgb));
            let accent_pen = CreatePen(PS_SOLID, 1, rgb_to_colorref(payload.accent_rgb));
            let old_brush = SelectObject(mem_dc, accent_brush);
            let old_pen = SelectObject(mem_dc, accent_pen);
            RoundRect(mem_dc, 1, 8, 5, height - 8, 4, 4);
            SelectObject(mem_dc, old_brush);
            SelectObject(mem_dc, old_pen);
            DeleteObject(accent_brush);
            DeleteObject(accent_pen);

            // Optional thumbnail box on the left
            let thumb_box = TOAST_THUMB_BOX as i32;
            let thumb_left = 14;
            let thumb_top = (height - thumb_box) / 2;
            let text_left = if payload.image.is_some() {
                let thumb_bg = CreateSolidBrush(rgb_to_colorref(0x0d1520));
                let thumb_pen = CreatePen(PS_SOLID, 1, rgb_to_colorref(0x283b52));
                let old_brush = SelectObject(mem_dc, thumb_bg);
                let old_pen = SelectObject(mem_dc, thumb_pen);
                RoundRect(
                    mem_dc,
                    thumb_left,
                    thumb_top,
                    thumb_left + thumb_box,
                    thumb_top + thumb_box,
                    10,
                    10,
                );
                SelectObject(mem_dc, old_brush);
                SelectObject(mem_dc, old_pen);
                DeleteObject(thumb_bg);
                DeleteObject(thumb_pen);
                thumb_left + thumb_box + 12
            } else {
                16
            };

            SetBkMode(mem_dc, TRANSPARENT as i32);
            let font_face = wide("Segoe UI");

            // Badge (uppercase, accent color)
            let badge_font = CreateFontW(
                -12,
                0,
                0,
                0,
                FW_SEMIBOLD as i32,
                0,
                0,
                0,
                0,
                0,
                0,
                CLEARTYPE_QUALITY as u32,
                0,
                font_face.as_ptr(),
            );
            let old_font = SelectObject(mem_dc, badge_font);
            SetTextColor(mem_dc, rgb_to_colorref(payload.accent_rgb));
            let badge_text = wide(&payload.badge.to_uppercase());
            let mut badge_rect = RECT {
                left: text_left,
                top: 10,
                right: width - 14,
                bottom: 26,
            };
            DrawTextW(
                mem_dc,
                badge_text.as_ptr(),
                (badge_text.len() - 1) as i32,
                &mut badge_rect,
                DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            SelectObject(mem_dc, old_font);
            DeleteObject(badge_font);

            // Title (bold white #f5f9ff)
            if !payload.title.trim().is_empty() {
                let title_font = CreateFontW(
                    -15,
                    0,
                    0,
                    0,
                    FW_BOLD as i32,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    CLEARTYPE_QUALITY as u32,
                    0,
                    font_face.as_ptr(),
                );
                let old_font = SelectObject(mem_dc, title_font);
                SetTextColor(mem_dc, rgb_to_colorref(0xf5f9ff));
                let title_text = wide(&payload.title);
                let mut title_rect = RECT {
                    left: text_left,
                    top: 28,
                    right: width - 14,
                    bottom: 48,
                };
                DrawTextW(
                    mem_dc,
                    title_text.as_ptr(),
                    (title_text.len() - 1) as i32,
                    &mut title_rect,
                    DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
                SelectObject(mem_dc, old_font);
                DeleteObject(title_font);
            }

            // Body (#d3deeb)
            if !payload.body.trim().is_empty() {
                let body_font = body_font();
                let old_font = SelectObject(mem_dc, body_font);
                SetTextColor(mem_dc, rgb_to_colorref(0xd3deeb));
                let body_text = body_text(mem_dc, &payload.body, width - 14 - text_left);
                let mut body_rect = RECT {
                    left: text_left,
                    top: body_top(payload),
                    right: width - 14,
                    bottom: height - 10,
                };
                DrawTextW(
                    mem_dc,
                    body_text.as_ptr(),
                    (body_text.len() - 1) as i32,
                    &mut body_rect,
                    DT_LEFT | DT_WORDBREAK | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
                SelectObject(mem_dc, old_font);
                DeleteObject(body_font);
            }

            // GDI leaves the alpha byte at 0 on painted pixels; convert every non-zero pixel to
            // premultiplied ARGB at 240/255 (~94% opacity) for crisp UpdateLayeredWindow compositing.
            const ALPHA: u32 = 240;
            for px in pixels.iter_mut() {
                if *px != 0 {
                    let r = ((*px >> 16) & 0xff) * ALPHA / 255;
                    let g = ((*px >> 8) & 0xff) * ALPHA / 255;
                    let b = (*px & 0xff) * ALPHA / 255;
                    *px = (ALPHA << 24) | (r << 16) | (g << 8) | b;
                }
            }

            if let Some(image) = &payload.image {
                let dst_x = thumb_left + (thumb_box - image.width as i32) / 2;
                let dst_y = thumb_top + (thumb_box - image.height as i32) / 2;
                super::blit_toast_image(pixels, width, height, image, dst_x, dst_y, ALPHA);
            }

            let size = SIZE {
                cx: width,
                cy: height,
            };
            let src_pt = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            UpdateLayeredWindow(
                hwnd,
                screen_dc,
                null(),
                &size,
                mem_dc,
                &src_pt,
                0,
                &blend,
                ULW_ALPHA,
            );

            SelectObject(mem_dc, old_bmp);
            DeleteObject(dib);
            DeleteDC(mem_dc);
            ReleaseDC(null_mut(), screen_dc);
        }
    }
}

fn blit_toast_image(
    dst_pixels: &mut [u32],
    dst_width: i32,
    dst_height: i32,
    image: &ToastImage,
    dst_x: i32,
    dst_y: i32,
    card_alpha: u32,
) {
    let w = image.width as i32;
    let h = image.height as i32;
    for sy in 0..h {
        let py = dst_y + sy;
        if py < 0 || py >= dst_height {
            continue;
        }
        for sx in 0..w {
            let px = dst_x + sx;
            if px < 0 || px >= dst_width {
                continue;
            }
            let src_idx = ((sy * w + sx) * 4) as usize;
            let sb = u32::from(image.bgra[src_idx]);
            let sg = u32::from(image.bgra[src_idx + 1]);
            let sr = u32::from(image.bgra[src_idx + 2]);
            let sa = u32::from(image.bgra[src_idx + 3]);
            if sa == 0 {
                continue;
            }
            let dst_idx = (py * dst_width + px) as usize;
            let bg = dst_pixels[dst_idx];
            // Unpremultiply the card background pixel before blending the thumbnail over it.
            let bg_a = (bg >> 24) & 0xff;
            if bg_a == 0 {
                continue;
            }
            let bg_r = (((bg >> 16) & 0xff) * 255 / bg_a).min(255);
            let bg_g = (((bg >> 8) & 0xff) * 255 / bg_a).min(255);
            let bg_b = ((bg & 0xff) * 255 / bg_a).min(255);

            let inv = 255 - sa;
            let out_r = ((sr * sa + bg_r * inv) / 255) * card_alpha / 255;
            let out_g = ((sg * sa + bg_g * inv) / 255) * card_alpha / 255;
            let out_b = ((sb * sa + bg_b * inv) / 255) * card_alpha / 255;
            dst_pixels[dst_idx] = (card_alpha << 24) | (out_r << 16) | (out_g << 8) | out_b;
        }
    }
}

#[cfg(not(windows))]
mod overlay {
    use super::ToastImage;
    use crate::theme::NotificationPosition;
    use std::time::Duration;

    pub fn show(
        _badge: String,
        _title: String,
        _body: String,
        _accent_rgb: u32,
        _position: NotificationPosition,
        _duration: Duration,
        _image: Option<ToastImage>,
    ) {
    }
}

#[cfg(test)]
mod tests {
    use std::{net::TcpListener, thread};

    use super::*;

    #[test]
    fn refinery_toast_is_local_and_can_be_muted_after_catalog_refresh() {
        use corpo_core::presence::RefineryCompletion;
        let mut types = default_notification_types();
        types.retain(|t| t.id != REFINERY_COMPLETE);
        let types = with_local_types(with_local_types(types));
        assert_eq!(
            types.iter().filter(|t| t.id == REFINERY_COMPLETE).count(),
            1
        );
        let mut settings = NotificationSettings::default();
        for (orders, title) in [
            (Some(1), "Commande terminée"),
            (Some(3), "3 commandes terminées"),
            (None, "Commandes terminées"),
        ] {
            let event = refinery_notification(RefineryCompletion {
                orders,
                station: Some("Test Station".into()),
            });
            assert_eq!(event.title, title);
            assert_eq!(event.body, "Test Station");
            assert!(toast_icon(event.icon.as_deref().unwrap(), 0xffffff).is_some());
            assert_eq!(should_deliver(&event, &settings), (true, true));
            settings.set_type_enabled(REFINERY_COMPLETE, false);
            assert_eq!(should_deliver(&event, &settings), (false, false));
            settings.set_type_enabled(REFINERY_COMPLETE, true);
        }
    }

    #[test]
    fn hex_color_and_delivery_preferences_filter_properly() {
        assert_eq!(parse_hex_color(Some("#3ddc97"), 0x51d8e6), 0x3ddc97);
        assert_eq!(parse_hex_color(Some("invalid"), 0x51d8e6), 0x51d8e6);
        assert_eq!(parse_hex_color(None, 0x51d8e6), 0x51d8e6);

        let mut settings = NotificationSettings::default();
        let event = NotificationEvent {
            check_for_update: false,
            id: "n1".into(),
            category: "planning_invite".into(),
            badge: "Planning".into(),
            title: "Op".into(),
            body: "Test".into(),
            color: None,
            sound: true,
            sound_name: Some("05-pulsar".into()),
            image_url: None,
            icon: None,
        };
        assert_eq!(should_deliver(&event, &settings), (true, true));

        settings.set_type_enabled("planning_invite", false);
        assert_eq!(should_deliver(&event, &settings), (false, false));

        settings.set_type_enabled("planning_invite", true);
        settings.popup_enabled = false;
        assert_eq!(should_deliver(&event, &settings), (false, true));

        settings.sound_enabled = false;
        assert_eq!(should_deliver(&event, &settings), (false, false));

        assert_eq!(resolve_sound_wave(None), DEFAULT_NOTIFICATION_SOUND_WAVE);
        assert_eq!(
            resolve_sound_wave(Some("son-inexistant")),
            DEFAULT_NOTIFICATION_SOUND_WAVE
        );
        assert_eq!(
            resolve_sound_wave(Some("   ")),
            DEFAULT_NOTIFICATION_SOUND_WAVE
        );
        assert_eq!(
            resolve_sound_wave(Some("03-balise")),
            DEFAULT_NOTIFICATION_SOUND_WAVE
        );
        assert_eq!(
            resolve_sound_wave(Some("03-BALISE.wav")),
            DEFAULT_NOTIFICATION_SOUND_WAVE
        );
        assert_ne!(
            resolve_sound_wave(Some("05-pulsar")),
            DEFAULT_NOTIFICATION_SOUND_WAVE
        );
        assert_eq!(
            resolve_sound_wave(Some("05-pulsar")),
            resolve_sound_wave(Some("05-pulsar.wav"))
        );
        assert_ne!(
            resolve_sound_wave(Some("blueprint-acquired")),
            DEFAULT_NOTIFICATION_SOUND_WAVE
        );
    }

    #[test]
    fn receiving_medical_notifications_is_independent_from_sharing() {
        let event: NotificationEvent = serde_json::from_value(serde_json::json!({
            "id": "test", "title": "", "body": "Ada a rejoint le mobilier.",
            "icon": "briefcase-medical", "category": "member_incapacitated"
        }))
        .unwrap();
        assert_eq!(event.icon.as_deref(), Some("briefcase-medical"));
        let mut prefs = crate::theme::Preferences::default();
        prefs.share_incapacitation = false;
        assert_eq!(should_deliver(&event, &prefs.notifications), (true, true));
        prefs.share_incapacitation = true;
        prefs
            .notifications
            .set_type_enabled("member_incapacitated", false);
        assert_eq!(should_deliver(&event, &prefs.notifications), (false, false));
        let death = NotificationEvent {
            category: "member_dead".into(),
            ..event.clone()
        };
        prefs.share_death = false;
        assert_eq!(should_deliver(&death, &prefs.notifications), (true, true));
        prefs
            .notifications
            .set_type_enabled("member_incapacitated", true);
        prefs.notifications.set_type_enabled("member_dead", false);
        assert_eq!(should_deliver(&death, &prefs.notifications), (false, false));
        assert_eq!(should_deliver(&event, &prefs.notifications), (true, true));
    }

    #[test]
    fn embedded_icons_use_the_accent_and_unknown_names_are_optional() {
        assert!(
            resolve_sound_wave(Some("dead")) == include_bytes!("../assets/notifications/dead.wav")
        );
        for name in ["briefcase-medical", "ghost", "alarm-clock", "rocket"] {
            let image = toast_icon(name, 0xff5d6c).unwrap();
            assert_eq!((image.width, image.height), (56, 56));
            assert!(
                image
                    .bgra
                    .chunks_exact(4)
                    .any(|p| p == [0x6c, 0x5d, 0xff, 255])
            );
            assert!(image.bgra.chunks_exact(4).any(|p| p[3] == 0));
        }
        assert!(toast_icon("unknown-icon-name", 0).is_none());
        assert!(toast_icon("../briefcase-medical", 0).is_none());
        assert_ne!(
            resolve_sound_wave(Some("incapacitated")),
            DEFAULT_NOTIFICATION_SOUND_WAVE
        );
    }

    #[test]
    fn toast_image_scales_preserving_aspect_ratio_and_composites_bgra() {
        let mut raw = vec![0u8; 120 * 60 * 4];
        for px in raw.chunks_exact_mut(4) {
            // Opaque cyan in BGRA: B=230, G=216, R=81, A=255
            px.copy_from_slice(&[230, 216, 81, 255]);
        }
        let buf = ImageBuffer::<Rgba<u8>, Vec<u8>>::from_raw(120, 60, raw).unwrap();
        let render = RenderImage::new([image::Frame::new(buf)]);
        let thumb = ToastImage::from_render_image(&render, 56).expect("thumbnail");
        assert_eq!((thumb.width, thumb.height), (56, 28));

        // Premultiplied dark card pixel (alpha 240)
        let mut canvas = vec![(240u32 << 24) | (10 << 16) | (20 << 8) | 30; 64 * 64];
        blit_toast_image(&mut canvas, 64, 64, &thumb, 4, 18, 240);
        let center = canvas[(24 * 64 + 20) as usize];
        assert_eq!((center >> 24) & 0xff, 240);
        assert_eq!((center >> 16) & 0xff, 81 * 240 / 255);
        assert_eq!((center >> 8) & 0xff, 216 * 240 / 255);
        assert_eq!(center & 0xff, 230 * 240 / 255);
    }

    fn test_runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    async fn accept_websocket(listener: TcpListener) -> TcpStream {
        listener.set_nonblocking(true).unwrap();
        let listener = tokio::net::TcpListener::from_std(listener).unwrap();
        let (mut stream, _) = listener.accept().await.unwrap();
        stream.set_nodelay(true).unwrap();
        let mut header = Vec::new();
        while !header.ends_with(b"\r\n\r\n") {
            header.push(stream.read_u8().await.unwrap());
        }
        stream.write_all(
            b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: dummy\r\n\r\n"
        ).await.unwrap();
        stream
    }

    async fn write_server_text(stream: &mut TcpStream, text: &str) {
        let bytes = text.as_bytes();
        let mut frame = vec![0x81u8];
        if bytes.len() < 126 {
            frame.push(bytes.len() as u8);
        } else {
            frame.push(126);
            frame.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
        }
        frame.extend_from_slice(bytes);
        stream.write_all(&frame).await.unwrap();
    }

    async fn receive_json(stream: &mut TcpStream) -> serde_json::Value {
        let WsFrame::Text(msg) = timeout(Duration::from_secs(4), read_frame(stream))
            .await
            .unwrap()
            .unwrap()
        else {
            panic!("missing message")
        };
        serde_json::from_str(&msg).unwrap()
    }

    #[test]
    fn websocket_shares_notifications_and_acknowledged_presence_on_one_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = async move {
            let mut stream = accept_websocket(listener).await;
            write_server_text(
                &mut stream,
                r#"{"type":"hello","types":[{"id":"planning_invite","label":"Invitations","description":"","default_enabled":true}]}"#,
            ).await;
            write_server_text(
                &mut stream,
                r#"{"type":"presence_sync","members":[{"id":"m","display_name":"Ada","handle":"Ada","telemetry":true}]}"#,
            ).await;
            let position = receive_json(&mut stream).await;
            assert_eq!(position["type"], "presence");
            assert_eq!(position["telemetry"], true);
            assert_eq!(position["location_name"], "Orison");
            let ack = serde_json::json!({"type":"presence_ack","request_id":position["request_id"],
                "position":{"id":"m","shard":"a","telemetry":true,"location_name":"Orison","presence_at":"2026-01-02T00:00:00Z"}});
            write_server_text(&mut stream, &ack.to_string()).await;
            // Do not complete the incoming notification until the first alert arrives.
            let notification = br##"{"type":"notification","id":"n_1","category":"planning_invite","badge":"Planning","title":"Raid","body":"Go","color":"#3ddc97","sound":true,"sound_name":"05-pulsar"}"##;
            stream.write_all(&[0x81, 126]).await.unwrap();
            stream.write_u16(notification.len() as u16).await.unwrap();
            stream.write_all(&notification[..10]).await.unwrap();
            for kind in ["incapacitation", "death"] {
                let report = receive_json(&mut stream).await;
                if kind == "incapacitation" {
                    stream.write_all(&notification[10..]).await.unwrap();
                }
                assert_eq!(report["type"], kind);
                assert_eq!(report["telemetry"], true);
                assert!(report.get("handle").is_none());
                let ack = serde_json::json!({"type": format!("{kind}_ack"), "request_id": report["request_id"], "ok": true});
                write_server_text(&mut stream, &ack.to_string()).await;
            }
            stream.write_all(&[0x88, 0x00]).await.unwrap();
            assert!(matches!(
                read_frame(&mut stream).await.unwrap(),
                WsFrame::Close
            ));
        };

        let (_stop, shutdown) = async_channel::bounded(1);
        let url = Url::parse(&format!("ws://{addr}/v1/ws?ticket=abc")).unwrap();
        let mut received_types = Vec::new();
        let mut received_notifs = Vec::new();
        let presence = PresenceLink::default();
        let mut writer = None;
        let worker = run_ws_session(&url, &shutdown, &presence, |msg| match msg {
            ServerPush::PresenceSync { members } => {
                assert!(members[0].telemetry);
                let link = presence.clone();
                writer = Some(thread::spawn(move || {
                    thread::sleep(Duration::from_millis(50));
                    let sent = Instant::now();
                    let result = link.send(&corpo_core::presence::PresenceSnapshot {
                        telemetry: true,
                        shard: "a".into(),
                        position: corpo_core::presence::Position {
                            location_name: "Orison".into(),
                            ..Default::default()
                        },
                        updated_at: "2026-01-02T00:00:00Z".into(),
                    });
                    eprintln!("presence (loopback ACK) {:?}", sent.elapsed());
                    assert!(sent.elapsed() < Duration::from_millis(700));
                    use corpo_core::presence::PlayerAlert;
                    for kind in [PlayerAlert::Incapacitation, PlayerAlert::Death] {
                        thread::sleep(Duration::from_millis(50));
                        let sent = Instant::now();
                        assert!(link.send_player_alert(
                            &PlayerAlertReport {
                                kind,
                                request_id: Uuid::new_v4().to_string(),
                                occurred_at: jiff::Timestamp::now().to_string(),
                                telemetry: true,
                            },
                            Duration::from_secs(3)
                        ));
                        eprintln!("{kind:?} (loopback ACK) {:?}", sent.elapsed());
                        assert!(sent.elapsed() < Duration::from_millis(700));
                    }
                    result
                }));
            }
            ServerPush::Hello { types } => received_types = types,
            ServerPush::Notification(n) => received_notifs.push(n),
            _ => {}
        });
        let (connected, ()) = test_runtime().block_on(async {
            timeout(
                Duration::from_secs(6),
                futures_lite::future::zip(worker, server),
            )
            .await
            .unwrap()
        });

        assert!(connected);
        let saved = writer.unwrap().join().unwrap().unwrap();
        assert_eq!(saved.id, "m");
        assert!(saved.telemetry);
        assert_eq!(saved.position.location_name, "Orison");
        assert_eq!(received_types.len(), 1);
        assert_eq!(received_types[0].id, "planning_invite");
        assert_eq!(received_notifs.len(), 1);
        assert_eq!(received_notifs[0].title, "Raid");
        assert_eq!(received_notifs[0].color.as_deref(), Some("#3ddc97"));
        assert_eq!(received_notifs[0].sound_name.as_deref(), Some("05-pulsar"));
    }

    #[test]
    fn websocket_heartbeat_accepts_pong_then_times_out_on_silence() {
        test_runtime().block_on(async {
            let (client, mut peer) = tokio::io::duplex(8192);
            let presence = PresenceLink::default();
            let (_stop, shutdown) = async_channel::bounded(1);
            let worker = exchange_frames(client, &shutdown, &presence, |_| {}, Duration::from_millis(120), Duration::from_millis(60));
            let server = async {
                for i in 0..2 {
                    assert!(matches!(read_frame(&mut peer).await.unwrap(), WsFrame::Text(s) if s == "ping"));
                    if i == 0 {
                        peer.write_all(b"\x81\x04pong").await.unwrap();
                    }
                }
            };
            let (result, ()) = timeout(Duration::from_secs(2), futures_lite::future::zip(worker, server)).await.unwrap();
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
        });
    }

    #[test]
    fn websocket_disconnect_releases_unacknowledged_alert_before_reconnect() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!("ws://{}/ws", listener.local_addr().unwrap())).unwrap();
        let (_stop, shutdown) = async_channel::bounded(1);
        let presence = PresenceLink::default();
        let runtime = test_runtime();
        for acknowledge in [false, true] {
            let mut writer = None;
            let worker = run_ws_session(&url, &shutdown, &presence, |msg| {
                if let ServerPush::PresenceSync { .. } = msg {
                    let link = presence.clone();
                    writer = Some(thread::spawn(move || {
                        link.send_player_alert(
                            &PlayerAlertReport {
                                kind: corpo_core::presence::PlayerAlert::Death,
                                request_id: Uuid::new_v4().to_string(),
                                occurred_at: jiff::Timestamp::now().to_string(),
                                telemetry: false,
                            },
                            Duration::from_secs(3),
                        )
                    }));
                }
            });
            let server = async {
                let mut stream = accept_websocket(listener.try_clone().unwrap()).await;
                write_server_text(&mut stream, r#"{"type":"presence_sync","members":[]}"#).await;
                let report = receive_json(&mut stream).await;
                assert_eq!(report["type"], "death");
                if acknowledge {
                    let ack = serde_json::json!({"type": "death_ack", "request_id": report["request_id"], "ok": true});
                    write_server_text(&mut stream, &ack.to_string()).await;
                }
            };
            runtime.block_on(async {
                timeout(
                    Duration::from_secs(2),
                    futures_lite::future::zip(worker, server),
                )
                .await
                .unwrap()
            });
            assert!(!presence.state.lock().unwrap().ready);
            let start = Instant::now();
            assert_eq!(writer.unwrap().join().unwrap(), acknowledge);
            assert!(start.elapsed() < Duration::from_millis(700));
        }
    }

    #[test]
    fn websocket_shutdown_interrupts_idle_session() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!("ws://{}/ws", listener.local_addr().unwrap())).unwrap();
        let (stop, shutdown) = async_channel::bounded(1);
        let presence = PresenceLink::default();
        test_runtime().block_on(async {
            let ready = Notify::new();
            let server = async {
                let mut stream = accept_websocket(listener).await;
                write_server_text(&mut stream, r#"{"type":"presence_sync","members":[]}"#).await;
                ready.notified().await;
                assert!(presence.state.lock().unwrap().ready);
                stop.close();
                assert!(matches!(
                    read_frame(&mut stream).await.unwrap(),
                    WsFrame::Close
                ));
            };
            let worker = run_ws_session(&url, &shutdown, &presence, |_| ready.notify_one());
            let _ = timeout(
                Duration::from_millis(700),
                futures_lite::future::zip(worker, server),
            )
            .await
            .unwrap();
        });
    }

    #[test]
    fn only_explicit_update_announcements_request_a_check() {
        for (extra, expected) in [("", false), (r#","check_for_update":true"#, true)] {
            let frame =
                format!(r#"{{"type":"notification","id":"n","title":"Mise à jour"{extra}}}"#);
            let ServerPush::Notification(event) = serde_json::from_str(&frame).unwrap() else {
                panic!()
            };
            assert_eq!(event.check_for_update, expected);
            assert_eq!(
                should_deliver(&event, &NotificationSettings::default()),
                (!expected, !expected)
            );
        }
    }

    #[test]
    fn websocket_decodes_invalidation_push_frames() {
        let parsed: ServerPush = serde_json::from_str(
            r#"{"type":"invalidate","resources":["operation_messages","expenses"],"actor_id":"m_1","operation_id":"op_42"}"#,
        )
        .unwrap();
        match parsed {
            ServerPush::Invalidate {
                resources,
                actor_id,
                operation_id,
            } => {
                assert_eq!(resources, vec!["operation_messages", "expenses"]);
                assert_eq!(actor_id.as_deref(), Some("m_1"));
                assert_eq!(operation_id.as_deref(), Some("op_42"));
            }
            _ => panic!("expected ServerPush::Invalidate"),
        }
    }
}
