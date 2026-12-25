//! Read-only Star Citizen 5.0 TelemetryStream. Decode only the fields needed for presence and player alerts.
use std::time::Duration;

use corpo_core::presence::{PlayerAlert, Position};
use prost::Message;
use tokio::time::{Instant, timeout, timeout_at};
use tonic::{Code, Request, client::Grpc, codegen::http::uri::PathAndQuery, transport::Endpoint};
use tonic_prost::ProstCodec;

const ADDRESS: &str = "http://127.0.0.1:2942";
const STREAM: &str = "/sc.game.telemetry.v1.GameTelemetryService/TelemetryStream";
const STALL: Duration = Duration::from_secs(3);

#[derive(Clone, PartialEq, Message)]
struct Empty {}

#[derive(Clone, PartialEq, Message)]
struct Frame {
    #[prost(message, optional, tag = "1")]
    header: Option<Header>,
    #[prost(message, optional, tag = "5")]
    events: Option<EventsFrame>,
    #[prost(message, optional, tag = "6")]
    actor: Option<Actor>,
    #[prost(message, optional, tag = "9")]
    game: Option<Game>,
}
#[derive(Clone, PartialEq, Message)]
struct EventsFrame {
    #[prost(message, repeated, tag = "1")]
    events: Vec<GameEvent>,
}
#[derive(Clone, PartialEq, Message)]
struct GameEvent {
    #[prost(int32, tag = "1")]
    kind: i32,
}
pub(crate) struct Alert {
    pub kind: PlayerAlert,
    pub time: jiff::Timestamp,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum LifeState {
    #[default]
    Unknown,
    Alive,
    Downed,
}

impl Frame {
    fn in_pu(&self) -> bool {
        self.game
            .as_ref()
            .is_some_and(|g| g.state == 3 && g.game_mode == "SC_Default")
    }

    fn health(&self) -> Option<f32> {
        let hp = self.actor.as_ref()?.vitals.as_ref()?.health.as_ref()?;
        // Protobuf omits a zero current value. An empty gauge has no valid max.
        (hp.max.is_finite() && hp.max > 0.0 && hp.current.is_finite() && hp.current >= 0.0)
            .then_some(hp.current)
    }

