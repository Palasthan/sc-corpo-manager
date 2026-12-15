use gpui_kit::{
    base::Disableable,
    component::button::{Button, ButtonVariants},
    prelude::FluentBuilder,
    *,
};
use jiff::Timestamp;

use crate::{
    Page, Shell,
    corporation::{local_date, owner_names, participation_summary},
    members::{active_member, presence_color},
    theme::{MUTED, card, heading},
};

impl Shell {
    pub(super) fn dashboard(&self, display_name: &str, cx: &mut Context<Self>) -> AnyElement {
        let Some(data) = self.corporation.as_ref().map(|data| data.read(cx)) else {
            return muted("Chargement du tableau de bord…").into_any_element();
        };
        let members = data
            .members
            .as_ref()
            .map(|snapshot| snapshot.rows.as_slice());
        let ships = data.ships.as_ref().map(|snapshot| snapshot.rows.as_slice());
        let operations = data
            .operations
            .as_ref()
            .map(|snapshot| snapshot.rows.as_slice());
        let participants = data
            .participants
            .as_ref()
            .map(|snapshot| snapshot.rows.as_slice());
        let now = Timestamp::now();
        let upcoming = operations.map(|operations| {
            operations
                .iter()
                .filter(|operation| operation.upcoming(now))
                .collect::<Vec<_>>()
        });
        let next = upcoming.as_ref().and_then(|ops| ops.first().copied());
        let next_start = next.and_then(|operation| operation.start_time());
        let mut member_label = "Membres".to_string();
        if let Some(members) = members {
            let active = members
                .iter()
                .filter(|member| active_member(member, now))
                .count();
            member_label = format!("Membres ({active} actifs)");
        }
        let owners = owner_names(members.unwrap_or_default());
        let pending = data.reading || data.saving;
        let error = data.error.clone();
        let fallback = if pending {
            "Chargement…"
        } else if error.is_some() {
            "Données indisponibles."
        } else {
            "Aucune opération planifiée."
        };
        let open_planning =
            move |this: &mut Shell, window: &mut Window, cx: &mut Context<Shell>| {
                this.navigate(Page::Planning, window, cx);
                if let (Some(start), Some(planning)) = (next_start, &this.planning) {
                    planning.update(cx, |planning, cx| planning.show_week_of(start, cx));
                }
            };
        let statistics = [
            (
                member_label,
                members.map(<[_]>::len),
                Page::Members,
                0x71e0c2,
            ),
            (
                "Vaisseaux".into(),
                ships.map(<[_]>::len),
                Page::Fleet,
                0x83baff,
            ),
            (
                "Opérations à venir".into(),
                upcoming.as_ref().map(Vec::len),
                Page::Planning,
                0xc0a5ff,
            ),
        ];
        div()
            .id("dashboard-scroll")
            .flex()
            .flex_col()
            .gap_3()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(heading(format!("Bonjour, {display_name}")).text_size(px(19.)))
                    .child(
                        Button::new("dashboard-refresh")
                            .ghost()
                            .label(if pending {
                                "Actualisation…"
                            } else {
                                "Actualiser"
                            })
                            .disabled(pending)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(data) = &this.corporation {
                                    data.update(cx, |data, cx| data.load(true, cx));
                                }
                            })),
                    ),
            )
            .when_some(error, |dashboard, message| {
                dashboard.child(data_error("dashboard-error", message))
            })
            .child(
                div()
                    .flex()
                    .gap_3()
                    .children(statistics.map(|(label, count, page, tint)| {
                        card()
                            .flex_1()
                            .gap_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(muted(label))
                                    .child(
                                        Button::new(("dashboard-stat", page as usize))
                                            .ghost()
                                            .label("↗")
                                            .accessibility_label(format!("Ouvrir {}", page.title()))
                                            .tooltip(page.title())
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                if page == Page::Planning {
                                                    open_planning(this, window, cx);
                                                } else {
                                                    this.navigate(page, window, cx);
                                                }
                                            })),
                                    ),
                            )
                            .child(
                                heading(
                                    count.map_or_else(|| "—".to_owned(), |value| value.to_string()),
                                )
                                .text_color(rgb(tint))
                                .text_size(px(30.)),
                            )
                    })),
            )
            .child(
                card()
                    .child(section_header(
                        "Prochaine opération",
                        "Ouvrir le planning",
                        cx,
                        open_planning,
                    ))
                    .child(if let Some(operation) = next {
                        let start = operation
                            .start_time()
                            .map(|time| local_date(time, true))
                            .unwrap_or_default();
                        let location = operation
                            .location
                            .as_deref()
                            .filter(|location| !location.is_empty())
                            .unwrap_or("Lieu à définir");
                        let count = participation_summary(
                            participants
                                .unwrap_or_default()
                                .iter()
                                .filter(|p| p.operation_id == operation.id),
                        );
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .font_weight(FontWeight::BOLD)
                                    .child(operation.title.clone()),
                            )
                            .child(muted(format!("{start} — {location}")))
                            .child(muted(count))
                    } else {
                        muted(fallback)
                    }),
            )
            .child(
                div()
                    .flex()
                    .gap_3()
                    .child(
                        card()
                            .flex_1()
                            .min_w_0()
                            .child(section_header(
                                "Membres récents",
                                "Voir tout",
                                cx,
                                |this, window, cx| {
                                    this.navigate(Page::Members, window, cx);
                                },
                            ))
                            .children(members.unwrap_or_default().iter().take(5).map(|member| {
                                summary_line(
                                    member.display_name.clone(),
                                    format!("@{} · {}", member.handle, member.rank),
                                    Some(presence_color(&member.presence_at, now)),
                                )
                            }))
                            .when(members.is_none_or(<[_]>::is_empty), |list| {
                                list.child(muted(if pending {
                                    "Chargement des membres…"
                                } else if members.is_some() {
                                    "Aucun membre."
                                } else {
                                    "Données indisponibles."
                                }))
                            }),
                    )
                    .child(
                        card()
                            .flex_1()
                            .min_w_0()
                            .child(section_header(
                                "Flotte",
                                "Voir tout",
                                cx,
                                |this, window, cx| {
                                    this.navigate(Page::Fleet, window, cx);
                                },
                            ))
                            .children(ships.unwrap_or_default().iter().take(5).map(|ship| {
                                let owner = ship
                                    .owner_id
                                    .as_deref()
                                    .and_then(|id| owners.get(id))
                                    .copied()
                                    .unwrap_or("?");
                                summary_line(ship.model.clone(), owner.to_owned(), None)
                            }))
                            .when(ships.is_none_or(<[_]>::is_empty), |list| {
                                list.child(muted(if pending {
                                    "Chargement de la flotte…"
                                } else if ships.is_some() {
                                    "Aucun vaisseau enregistré."
                                } else {
                                    "Données indisponibles."
                                }))
                            }),
                    ),
            )
            .into_any_element()
    }
}

fn section_header(
    title: &'static str,
    label: &'static str,
    cx: &Context<Shell>,
    on_click: impl Fn(&mut Shell, &mut Window, &mut Context<Shell>) + 'static,
) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(heading(title).text_size(px(17.)))
        .child(
            Button::new(title)
                .ghost()
                .label(label)
                .accessibility_label(format!("{label} — {title}"))
                .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx))),
        )
}

fn summary_line(label: String, detail: String, status: Option<u32>) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .min_w_0()
                .gap_2()
                .when_some(status, |line, color| {
                    line.child(
                        div()
                            .size(px(8.0))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(rgb(color)),
                    )
                })
                .child(div().min_w_0().truncate().child(label)),
        )
        .child(muted(detail).min_w_0().truncate())
}

pub(super) fn muted(label: impl Into<SharedString>) -> Div {
    div().text_color(rgb(MUTED)).child(label.into())
}

pub(super) fn data_error(id: &'static str, message: String) -> impl IntoElement {
    div()
        .id(id)
        .role(Role::Alert)
        .aria_label(message.clone())
        .text_color(rgb(0xff5d6c))
        .child(message)
}
