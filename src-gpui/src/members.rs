use gpui_kit::{
    base::Disableable,
    component::{
        button::{Button, ButtonVariants},
        input::Input,
        tooltip::Tooltip,
    },
    prelude::FluentBuilder,
    *,
};

use crate::table_sort::{self, Key, Table};
use crate::{
    Shell,
    backend::Member,
    dashboard::{data_error, muted},
    theme::{BORDER, HEADING, card},
};

use corpo_core::presence::format_shard;
use jiff::{Timestamp, tz::TimeZone};
use std::collections::BTreeMap;

const GREEN: u32 = 0x3ddc97;

fn age(time: Timestamp, now: Timestamp) -> i64 {
    (now - time).as_secs().max(0)
}

pub(super) fn presence_color(value: &str, now: Timestamp) -> u32 {
    match value.parse().ok().map(|t| age(t, now)) {
        None => 0x6b7fa3,
        Some(0..7200) => GREEN,
        Some(7200..14400) => 0xffb020,
        Some(_) => 0xef5350,
    }
}

pub(super) fn active_member(member: &Member, now: Timestamp) -> bool {
    presence_color(&member.presence_at, now) == GREEN
}

fn since(value: &str, now: Timestamp) -> String {
    let Ok(time) = value.parse::<Timestamp>() else {
        return "—".into();
    };
    match age(time, now) {
        0..60 => "À l’instant".into(),
        s @ 60..3600 => format!("Il y a {} min", s / 60),
        s @ 3600..86400 => format!("Il y a {} h", s / 3600),
        _ => time
            .to_zoned_datetime(TimeZone::system())
            .strftime("%d/%m · %H:%M")
            .to_string(),
    }
}

fn preview_telemetry(
    member: &Member,
    reading: &crate::telemetry::Reading,
    log_shard: &str,
    now: Timestamp,
) -> Option<Member> {
    let shard = reading.shard_or(log_shard);
    let shard_changed = !shard.is_empty() && shard != member.shard;
    // Keep the server timestamp once the local position has been acknowledged.
    if reading.position.is_empty()
        || (member.telemetry && !shard_changed && member.position == reading.position)
    {
        return None;
    }
    let mut row = member.clone();
    row.position.clone_from(&reading.position);
    row.location = reading.position.label();
    row.telemetry = true;
    if shard_changed {
        shard.clone_into(&mut row.shard);
    }
    row.presence_at = now.to_string();
    Some(row)
}

impl Shell {
    pub(super) fn members(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(corporation) = self.corporation.as_ref() else {
            return muted("Chargement des membres…").into_any_element();
        };
        let data = corporation.read(cx);
        let now = Timestamp::now();
        let query = self.members_search.read(cx).value().to_lowercase();
        let members = data
            .members
            .as_ref()
            .map(|snapshot| snapshot.rows.as_slice());
        // Show the current reading immediately while the shared update is in flight.
        let account = self.account.read(cx);
        let shared = members.unwrap_or_default();
        let local = account.local_telemetry().and_then(|reading| {
            let id = &account.member()?.id;
            let log_shard = self
                .live_blueprints
                .as_ref()
                .map_or("", |live| live.read(cx).log_shard());
            preview_telemetry(
                shared.iter().find(|m| &m.id == id)?,
                reading,
                log_shard,
                now,
            )
        });
        let rows: Vec<_> = shared
            .iter()
            .map(|row| local.as_ref().filter(|own| own.id == row.id).unwrap_or(row))
            .collect();
        let mut groups = BTreeMap::new();
        let mut active = 0;
        for member in rows.iter().filter(|m| active_member(m, now)) {
            active += 1;
            if !member.shard.is_empty() {
                *groups.entry(member.shard.as_str()).or_insert(0usize) += 1;
            }
        }
        let mut summary = format!("{} pilotes · {active} actifs", rows.len());
        if let Some((shard, count)) = groups
            .iter()
            .max_by_key(|(_, count)| **count)
            .filter(|(_, count)| **count >= 2)
        {
            summary.push_str(&format!(" · {count} sur {}", format_shard(shard)));
        }
        let mut filtered = rows
            .into_iter()
            .filter(|member| {
                query.is_empty()
                    || member.display_name.to_lowercase().contains(&query)
                    || member.handle.to_lowercase().contains(&query)
                    || member.shard.to_lowercase().contains(&query)
                    || format_shard(&member.shard).to_lowercase().contains(&query)
                    || member.location.to_lowercase().contains(&query)
            })
            .collect::<Vec<_>>();
        table_sort::sort(
            cx,
            Table::Members,
            &mut filtered,
            |member, column| match column {
                0 => Key::text(member.display_name.as_str()),
                1 => Key::text(format_shard(&member.shard)),
                2 => Key::text(member.location.as_str()),
                3 => Key::time(member.presence_at.parse().ok()),
                _ => unreachable!(),
            },
        );
        let pending = data.reading || data.saving;
        let empty_message = if data.reading {
            "Chargement des membres…"
        } else if data.error.is_some() {
            "Données indisponibles."
        } else {
            "Aucun membre trouvé."
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(muted(summary))
                    .child(
                        Button::new("members-refresh")
                            .ghost()
                            .label("Actualiser")
                            .disabled(pending)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(data) = &this.corporation {
                                    data.update(cx, |data, cx| data.load(true, cx));
                                }
                            })),
                    ),
            )
            .children(
                data.error
                    .iter()
                    .map(|message| data_error("members-error", message.clone())),
            )
            .child(
                Input::new(&self.members_search)
                    .w_full()
                    .accessibility_id("members.search"),
            )
            .child(
                card()
                    .p_0()
                    .gap_0()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(
                        row()
                            .bg(rgb(crate::theme::TABLE_HEAD))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(HEADING))
                            .child(telemetry_cell())
                            .child(name_cell(table_sort::header(
                                cx,
                                Table::Members,
                                0,
                                "Membre",
                            )))
                            .child(shard_cell().child(table_sort::header(
                                cx,
                                Table::Members,
                                1,
                                "Shard",
                            )))
                            .child(name_cell(table_sort::header(
                                cx,
                                Table::Members,
                                2,
                                "Position",
                            )))
                            .child(date_cell().child(table_sort::header(
                                cx,
                                Table::Members,
                                3,
                                "Depuis",
                            ))),
                    )
                    .child(
                        div()
                            .id("member-rows")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .when(filtered.is_empty(), |list| {
                                list.child(muted(empty_message).p_4())
                            })
                            .children(filtered.into_iter().map(|member| {
                                member_row(
                                    member,
                                    now,
                                    member.telemetry.then(|| account.accent().color()),
                                    groups
                                        .get(member.shard.as_str())
                                        .copied()
                                        .unwrap_or_default()
                                        >= 2,
                                )
                            })),
                    ),
            )
            .into_any_element()
    }
}

