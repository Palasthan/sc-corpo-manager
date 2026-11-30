use std::{
    collections::{BTreeMap, VecDeque},
    sync::Mutex,
    time::Duration,
};

use gpui_kit::*;
use serde::Deserialize;

use crate::{
    dashboard::muted,
    theme::{BORDER, HEADING, card, heading},
};

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerMetrics {
    script_ms: u64,
    sheet_read_ms: u64,
    lock_wait_ms: u64,
    rows_read: usize,
}

#[derive(Clone)]
enum Event {
    Request {
        label: String,
        duration: Duration,
        ok: bool,
        server: Option<ServerMetrics>,
    },
    Load {
        page: &'static str,
        duration: Duration,
    },
    Cache,
}

#[derive(Default)]
pub struct Diagnostics(Mutex<VecDeque<Event>>);

impl Diagnostics {
    fn push(&self, event: Event) {
        let mut events = self.0.lock().unwrap_or_else(|error| error.into_inner());
        if events.len() == 150 {
            events.pop_front();
        }
        events.push_back(event);
    }

    pub fn request(
        &self,
        label: String,
        duration: Duration,
        ok: bool,
        server: Option<ServerMetrics>,
    ) {
        self.push(Event::Request {
            label,
            duration,
            ok,
            server,
        });
    }

    pub fn load(&self, page: &'static str, duration: Duration) {
        self.push(Event::Load { page, duration });
    }

    pub fn cache_hit(&self) {
        self.push(Event::Cache);
    }

    pub fn reset(&self) {
        self.0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clear();
    }

    pub fn render(&self, reset: impl IntoElement) -> Div {
        let events = self
            .0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        let mut requests = BTreeMap::<String, Vec<(u64, Option<ServerMetrics>)>>::new();
        let mut loads = BTreeMap::<_, Vec<u64>>::new();
        let (mut count, mut errors, mut hits) = (0, 0, 0);
        for event in events {
            match event {
                Event::Request {
                    label,
                    duration,
                    ok,
                    server,
                } => {
                    count += 1;
                    errors += usize::from(!ok);
                    requests
                        .entry(label)
                        .or_default()
                        .push((duration.as_millis() as u64, server));
                }
                Event::Load { page, duration } => loads
                    .entry(page)
                    .or_default()
                    .push(duration.as_millis() as u64),
                Event::Cache => hits += 1,
            }
        }
        let mut panel = card()
            .child(div().flex().justify_between().items_center().child(heading("Performances du classeur")).child(reset))
            .child(muted(format!("{count} appels Apps Script · {errors} échecs · {hits} lectures servies par le cache")));
        if !requests.is_empty() {
            panel = panel
                .child(
                    row()
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(HEADING))
                        .children(
                            [
                                "Action", "Appels", "HTTP", "Script", "Lecture", "Verrou", "Lignes",
                            ]
                            .map(cell),
                        ),
                )
                .children(requests.into_iter().map(|(label, rows)| {
                    let server = rows
                        .iter()
                        .filter_map(|(_, server)| server.as_ref())
                        .collect::<Vec<_>>();
                    row().children(
                        [
                            label,
                            rows.len().to_string(),
                            median(rows.iter().map(|(ms, _)| *ms)),
                            median(server.iter().map(|timing| timing.script_ms)),
                            median(server.iter().map(|timing| timing.sheet_read_ms)),
                            median(server.iter().map(|timing| timing.lock_wait_ms)),
                            server
                                .last()
                                .map_or("—".into(), |timing| timing.rows_read.to_string()),
                        ]
                        .map(cell),
                    )
                }));
        }
        panel.children(loads.into_iter().map(|(page, sample)| {
            div()
                .flex()
                .justify_between()
                .child(page)
                .child(muted(format!(
                    "{} · {} chargement(s)",
                    median(sample.iter().copied()),
                    sample.len()
                )))
        }))
    }
}

fn row() -> Div {
    div()
        .flex()
        .gap_2()
        .py_1()
        .border_b_1()
        .border_color(rgba(BORDER))
}

fn cell(label: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .flex_basis(px(0.0))
        .flex_grow(1.0)
        .child(label.into())
}

fn median(values: impl Iterator<Item = u64>) -> String {
    let mut sample: Vec<_> = values.collect();
    if sample.is_empty() {
        return "—".into();
    }
    sample.sort_unstable();
    let low = sample[(sample.len() - 1) / 2];
    let high = sample[sample.len() / 2];
    format!("{} ms", low + (high - low).div_ceil(2))
}
