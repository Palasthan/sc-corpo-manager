use std::{
    collections::{BTreeMap, VecDeque},
    sync::Mutex,
    time::Duration,
};

use gpui_kit::*;
use serde::Deserialize;

use crate::{
    connection::Connection,
    dashboard::muted,
    table_sort::{self, Key, Table},
    theme::{BORDER, HEADING, card, heading},
};

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerMetrics {
    #[serde(alias = "scriptMs")]
    server_ms: u64,
    #[serde(alias = "sheetReadMs")]
    db_ms: u64,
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

    pub fn render(&self, reset: impl IntoElement, cx: &Context<Connection>) -> Div {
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
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(heading("Performances du serveur"))
                    .child(reset),
            )
            .child(muted(format!(
                "{count} appels API · {errors} échecs · {hits} lectures servies par le cache"
            )));
        if !requests.is_empty() {
            let mut rows: Vec<_> = requests
                .into_iter()
                .map(|(label, requests)| {
                    let server: Vec<_> = requests
                        .iter()
                        .filter_map(|(_, server)| server.as_ref())
                        .collect();
                    let metrics = [
                        Some(requests.len() as u64),
                        median(requests.iter().map(|(ms, _)| *ms)),
                        median(server.iter().map(|timing| timing.server_ms)),
                        median(server.iter().map(|timing| timing.db_ms)),
                        server.last().map(|timing| timing.rows_read as u64),
                    ];
                    (label, metrics)
                })
                .collect();
            table_sort::sort(
                cx,
                Table::Diagnostics,
                &mut rows,
                |(label, metrics), column| {
                    if column == 0 {
                        Key::text(label.clone())
                    } else {
                        metrics[column - 1].map_or(Key::Missing, Key::integer)
                    }
                },
            );
            panel = panel
                .child(
                    row()
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(HEADING))
                        .children(
                            ["Route", "Appels", "HTTP", "Serveur", "SQLite", "Lignes"]
                                .into_iter()
                                .enumerate()
                                .map(|(column, label)| {
                                    cell(table_sort::header(cx, Table::Diagnostics, column, label))
                                }),
                        ),
                )
                .children(rows.into_iter().map(|(label, metrics)| {
                    row()
                        .child(cell(label))
                        .children(metrics.into_iter().enumerate().map(|(index, value)| {
                            let label = if (1..=3).contains(&index) {
                                duration_label(value)
                            } else {
                                value.map_or_else(|| "—".into(), |number| number.to_string())
                            };
                            cell(label)
                        }))
                }));
        }
        panel.children(loads.into_iter().map(|(page, sample)| {
            div()
                .flex()
                .justify_between()
                .child(page)
                .child(muted(format!(
                    "{} · {} chargement(s)",
                    duration_label(median(sample.iter().copied())),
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

fn cell(content: impl IntoElement) -> Div {
    div()
        .min_w_0()
        .flex_basis(px(0.0))
        .flex_grow(1.0)
        .child(content)
}

fn duration_label(value: Option<u64>) -> String {
    value.map_or_else(|| "—".into(), |ms| format!("{ms} ms"))
}

fn median(values: impl Iterator<Item = u64>) -> Option<u64> {
    let mut sample: Vec<_> = values.collect();
    if sample.is_empty() {
        return None;
    }
    sample.sort_unstable();
    let low = sample[(sample.len() - 1) / 2];
    let high = sample[sample.len() / 2];
    Some(low + (high - low).div_ceil(2))
}