fn telemetry_cell() -> Div {
    div().size(px(16.0)).flex_shrink_0()
}

fn member_row(member: &Member, now: Timestamp, telemetry: Option<u32>, shared: bool) -> Div {
    let dot = presence_color(&member.presence_at, now);
    let date = since(&member.presence_at, now);
    row()
        .hover(|row| row.bg(rgba(0xffffff09)))
        .child(telemetry_cell().when_some(telemetry, |cell, accent| {
            cell.child(
                div()
                    .id(SharedString::from(format!("telemetry-{}", member.id)))
                    .aria_label("Position issue de la télémétrie")
                    .tooltip(|window, cx| {
                        Tooltip::new("Position issue de la télémétrie").build(window, cx)
                    })
                    .child(
                        svg()
                            .path(crate::navigation::MONITOR_ACTIVITY)
                            .size(px(16.0))
                            .text_color(rgb(accent)),
                    ),
            )
        }))
        .child(
            name_cell("")
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .size(px(8.0))
                        .flex_shrink_0()
                        .rounded_full()
                        .bg(rgb(dot)),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .child(member.display_name.clone()),
                ),
        )
        .child(
            shard_cell()
                .font_family("Consolas")
                .truncate()
                .when(shared && dot == GREEN, |cell| {
                    cell.text_color(rgb(GREEN))
                        .bg(rgba(0x3ddc9718))
                        .rounded_sm()
                })
                .child(format_shard(&member.shard)),
        )
        .child(name_cell(
            if member.location.trim().bytes().all(|b| b.is_ascii_digit()) {
                "—".to_string()
            } else {
                member.location.clone()
            },
        ))
        .child(date_cell().child(muted(date)))
}

fn row() -> Div {
    div()
        .flex()
        .w_full()
        .h(px(42.0))
        .items_center()
        .gap_2()
        .pl_2()
        .pr_4()
        .border_b_1()
        .border_color(rgba(BORDER))
}

fn name_cell(content: impl IntoElement) -> Div {
    div().flex_1().min_w_0().truncate().child(content)
}

fn shard_cell() -> Div {
    div().w(px(120.0)).flex_shrink_0()
}
fn date_cell() -> Div {
    div().w(px(130.0)).flex_shrink_0()
}

#[cfg(test)]
mod presence_tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn stationary_telemetry_keeps_the_shared_timestamp() {
        let now = "2026-12-13T12:00:00Z".parse().unwrap();
        let member: Member = serde_json::from_value(serde_json::json!({
            "id":"1","handle":"Ada","display_name":"Ada","shard":"a",
            "telemetry":true,"location_name":"Orison","presence_at":"2026-12-13T11:48:00Z"
        }))
        .unwrap();
        let mut reading = crate::telemetry::Reading {
            state: 3,
            position: member.position.clone(),
            ..Default::default()
        };
        assert!(preview_telemetry(&member, &reading, "", now).is_none());
        assert_eq!(
            preview_telemetry(&member, &reading, "b", now)
                .unwrap()
                .shard,
            "b"
        );
        reading.shard = "a".into();
        assert!(preview_telemetry(&member, &reading, "b", now).is_none());
        reading.shard = "b".into();
        let preview = preview_telemetry(&member, &reading, "c", now).unwrap();
        assert_eq!(preview.shard, "b");
        assert_eq!(preview.presence_at, now.to_string());
        reading.shard.clear();
        reading.position.location_name = "Daymar".into();
        let preview = preview_telemetry(&member, &reading, "", now).unwrap();
        assert_eq!(preview.location, "Daymar");
        assert_eq!(preview.shard, "a");
    }

    #[::core::prelude::v1::test]
    fn exact_presence_thresholds_and_durations() {
        let now = "2026-12-13T12:00:00Z".parse().unwrap();
        for (value, color, description) in [
            ("", 0x6b7fa3, "—"),
            ("invalid", 0x6b7fa3, "—"),
            ("2026-12-13T11:59:59Z", GREEN, "À l’instant"),
            ("2026-12-13T11:48:00Z", GREEN, "Il y a 12 min"),
            ("2026-12-13T10:00:01Z", GREEN, "Il y a 1 h"),
            ("2026-12-13T10:00:00Z", 0xffb020, "Il y a 2 h"),
            ("2026-12-13T08:00:01Z", 0xffb020, "Il y a 3 h"),
            ("2026-12-13T08:00:00Z", 0xef5350, "Il y a 4 h"),
        ] {
            assert_eq!(presence_color(value, now), color);
            assert_eq!(since(value, now), description);
        }
        assert!(since("2026-12-10T12:00:00Z", now).contains(" · "));
    }
}
