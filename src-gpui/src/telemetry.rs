//! Read-only Star Citizen 5.0 TelemetryStream. Decode only the fields needed for presence.
use std::time::Duration;

use corpo_core::presence::Position;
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
    #[prost(message, optional, tag = "6")]
    actor: Option<Actor>,
    #[prost(message, optional, tag = "9")]
    game: Option<Game>,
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
    #[prost(string, tag = "9")]
    player: String,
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
    pub player: String,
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
            reading.player = actor.player;
            reading.shard = game.debug.map(|d| d.shard).unwrap_or_default();
            if let Some(location) = actor.location {
                // Outermost first. Keep intermediate levels together for deeper hierarchies.
                let places = location.hierarchy;
                if let Some((system, rest)) = places.split_first() {
                    reading.position.system_name.clone_from(&system.name);
                    if let Some((leaf, parents)) = rest.split_last() {
                        reading.position.location_name.clone_from(&leaf.name);
                        reading.position.parent_name = parents
                            .iter()
                            .rev()
                            .map(|p| p.name.as_str())
                            .filter(|s| !s.is_empty())
                            .collect::<Vec<_>>()
                            .join(" · ");
                    }
                }
            }
        }
        reading
    }

    pub fn matches(&self, handle: &str) -> bool {
        self.state == 3 && !self.player.is_empty() && self.player.eq_ignore_ascii_case(handle)
    }
}

fn grpc_error(status: tonic::Status) -> Status {
    match status.code() {
        Code::Unauthenticated | Code::PermissionDenied => Status::Rejected,
        Code::DeadlineExceeded => Status::Inactive,
        _ => Status::Unavailable,
    }
}

async fn connect(key: &str) -> Result<tonic::Streaming<Frame>, Status> {
    let channel = Endpoint::from_static(ADDRESS)
        .connect_timeout(Duration::from_secs(2))
        .connect()
        .await
        .map_err(|_| Status::Unreachable)?;
    let mut client = Grpc::new(channel).max_decoding_message_size(1024 * 1024);
    client.ready().await.map_err(|_| Status::Unavailable)?;
    let mut request = Request::new(Empty {});
    let mut auth = format!("Bearer {key}")
        .parse::<tonic::metadata::AsciiMetadataValue>()
        .map_err(|_| Status::Rejected)?;
    auth.set_sensitive(true);
    request.metadata_mut().insert("authorization", auth);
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

// A listening socket and even a successful RPC do not imply that frames are flowing.
#[derive(Default)]
struct Progress {
    last: Option<u64>,
}

impl Progress {
    fn advanced(&mut self, frame: &Frame) -> bool {
        let Some(header) = &frame.header else {
            return false;
        };
        if frame.game.is_none() {
            return false;
        }
        self.last
            .replace(header.sequence)
            .is_some_and(|last| header.sequence > last)
    }
}

async fn receive(key: &str, watch: bool, tx: &async_channel::Sender<Status>) -> Result<(), Status> {
    let mut stream = timeout(STALL, connect(key))
        .await
        .map_err(|_| Status::Inactive)??;
    let mut progress = Progress::default();
    let mut deadline = Instant::now() + STALL;
    let mut last = None;
    while !tx.is_closed() {
        let frame = timeout_at(deadline, stream.message())
            .await
            .map_err(|_| Status::Inactive)?
            .map_err(grpc_error)?
            .ok_or(Status::Inactive)?;
        if !progress.advanced(&frame) {
            if Instant::now() >= deadline {
                return Err(Status::Inactive);
            }
            continue;
        }
        deadline = Instant::now() + STALL;
        if !watch {
            let _ = tx.send(Status::Available).await;
            break;
        }
        let reading = Reading::from_frame(frame);
        if last.as_ref() != Some(&reading) {
            last = Some(reading.clone());
            if tx.send(Status::Live(reading)).await.is_err() {
                break;
            }
        }
    }
    Ok(())
}

pub(crate) fn start(key: String, watch: bool) -> async_channel::Receiver<Status> {
    let (tx, rx) = async_channel::bounded(2);
    std::thread::spawn(move || {
        let result = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| Status::Unavailable)
            .and_then(|rt| rt.block_on(receive(&key, watch, &tx)));
        if let Err(status) = result {
            let _ = tx.send_blocking(status);
        }
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_advancing_frames_even_in_menus() {
        let mut progress = Progress::default();
        let mut frame = Frame::default();
        assert!(!progress.advanced(&frame));
        frame.game = Some(Game {
            state: 1,
            ..Default::default()
        });
        frame.header = Some(Header { sequence: 12 });
        assert!(!progress.advanced(&frame));
        assert!(!progress.advanced(&frame));
        frame.header = Some(Header { sequence: 13 });
        assert!(progress.advanced(&frame));
        assert!(!Reading::from_frame(frame).matches("Ada"));
    }

    #[test]
    fn uses_display_names_only_for_the_local_player() {
        let frame = Frame {
            actor: Some(Actor {
                state: Some(ActorState {
                    player: "Ada".into(),
                    location: Some(Location {
                        hierarchy: ["Stanton", "Crusader", "Orison"]
                            .map(|s| Place { name: s.into() })
                            .to_vec(),
                    }),
                }),
            }),
            game: Some(Game {
                state: 3,
                debug: Some(GameDebug {
                    shard: "pub_a".into(),
                }),
            }),
            ..Default::default()
        };
        let reading = Reading::from_frame(frame);
        assert!(reading.matches("ada"));
        assert!(!reading.matches("Lin"));
        assert_eq!(reading.position.label(), "Orison · Crusader · Stanton");
        assert_eq!(reading.shard, "pub_a");
        assert!(matches!(
            grpc_error(tonic::Status::unauthenticated("")),
            Status::Rejected
        ));
    }

    #[test]
    #[ignore = "requires a local Star Citizen session and a passphrase provided on stdin"]
    fn check_live_stream() {
        let mut key = String::new();
        std::io::stdin().read_line(&mut key).unwrap();
        assert!(!key.trim().is_empty());
        let rx = start(key.trim().to_owned(), true);
        match rx.recv_blocking() {
            Ok(Status::Live(_)) => (),
            Ok(Status::Inactive) => panic!("No advancing frames"),
            Ok(Status::Rejected) => panic!("Authentication rejected"),
            _ => panic!("Local telemetry unavailable"),
        }
    }
}
