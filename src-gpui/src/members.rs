use gpui_kit::{
    base::Disableable,
    component::{
        button::{Button, ButtonVariants},
        input::Input,
        menu::{DropdownMenu, PopupMenuItem},
    },
    prelude::FluentBuilder,
    *,
};

use crate::table_sort::{self, Key, Table};
use crate::{
    Shell,
    backend::{Member, MemberStatus},
    corporation::{local_date, parse_time},
    dashboard::{data_error, muted},
    theme::{BORDER, HEADING, card},
};

impl Shell {
    pub(super) fn members(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(corporation) = self.corporation.as_ref() else {
            return muted("Chargement des membres…").into_any_element();
        };
        let data = corporation.read(cx);
        let me = self
            .account
            .read(cx)
            .member()
            .map(|member| member.id.as_str());
        let query = self.members_search.read(cx).value().to_lowercase();
        let members = data
            .members
            .as_ref()
            .map(|snapshot| snapshot.rows.as_slice());
        let mut filtered = members
            .unwrap_or_default()
            .iter()
            .filter(|member| {
                query.is_empty()
                    || member.display_name.to_lowercase().contains(&query)
                    || member.handle.to_lowercase().contains(&query)
            })
            .collect::<Vec<_>>();
        table_sort::sort(
            cx,
            Table::Members,
            &mut filtered,
            |member, column| match column {
                0 => Key::text(member.display_name.as_str()),
                1 => Key::text(member.handle.as_str()),
                2 => Key::text(member.rank.as_str()),
                3 => Key::text(member.status.label()),
                4 => Key::time(parse_time(&member.joined_at)),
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
                    .child(muted(match members {
                        Some(rows) => format!("{} pilote(s) dans la corporation.", rows.len()),
                        None => "Annuaire de la corporation".into(),
                    }))
                    .when(data.error.is_some(), |header| {
                        header.child(
                            Button::new("members-retry")
                                .ghost()
                                .label("Réessayer")
                                .disabled(pending)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(data) = &this.corporation {
                                        data.update(cx, |data, cx| data.load(true, cx));
                                    }
                                })),
                        )
                    }),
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
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(HEADING))
                            .child(name_cell(table_sort::header(
                                cx,
                                Table::Members,
                                0,
                                "Membre",
                            )))
                            .child(name_cell(table_sort::header(
                                cx,
                                Table::Members,
                                1,
                                "Handle RSI",
                            )))
                            .child(rank_cell(table_sort::header(
                                cx,
                                Table::Members,
                                2,
                                "Grade",
                            )))
                            .child(status_cell().child(table_sort::header(
                                cx,
                                Table::Members,
                                3,
                                "Statut",
                            )))
                            .child(date_cell().child(table_sort::header(
                                cx,
                                Table::Members,
                                4,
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
                                    me == Some(member.id.as_str()),
                                    pending,
                                    corporation,
                                )
                            })),
                    ),
            )
            .into_any_element()
    }
}

fn member_row(
    member: &Member,
    is_me: bool,
    pending: bool,
    corporation: &Entity<crate::corporation::Corporation>,
) -> Div {
    let status = member.status;
    let dot = match status {
        MemberStatus::Active => 0x3ddc97,
        MemberStatus::Away => 0xffb020,
        MemberStatus::Inactive => 0x6b7fa3,
    };
    let rank = if member.rank.is_empty() {
        "—"
    } else {
        &member.rank
    };
    let date = parse_time(&member.joined_at)
        .map(|value| local_date(value, false))
        .unwrap_or_else(|| "—".into());
    let status_control = if is_me {
        let corporation = corporation.downgrade();
        Button::new("own-member-status")
            .ghost()
            .label(status.label())
            .accessibility_label("Mon statut")
            .dropdown_caret(true)
            .disabled(pending)
            .dropdown_menu(move |mut menu, _, _| {
                for choice in MemberStatus::ALL {
                    let corporation = corporation.clone();
                    menu = menu.item(
                        PopupMenuItem::new(choice.label())
                            .checked(choice == status)
                            .on_click(move |_, _, cx| {
                                if choice != status {
                                    let _ = corporation
                                        .update(cx, |data, cx| data.set_status(choice, cx));
                                }
                            }),
                    );
                }
                menu
            })
            .into_any_element()
    } else {
        div().child(status.label()).into_any_element()
    };
    row()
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
        .child(name_cell(format!("@{}", member.handle)).font_family("Consolas"))
        .child(rank_cell(rank.to_owned()))
        .child(status_cell().child(status_control))
        .child(date_cell().child(muted(date)))
}

fn row() -> Div {
    div()
        .flex()
        .w_full()
        .h(px(42.0))
        .items_center()
        .gap_3()
        .px_4()
        .border_b_1()
        .border_color(rgba(BORDER))
}

fn name_cell(content: impl IntoElement) -> Div {
    div().flex_1().min_w_0().truncate().child(content)
}

fn rank_cell(content: impl IntoElement) -> Div {
    div().w(px(145.0)).flex_shrink_0().truncate().child(content)
}

fn status_cell() -> Div {
    div().w(px(105.0)).flex_shrink_0()
}

fn date_cell() -> Div {
    div().w(px(98.0)).flex_shrink_0()
}
