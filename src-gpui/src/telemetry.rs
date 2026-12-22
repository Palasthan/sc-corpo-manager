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

impl Frame {
    fn in_pu(&self) -> bool {
        self.game
            .as_ref()
            .is_some_and(|g| g.state == 3 && g.game_mode == "SC_Default")
    }

    fn alerts(&self) -> Vec<Alert> {
        const ACTOR_DEAD: i32 = 2;
        const ACTOR_DOWNED: i32 = 6;
        let Some(events) = self.events.as_ref().filter(|_| self.in_pu()) else {
            return Vec::new();
        };
        // These events refer to the local player, even if the actor has already
        // disappeared from the death frame. The signed-in account supplies identity.
        events
            .events
            .iter()
            .filter_map(|event| {
                let kind = match event.kind {
                    ACTOR_DEAD => PlayerAlert::Death,
                    ACTOR_DOWNED => PlayerAlert::Incapacitation,
                    _ => return None,
                };
                Some(Alert {
                    kind,
                    time: jiff::Timestamp::now(),
                })
            })
            .collect()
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
    #[prost(message, optional, tag = "2")]
    state: Option<ActorState>,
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
    fn from_frame(frame: Frame) -> Self {
        let game = frame.game.unwrap_or_default();
        let mut reading = Self {
            state: game.state,
            ..Default::default()
        };
        if game.state == 3
            && let Some(actor) = frame.actor.and_then(|a| a.state)
        {
            reading.shard = game.debug.map(|d| d.shard).unwrap_or_default();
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
    first_alerts: Vec<Alert>,
    reading: Option<Reading>,
    deadline: Instant,
}

impl Progress {
    fn new(previous_sequence: Option<u64>) -> Self {
        Self {
            sequence: previous_sequence,
            first_alerts: Vec::new(),
            reading: None,
            deadline: Instant::now() + STALL,
        }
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
            self.first_alerts = if watch { frame.alerts() } else { Vec::new() };
            return None;
        }
        self.deadline = Instant::now() + STALL;
        if !watch {
            return Some((Status::Available, vec![]));
        }

        let alerts = if self.first_alerts.is_empty() {
            frame.alerts()
        } else {
            let mut alerts = std::mem::take(&mut self.first_alerts);
            alerts.extend(frame.alerts());
            alerts
        };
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
    previous_sequence: &mut Option<u64>,
) -> Result<(), Status> {
    let mut stream = timeout(STALL, connect(key))
        .await
        .map_err(|_| Status::Inactive)??;
    let mut progress = Progress::new(*previous_sequence);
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
        // Only carry confirmed sequences across retries. A replay of the last
        // frame cannot trigger a second alert, even after the 10s retry delay.
        if progress.reading.is_some() {
            *previous_sequence = progress.sequence;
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
            let mut previous_sequence = None;
            while let Err(status) = receive(&key, watch, &tx, &mut previous_sequence).await {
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
        assert_eq!(frame.alerts()[0].kind, PlayerAlert::Death);
        frame.events.as_mut().unwrap().events =
            [1, 6, 2, 5].map(|kind| GameEvent { kind }).to_vec();
        let decoded = Frame::decode(frame.encode_to_vec().as_slice()).unwrap();
        let alerts = decoded.alerts();
        assert_eq!(
            alerts.iter().map(|a| a.kind).collect::<Vec<_>>(),
            [PlayerAlert::Incapacitation, PlayerAlert::Death]
        );
        frame.game.as_mut().unwrap().game_mode = "EA_Duel".into();
        assert!(frame.alerts().is_empty());
        frame.game.as_mut().unwrap().game_mode = "SC_Default".into();
        frame.game.as_mut().unwrap().state = 1;
        assert!(frame.alerts().is_empty());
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

    // Exercise the same decode and update path in the desktop delivery test.
    pub(crate) fn stationary_player_updates() -> impl Iterator<Item = Update> {
        let mut progress = Progress::new(None);
        [
            pu_frame(1, &[]),
            pu_frame(2, &[]),
            pu_frame(3, &[6]),
            pu_frame(3, &[6]),
            pu_frame(4, &[]),
            pu_frame(5, &[2]),
        ]
        .into_iter()
        .filter_map(move |frame| progress.update(frame, true))
    }

    #[test]
    fn non_medical_event_at_the_same_place_does_not_refresh_presence() {
        let mut progress = Progress::new(Some(99));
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
        for baseline in [None, Some(99)] {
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
        let mut progress = Progress::new(Some(100));
        let downed = pu_frame(101, &[6]);
        let (_, alerts) = progress.update(downed.clone(), true).unwrap();
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].kind, PlayerAlert::Incapacitation);
        let mut retry = Progress::new(progress.sequence);
        assert!(retry.update(downed, true).is_none());
        let (status, alerts) = retry.update(pu_frame(102, &[]), true).unwrap();
        assert!(matches!(status, Status::Live(_)));
        assert!(alerts.is_empty());
    }

    #[test]
    fn first_frame_alerts_survive_start_and_sequence_reset_only_while_watching() {
        for baseline in [None, Some(100)] {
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
