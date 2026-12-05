use std::collections::{HashMap, HashSet};

use gpui_kit::{
    base::Disableable,
    component::{
        button::{Button, ButtonVariants},
        menu::{DropdownMenu, PopupMenuItem},
    },
    prelude::FluentBuilder,
    *,
};
use jiff::Timestamp;

use crate::{
    Page, Shell,
    backend::Member,
    corporation::local_date,
    dashboard::{data_error, muted},
    expenses::{auec, balances, name, settlements},
    refinery_data::{RefineryStatus, material_name},
    theme::{BORDER, HEADING, card, heading},
};

const SUMMARY_LIMIT: usize = 8;

impl Shell {
    pub(super) fn hangar(&self, member: &Member, cx: &mut Context<Self>) -> AnyElement {
        let Some(corporation) = self.corporation.as_ref().map(|entity| entity.read(cx)) else {
            return muted("Chargement du hangar…").into_any_element();
        };
        let members = corporation
            .members
            .as_ref()
            .map_or(&[][..], |snapshot| snapshot.rows.as_slice());
        let focus = self
            .hangar_member
            .as_deref()
            .and_then(|id| members.iter().find(|member| member.id == id))
            .unwrap_or(member);
        let own_hangar = focus.id == member.id;
        let panel_title = |personal: &str, other: &str| {
            if own_hangar {
                personal.to_owned()
            } else {
                format!("{other} de @{}", focus.handle)
            }
        };
        let catalog = self.catalog.as_ref().map(|entity| entity.read(cx));
        let blueprints = catalog.and_then(|catalog| catalog.recipes_for(&focus.handle));
        let loading = corporation.reading;
        let catalog_loading = catalog.is_some_and(|catalog| catalog.is_loading());

        let (balance, transfers) =
            corporation
                .tricount
                .as_ref()
                .map_or((None, Vec::new()), |ledger| {
                    let mut guests = HashMap::new();
                    for expense in &ledger.entries.rows {
                        for (id, handle) in &expense.guest_names {
                            guests.entry(id.as_str()).or_insert(handle.as_str());
                        }
                    }
                    let balances = balances(&ledger.entries.rows, &ledger.receipts);
                    let amount = balances
                        .iter()
                        .find(|entry| entry.member_id == focus.id)
                        .map_or(0, |entry| entry.amount);
                    let lines = settlements(&balances)
                        .into_iter()
                        .filter_map(|transfer| {
                            let description = if transfer.from == focus.id {
                                let other =
                                    name(transfer.to, members, guests.get(transfer.to).copied());
                                format!("À verser à {other}")
                            } else if transfer.to == focus.id {
                                let other = name(
                                    transfer.from,
                                    members,
                                    guests.get(transfer.from).copied(),
                                );
                                format!("À recevoir de {other}")
                            } else {
                                return None;
                            };
                            Some(summary_row(description, auec(transfer.amount)))
                        })
                        .collect();
                    (Some(amount), lines)
                });
        let (balance_label, balance_color) = match balance {
            Some(amount) if amount > 0 => (format!("À recevoir {}", auec(amount)), 0x3ddc97),
            Some(amount) if amount < 0 => (format!("À rembourser {}", auec(-amount)), 0xff5d6c),
            Some(_) => ("Équilibré".to_owned(), HEADING),
            None => ("—".to_owned(), HEADING),
        };

        let ships: Option<Vec<_>> = corporation.ships.as_ref().map(|snapshot| {
            snapshot
                .rows
                .iter()
                .filter(|ship| ship.owner_id.as_deref() == Some(focus.id.as_str()))
                .collect()
        });
        let now = Timestamp::now();
        let operations = corporation
            .operations
            .as_ref()
            .zip(corporation.participants.as_ref())
            .map(|(operations, participants)| {
                let registered: HashSet<_> = participants
                    .rows
                    .iter()
                    .filter(|participant| participant.member_id == focus.id)
                    .map(|participant| participant.operation_id.as_str())
                    .collect();
                operations
                    .rows
                    .iter()
                    .filter_map(|operation| {
                        let start = operation.start_time()?;
                        (start >= now && registered.contains(operation.id.as_str()))
                            .then_some((operation, start))
                    })
                    .collect::<Vec<_>>()
            });
        let jobs: Option<Vec<_>> = corporation.refinery.as_ref().map(|snapshot| {
            snapshot
                .rows
                .iter()
                .filter(|job| {
                    job.status == RefineryStatus::Running
                        && job.owner.as_deref().is_some_and(|owner| {
                            owner.trim().to_lowercase() == focus.handle.to_lowercase()
                        })
                })
                .collect()
        });

        let money = card()
            .flex_1()
            .min_w_0()
            .child(panel_header(
                panel_title("Mon argent (Tricount)", "Solde"),
                if own_hangar {
                    "Ouvrir"
                } else {
                    "Ouvrir le Tricount de la corporation"
                },
                Page::Tricount,
                cx,
            ))
            .child(
                heading(balance_label)
                    .text_size(px(23.0))
                    .text_color(rgb(balance_color)),
            )
            .children(transfers);

        let ships_panel = summary_panel(
            panel_title("Mes vaisseaux", "Vaisseaux"),
            "Flotte",
            Page::Fleet,
            ships.as_deref(),
            loading,
            "Aucun vaisseau déclaré.",
            cx,
            |ship| {
                let label = if ship.name.is_empty() || ship.name == ship.model {
                    ship.model.clone()
                } else {
                    format!("{} — {}", ship.name, ship.model)
                };
                let label = if ship.pledge {
                    format!("{label} · ★ Pledge")
                } else {
                    label
                };
                summary_row(label, String::new())
            },
        );

        let blueprints_panel = summary_panel(
            panel_title("Mes blueprints", "Blueprints"),
            "Blueprints",
            Page::Blueprints,
            blueprints.as_deref(),
            catalog_loading,
            "Aucun blueprint à ce nom.",
            cx,
            |(recipe, category)| summary_row((*recipe).to_owned(), (*category).to_owned()),
        )
        .when_some(
            catalog.and_then(|catalog| catalog.load_error()),
            |panel, error| panel.child(data_error("hangar-catalog-error", error.to_owned())),
        );

        let operations_panel = summary_panel(
            panel_title("Mes opérations à venir", "Opérations à venir"),
            "Planning",
            Page::Planning,
            operations.as_deref(),
            loading,
            "Aucune inscription à une opération à venir.",
            cx,
            |(operation, start)| summary_row(operation.title.clone(), local_date(*start, true)),
        );
        let jobs_panel = summary_panel(
            panel_title("Ma fonderie en cours", "Fonderie en cours"),
            "Fonderie",
            Page::Refinery,
            jobs.as_deref(),
            loading,
            "Aucun dépôt de raffinage en cours.",
            cx,
            |job| {
                summary_row(
                    format!(
                        "{} → {}",
                        material_name(&job.ore_name),
                        material_name(&job.refined_name)
                    ),
                    job.end()
                        .map_or_else(|| "—".into(), |time| local_date(time, true)),
                )
            },
        );

        div()
            .id("hangar-scroll")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_3()
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(member_picker(members, focus, cx))
                    .child(
                        Button::new("hangar-refresh")
                            .ghost()
                            .label(if loading || catalog_loading {
                                "Actualisation…"
                            } else {
                                "Actualiser"
                            })
                            .disabled(corporation.saving || loading || catalog_loading)
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(data) = &this.corporation {
                                    data.update(cx, |data, cx| data.load(true, cx));
                                }
                                if let Some(catalog) = &this.catalog {
                                    catalog
                                        .update(cx, |catalog, cx| catalog.load(true, window, cx));
                                }
                            })),
                    ),
            )
            .when_some(corporation.error.clone(), |page, error| {
                page.child(data_error("hangar-error", error))
            })
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_3()
                    .child(money)
                    .child(ships_panel),
            )
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_3()
                    .child(blueprints_panel)
                    .child(operations_panel),
            )
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_3()
                    .child(jobs_panel)
                    .child(div().flex_1()),
            )
            .into_any_element()
    }
}