    fn alerts(&self, life: &mut LifeState) -> Vec<Alert> {
        const ACTOR_SPAWN: i32 = 1;
        const ACTOR_DEAD: i32 = 2;
        const ACTOR_RESPAWN: i32 = 5;
        const ACTOR_DOWNED: i32 = 6;
        if !self.in_pu() {
            *life = LifeState::Unknown;
            return Vec::new();
        }
        let health = self.health();
        let mut alerts = Vec::new();
        let alert = |kind| Alert {
            kind,
            time: jiff::Timestamp::now(),
        };
        // Explicit events still work when the actor is absent from the frame.
        // Process them first so a direct death at zero HP stays a death only.
        for event in self.events.iter().flat_map(|frame| &frame.events) {
            match event.kind {
                ACTOR_SPAWN | ACTOR_RESPAWN => *life = LifeState::Unknown,
                ACTOR_DEAD => {
                    *life = LifeState::Unknown;
                    alerts.push(alert(PlayerAlert::Death));
                }
                ACTOR_DOWNED if *life != LifeState::Downed => {
                    alerts.push(alert(PlayerAlert::Incapacitation));
                    // Event-only streams cannot rely on a health reading to rearm.
                    if health.is_some() || *life == LifeState::Alive {
                        *life = LifeState::Downed;
                    }
                }
                _ => {}
            }
        }
        if alerts.is_empty()
            && let Some(hp) = health
        {
            if hp > 0.0 {
                *life = LifeState::Alive;
            } else if *life == LifeState::Alive {
                alerts.push(alert(PlayerAlert::Incapacitation));
                *life = LifeState::Downed;
            }
        }
        alerts
    }
}
#[derive(Clone, PartialEq, Message)]
struct Header {
    #[prost(uint64, tag = "1")]
    sequence: u64,
}
#[derive(Clone, PartialEq, Message)]
struct Game {
    #[prost(int32, tag = "1")]
    state: i32,
    #[prost(string, tag = "3")]
    game_mode: String,
    #[prost(message, optional, tag = "5")]
    debug: Option<GameDebug>,
}
#[derive(Clone, PartialEq, Message)]
struct GameDebug {
    #[prost(string, tag = "10")]
    shard: String,
}
#[derive(Clone, PartialEq, Message)]
struct Actor {
    #[prost(message, optional, tag = "1")]
    vitals: Option<ActorVitals>,
    #[prost(message, optional, tag = "2")]
    state: Option<ActorState>,
}
#[derive(Clone, PartialEq, Message)]
struct ActorVitals {
    #[prost(message, optional, tag = "1")]
    health: Option<Gauge>,
}
#[derive(Clone, PartialEq, Message)]
struct Gauge {
    #[prost(float, tag = "1")]
    current: f32,
    #[prost(float, tag = "2")]
    max: f32,
}
#[derive(Clone, PartialEq, Message)]
struct ActorState {
    #[prost(message, optional, tag = "6")]
    location: Option<Location>,
}
#[derive(Clone, PartialEq, Message)]
struct Location {
    #[prost(message, repeated, tag = "1")]
    hierarchy: Vec<Place>,
}
#[derive(Clone, PartialEq, Message)]
struct Place {
    #[prost(string, tag = "2")]
    name: String,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Status {
    Missing,
    Checking,
    Unreachable,
    Inactive,
    Rejected,
    Unavailable,
    Available,
    Live(Reading),
}

impl Status {
    pub fn active(&self) -> bool {
        matches!(self, Self::Live(_) | Self::Available)
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct Reading {
    pub state: i32,
    pub position: Position,
    pub shard: String,
}

impl Reading {
    pub fn shard_or<'a>(&'a self, log_shard: &'a str) -> &'a str {
        if self.shard.is_empty() {
            log_shard
        } else {
            &self.shard
        }
    }

    fn from_frame(frame: Frame) -> Self {
        let game = frame.game.unwrap_or_default();
        let mut reading = Self {
            state: game.state,
            ..Default::default()
        };
        if game.state == 3
            && let Some(actor) = frame.actor.and_then(|a| a.state)
        {
            reading.shard = game
                .debug
                .map(|d| d.shard)
                .filter(|s| s != "local_shard")
                .unwrap_or_default();
            if let Some(location) = actor.location {
                // Outermost first. Keep intermediate levels together for deeper hierarchies.
                let places = location.hierarchy;
                if let Some((system, rest)) = places.split_first() {
                    reading.position.system_name = system.name.trim().to_owned();
                    if let Some((leaf, parents)) = rest.split_last() {
                        reading.position.location_name = leaf.name.trim().to_owned();
                        reading.position.parent_name = parents
                            .iter()
                            .rev()
                            .map(|p| p.name.trim())
                            .filter(|s| !s.is_empty())
                            .collect::<Vec<_>>()
                            .join(" · ");
                    }
                }
            }
        }
        reading
    }
}

fn grpc_error(status: tonic::Status) -> Status {
    match status.code() {
        Code::Unauthenticated | Code::PermissionDenied => Status::Rejected,
        Code::DeadlineExceeded => Status::Inactive,
        _ => Status::Unavailable,
    }
}

async fn connect_at(address: &str, key: Option<&str>) -> Result<tonic::Streaming<Frame>, Status> {
    let channel = Endpoint::from_shared(address.to_owned())
        .map_err(|_| Status::Unavailable)?
        .connect_timeout(Duration::from_secs(2))
        .connect()
        .await
        .map_err(|_| Status::Unreachable)?;
    let mut client = Grpc::new(channel).max_decoding_message_size(1024 * 1024);
    client.ready().await.map_err(|_| Status::Unavailable)?;
    let mut request = Request::new(Empty {});
    if let Some(key) = key {
        let mut auth = format!("Bearer {key}")
            .parse::<tonic::metadata::AsciiMetadataValue>()
            .map_err(|_| Status::Rejected)?;
        auth.set_sensitive(true);
        request.metadata_mut().insert("authorization", auth);
    }
    client
        .server_streaming(
            request,
            PathAndQuery::from_static(STREAM),
            ProstCodec::default(),
        )
        .await
        .map(|response| response.into_inner())
        .map_err(grpc_error)
}

async fn connect(key: &str) -> Result<tonic::Streaming<Frame>, Status> {
    connect_at(ADDRESS, Some(key)).await
}

fn probe_status_requires_passphrase(
    result: Result<Result<(), Status>, tokio::time::error::Elapsed>,
) -> bool {
    matches!(result, Ok(Err(Status::Rejected)))
}

async fn probe_at(address: &str) -> bool {
    let outcome = timeout(Duration::from_millis(1500), async {
        connect_at(address, None).await.map(|_| ())
    })
    .await;
    probe_status_requires_passphrase(outcome)
}

pub(crate) fn probe_requires_passphrase() -> async_channel::Receiver<bool> {
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let active = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map(|rt| rt.block_on(probe_at(ADDRESS)))
            .unwrap_or(false);
        let _ = tx.send_blocking(active);
    });
    rx
}

// Events are transient even when the position stays unchanged.
type Update = (Status, Vec<Alert>);

struct Progress {
    sequence: Option<u64>,
    life: LifeState,
    first_alerts: Vec<Alert>,
    reading: Option<Reading>,
    deadline: Instant,
}

impl Progress {
    fn new(previous: Option<(u64, LifeState)>) -> Self {
        Self {
            sequence: previous.map(|(seq, _)| seq),
            life: previous.map(|(_, life)| life).unwrap_or_default(),
            first_alerts: Vec::new(),
            reading: None,
            deadline: Instant::now() + STALL,
        }
    }

    fn checkpoint(&self) -> Option<(u64, LifeState)> {
        self.sequence.map(|seq| (seq, self.life))
    }

    fn update(&mut self, frame: Frame, watch: bool) -> Option<Update> {
        let sequence = frame.header.as_ref()?.sequence;
        frame.game.as_ref()?;
        if self.sequence == Some(sequence) {
            return None;
        }
        let previous = self.sequence.replace(sequence);
        if previous.is_none_or(|last| sequence < last) {
            // On startup or a counter reset, wait for proof the stream is live.
            // Keep transient events with their original reception time.
            self.reading = None;
            self.life = LifeState::Unknown;
            self.first_alerts = if watch {
                frame.alerts(&mut self.life)
            } else {
                Vec::new()
            };
            return None;
        }
        self.deadline = Instant::now() + STALL;
        if !watch {
            return Some((Status::Available, vec![]));
        }

        let mut alerts = std::mem::take(&mut self.first_alerts);
        alerts.extend(frame.alerts(&mut self.life));
        let reading = Reading::from_frame(frame);
        if alerts.is_empty() && self.reading.as_ref() == Some(&reading) {
            return None;
        }
        self.reading = Some(reading.clone());
        Some((Status::Live(reading), alerts))
    }
}

async fn receive(
    key: &str,
    watch: bool,
    tx: &async_channel::Sender<Update>,
    checkpoint: &mut Option<(u64, LifeState)>,
) -> Result<(), Status> {
    let mut stream = timeout(STALL, connect(key))
        .await
        .map_err(|_| Status::Inactive)??;
    let mut progress = Progress::new(*checkpoint);
    while !tx.is_closed() {
        if Instant::now() >= progress.deadline {
            return Err(Status::Inactive);
        }
        let frame = timeout_at(progress.deadline, stream.message())
            .await
            .map_err(|_| Status::Inactive)?
            .map_err(grpc_error)?
            .ok_or(Status::Inactive)?;
        let update = progress.update(frame, watch);
        // Keep the health transition and its sequence together across retries.
        if progress.reading.is_some() {
            *checkpoint = progress.checkpoint();
        }
        if let Some(update) = update
            && (tx.send(update).await.is_err() || !watch)
        {
            break;
        }
    }
    Ok(())
}

pub(crate) fn start(key: String, watch: bool) -> async_channel::Receiver<Update> {
    let (tx, rx) = async_channel::bounded(2);
    std::thread::spawn(move || {
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            let _ = tx.send_blocking((Status::Unavailable, vec![]));
            return;
        };
        runtime.block_on(async {
            let mut checkpoint = None;
            while let Err(status) = receive(&key, watch, &tx, &mut checkpoint).await {
                let retry = watch && !matches!(status, Status::Rejected);
                if tx.send((status, vec![])).await.is_err() || !retry {
                    break;
                }
                if timeout(Duration::from_secs(10), tx.closed()).await.is_ok() {
                    break;
                }
            }
        });
    });
    rx
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn pu_alerts_distinguish_death_downed_and_respawn_in_frame_order() {
        let mut frame = Frame {
            game: Some(Game {
                state: 3,
                game_mode: "SC_Default".into(),
                ..Default::default()
            }),
            events: Some(EventsFrame {
                events: vec![GameEvent { kind: 2 }],
            }),
            ..Default::default()
        };
        let mut life = LifeState::Unknown;
        assert_eq!(frame.alerts(&mut life)[0].kind, PlayerAlert::Death);
        frame.events.as_mut().unwrap().events =
            [1, 6, 2, 5].map(|kind| GameEvent { kind }).to_vec();
        let decoded = Frame::decode(frame.encode_to_vec().as_slice()).unwrap();
        let alerts = decoded.alerts(&mut life);
        assert_eq!(
            alerts.iter().map(|a| a.kind).collect::<Vec<_>>(),
            [PlayerAlert::Incapacitation, PlayerAlert::Death]
        );
        frame.game.as_mut().unwrap().game_mode = "EA_Duel".into();
        assert!(frame.alerts(&mut life).is_empty());
        frame.game.as_mut().unwrap().game_mode = "SC_Default".into();
        frame.game.as_mut().unwrap().state = 1;
        assert!(frame.alerts(&mut life).is_empty());
    }