fn member_picker(members: &[Member], focus: &Member, cx: &Context<Shell>) -> impl IntoElement {
    let view = cx.weak_entity();
    let selected = focus.id.clone();
    let entries: Vec<_> = members
        .iter()
        .map(|member| {
            (
                member.id.clone(),
                format!("{} · @{}", member.display_name, member.handle),
            )
        })
        .collect();
    Button::new("hangar-member")
        .ghost()
        .dropdown_caret(true)
        .label(format!("Hangar de @{}", focus.handle))
        .disabled(entries.len() < 2)
        .dropdown_menu(move |mut menu, _, _| {
            for (id, title) in &entries {
                let view = view.clone();
                let checked = id == &selected;
                let id = id.clone();
                menu = menu.item(PopupMenuItem::new(title.clone()).checked(checked).on_click(
                    move |_, _, cx| {
                        let _ = view.update(cx, |shell, cx| {
                            shell.hangar_member = Some(id.clone());
                            cx.notify();
                        });
                    },
                ));
            }
            menu
        })
}

fn panel_header(title: String, button: &'static str, page: Page, cx: &Context<Shell>) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_2()
        .child(heading(title).min_w_0())
        .child(
            Button::new(format!("hangar-nav-{button}"))
                .ghost()
                .label(button)
                .flex_shrink_0()
                .on_click(cx.listener(move |this, _, window, cx| this.navigate(page, window, cx))),
        )
}

fn summary_panel<T>(
    title: String,
    button: &'static str,
    page: Page,
    entries: Option<&[T]>,
    loading: bool,
    empty: &'static str,
    cx: &Context<Shell>,
    render: impl Fn(&T) -> Div,
) -> Div {
    let label = match entries {
        Some(entries) => format!("{title} ({})", entries.len()),
        None => title,
    };
    card()
        .flex_1()
        .min_w_0()
        .child(panel_header(label, button, page, cx))
        .children(
            entries
                .unwrap_or_default()
                .iter()
                .take(SUMMARY_LIMIT)
                .map(render),
        )
        .when(entries.is_none_or(<[_]>::is_empty), |panel| {
            panel.child(muted(if loading {
                "Chargement…"
            } else if entries.is_none() {
                "Données indisponibles."
            } else {
                empty
            }))
        })
}

fn summary_row(title: String, detail: String) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .min_w_0()
        .border_b_1()
        .border_color(rgba(BORDER))
        .py_1()
        .child(div().min_w_0().truncate().child(title))
        .child(muted(detail).min_w_0().truncate())
}