    #[test]
    fn requires_advancing_frames_even_in_menus() {
        let mut progress = Progress::new(None);
        let mut frame = Frame::default();
        assert!(progress.update(frame.clone(), true).is_none());
        frame.game = Some(Game {
            state: 1,
            ..Default::default()
        });
        frame.header = Some(Header { sequence: 12 });
        assert!(progress.update(frame.clone(), true).is_none());
        assert!(progress.update(frame.clone(), true).is_none());
        frame.header = Some(Header { sequence: 13 });
        let Some((Status::Live(reading), alerts)) = progress.update(frame, true) else {
            panic!("expected live telemetry");
        };
        assert!(alerts.is_empty());
        assert!(reading.position.is_empty());
    }

    fn pu_frame(sequence: u64, kinds: &[i32]) -> Frame {
        let frame = Frame {
            header: Some(Header { sequence }),
            actor: Some(Actor {
                vitals: None,
                state: Some(ActorState {
                    location: Some(Location {
                        hierarchy: ["Stanton", "Crusader", "Orison"]
                            .map(|s| Place { name: s.into() })
                            .to_vec(),
                    }),
                }),
            }),
            game: Some(Game {
                state: 3,
                game_mode: "SC_Default".into(),
                debug: Some(GameDebug {
                    shard: "pub_a".into(),
                }),
            }),
            events: Some(EventsFrame {
                events: kinds.iter().map(|&kind| GameEvent { kind }).collect(),
            }),
        };
        Frame::decode(frame.encode_to_vec().as_slice()).unwrap()
    }

    fn health_frame(sequence: u64, current: f32, kinds: &[i32]) -> Frame {
        let mut frame = pu_frame(sequence, kinds);
        frame.actor.as_mut().unwrap().vitals = Some(ActorVitals {
            health: Some(Gauge {
                current,
                max: 100.0,
            }),
        });
        Frame::decode(frame.encode_to_vec().as_slice()).unwrap()
    }

    fn kinds(progress: &mut Progress, frame: Frame) -> Vec<PlayerAlert> {
        progress
            .update(frame, true)
            .into_iter()
            .flat_map(|(_, alerts)| alerts.into_iter().map(|alert| alert.kind))
            .collect()
    }

    #[test]
    fn zero_health_alerts_once_per_fall_even_with_late_or_missing_events() {
        let mut p = Progress::new(None);
        assert!(p.update(health_frame(1, 48.0, &[]), true).is_none());
        assert_eq!(
            kinds(&mut p, health_frame(5, 0.0, &[])),
            [PlayerAlert::Incapacitation]
        );
        for seq in 6..110 {
            assert!(p.update(health_frame(seq, 0.0, &[]), true).is_none());
        }
        assert!(p.update(health_frame(110, 0.0, &[6]), true).is_none());
        assert!(p.update(health_frame(111, 6.0, &[]), true).is_none());
        assert!(p.update(health_frame(112, 100.0, &[]), true).is_none());
        assert_eq!(
            kinds(&mut p, health_frame(113, 0.0, &[6])),
            [PlayerAlert::Incapacitation]
        );
        assert_eq!(
            kinds(&mut p, health_frame(114, 0.0, &[2])),
            [PlayerAlert::Death]
        );
    }

    #[test]
    fn explicit_events_take_priority_over_a_falling_health_gauge() {
        let mut p = Progress::new(None);
        p.update(health_frame(1, 100.0, &[]), true);
        assert_eq!(
            kinds(&mut p, health_frame(2, 0.0, &[2])),
            [PlayerAlert::Death]
        );
        assert!(kinds(&mut p, health_frame(3, 0.0, &[])).is_empty());
        p.update(health_frame(4, 100.0, &[5]), true);
        assert_eq!(
            kinds(&mut p, health_frame(5, 12.0, &[6])),
            [PlayerAlert::Incapacitation]
        );
        assert!(kinds(&mut p, health_frame(6, 0.0, &[])).is_empty());
        p.update(health_frame(7, 100.0, &[]), true);
        assert_eq!(
            kinds(&mut p, health_frame(8, 0.0, &[6, 2])),
            [PlayerAlert::Incapacitation, PlayerAlert::Death]
        );
    }

    #[test]
    fn health_requires_a_valid_transition_in_the_same_pu_session() {
        let mut p = Progress::new(None);
        p.update(health_frame(10, 0.0, &[]), true);
        assert!(kinds(&mut p, health_frame(11, 0.0, &[])).is_empty());
        p.update(health_frame(12, 100.0, &[]), true);
        assert!(p.update(pu_frame(13, &[]), true).is_none());
        let mut empty = health_frame(14, 0.0, &[]);
        empty
            .actor
            .as_mut()
            .unwrap()
            .vitals
            .as_mut()
            .unwrap()
            .health = Some(Gauge::default());
        assert!(p.update(empty, true).is_none());
        assert!(p.update(health_frame(15, f32::NAN, &[]), true).is_none());
        let mut arena = health_frame(16, 0.0, &[]);
        arena.game.as_mut().unwrap().game_mode = "EA_Duel".into();
        assert!(kinds(&mut p, arena).is_empty());
        assert!(kinds(&mut p, health_frame(17, 0.0, &[])).is_empty());
        p.update(health_frame(18, 100.0, &[]), true);
        assert!(p.update(health_frame(1, 0.0, &[]), true).is_none());
        assert!(kinds(&mut p, health_frame(2, 0.0, &[])).is_empty());
    }

    #[test]
    fn reconnect_keeps_health_without_replaying_a_fall() {
        let mut p = Progress::new(None);
        p.update(health_frame(1, 100.0, &[]), true);
        p.update(health_frame(2, 50.0, &[]), true);
        let mut retry = Progress::new(p.checkpoint());
        assert_eq!(
            kinds(&mut retry, health_frame(3, 0.0, &[])),
            [PlayerAlert::Incapacitation]
        );
        let mut again = Progress::new(retry.checkpoint());
        assert!(kinds(&mut again, health_frame(4, 0.0, &[6])).is_empty());
    }

    // Exercise the same decode and update path in the desktop delivery test.
    pub(crate) fn stationary_player_updates() -> impl Iterator<Item = Update> {
        let mut progress = Progress::new(None);
        [
            health_frame(1, 100.0, &[]),
            health_frame(2, 48.0, &[]),
            health_frame(3, 0.0, &[]),
            health_frame(3, 0.0, &[]),
            health_frame(4, 0.0, &[6]),
            pu_frame(5, &[2]),
        ]
        .into_iter()
        .filter_map(move |frame| progress.update(frame, true))
    }

    #[test]
    fn non_medical_event_at_the_same_place_does_not_refresh_presence() {
        let mut progress = Progress::new(Some((99, LifeState::Unknown)));
        assert!(progress.update(pu_frame(100, &[]), true).is_some());
        assert!(progress.update(pu_frame(101, &[1]), true).is_none());
        let mut frame = pu_frame(102, &[]);
        let state = frame.actor.as_mut().unwrap().state.as_mut().unwrap();
        for place in &mut state.location.as_mut().unwrap().hierarchy {
            place.name.push(' ');
        }
        assert!(progress.update(frame, true).is_none());
        assert!(progress.update(pu_frame(103, &[]), true).is_none());
    }

    #[test]
    fn downed_is_immediate_and_unique_with_unchanged_presence() {
        for baseline in [None, Some((99, LifeState::Unknown))] {
            let mut progress = Progress::new(baseline);
            let normal = progress.update(pu_frame(100, &[]), true);
            assert_eq!(normal.is_some(), baseline.is_some());
            let downed = pu_frame(101, &[6]);
            let (Status::Live(reading), alerts) = progress.update(downed.clone(), true).unwrap()
            else {
                panic!("expected live telemetry");
            };
            assert!(reading == Reading::from_frame(pu_frame(100, &[])));
            assert_eq!(alerts.len(), 1);
            assert_eq!(alerts[0].kind, PlayerAlert::Incapacitation);
            assert!(progress.update(downed, true).is_none());
            assert!(progress.update(pu_frame(102, &[]), true).is_none());
        }
    }

    #[test]
    fn reconnect_delivers_new_first_frame_and_ignores_replay() {
        let mut progress = Progress::new(Some((100, LifeState::Unknown)));
        let downed = pu_frame(101, &[6]);
        let (_, alerts) = progress.update(downed.clone(), true).unwrap();
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].kind, PlayerAlert::Incapacitation);
        let mut retry = Progress::new(progress.checkpoint());
        assert!(retry.update(downed, true).is_none());
        let (status, alerts) = retry.update(pu_frame(102, &[]), true).unwrap();
        assert!(matches!(status, Status::Live(_)));
        assert!(alerts.is_empty());
    }

    #[test]
    fn first_frame_alerts_survive_start_and_sequence_reset_only_while_watching() {
        for baseline in [None, Some((100, LifeState::Unknown))] {
            let mut progress = Progress::new(baseline);
            assert!(progress.update(pu_frame(1, &[6]), true).is_none());
            assert!(progress.update(pu_frame(1, &[6]), true).is_none());
            let (_, alerts) = progress.update(pu_frame(2, &[2]), true).unwrap();
            assert_eq!(
                alerts.iter().map(|a| a.kind).collect::<Vec<_>>(),
                [PlayerAlert::Incapacitation, PlayerAlert::Death]
            );
        }
        let mut probe = Progress::new(None);
        assert!(probe.update(pu_frame(1, &[6]), false).is_none());
        let (status, alerts) = probe.update(pu_frame(2, &[6]), false).unwrap();
        assert!(matches!(status, Status::Available));
        assert!(alerts.is_empty());
    }

    #[test]
    fn resolves_the_position_without_a_player_handle() {
        let frame = pu_frame(1, &[]);
        let reading = Reading::from_frame(frame);
        assert_eq!(reading.state, 3);
        assert_eq!(reading.position.label(), "Orison · Crusader · Stanton");
        assert_eq!(reading.shard, "pub_a");
        assert!(matches!(
            grpc_error(tonic::Status::unauthenticated("")),
            Status::Rejected
        ));
    }

    #[test]
    fn probe_only_flags_unauthenticated_telemetry_servers() {
        assert!(probe_status_requires_passphrase(Ok(Err(Status::Rejected))));
        assert!(!probe_status_requires_passphrase(Ok(Err(
            Status::Unreachable
        ))));
        assert!(!probe_status_requires_passphrase(Ok(Err(
            Status::Unavailable
        ))));
        assert!(!probe_status_requires_passphrase(Ok(Err(Status::Inactive))));
        assert!(!probe_status_requires_passphrase(Ok(Ok(()))));

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        assert!(!rt.block_on(probe_at(&format!("http://{addr}"))));
    }

    #[test]
    #[ignore = "requires a local Star Citizen session and a passphrase provided on stdin"]
    fn check_live_stream() {
        let mut key = String::new();
        std::io::stdin().read_line(&mut key).unwrap();
        assert!(!key.trim().is_empty());
        let rx = start(key.trim().to_owned(), true);
        match rx.recv_blocking() {
            Ok((Status::Live(_), _)) => (),
            Ok((Status::Inactive, _)) => panic!("No advancing frames"),
            Ok((Status::Rejected, _)) => panic!("Authentication rejected"),
            _ => panic!("Local telemetry unavailable"),
        }
    }
}
