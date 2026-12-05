use std::collections::{BTreeSet, HashMap, HashSet};

use gpui_kit::{
    base::Disableable,
    component::{
        Placement, WindowExt,
        button::{Button, ButtonVariants},
        checkbox::Checkbox,
        input::{Input, InputEvent, InputState},
        menu::{DropdownMenu, PopupMenuItem},
        time_field::{TimeField, TimeFieldState},
    },
    prelude::FluentBuilder,
    *,
};
use jiff::{
    Timestamp, ToSpan, ZonedDateTime,
    civil::{Date, Time},
    tz::TimeZone,
};

use crate::{
    backend::Member,
    connection::Connection,
    corporation::{
        Corporation, Operation, OperationChange, OperationStatus, Participant, ParticipationStatus,
        local_date, owner_names, participation_summary,
    },
    dashboard::{data_error, muted},
    theme::{BACKGROUND, HEADING, card, heading},
};

struct Draft {
    id: String,
    invitees: BTreeSet<String>,
    day: Date,
    title: Entity<InputState>,
    time: Entity<TimeFieldState>,
    location: Entity<InputState>,
    description: Entity<InputState>,
    _subscriptions: [Subscription; 3],
}

pub struct Planning {
    corporation: Entity<Corporation>,
    account: WeakEntity<Connection>,
    week: Date,
    draft: Option<Draft>,
    form_error: Option<String>,
    _subscription: Subscription,
}

impl Planning {
    pub fn new(
        corporation: Entity<Corporation>,
        account: WeakEntity<Connection>,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscription = cx.observe(&corporation, |_, _, cx| cx.notify());
        Self {
            corporation,
            account,
            week: monday(ZonedDateTime::now().date()),
            draft: None,
            form_error: None,
            _subscription: subscription,
        }
    }

    fn set_week(&mut self, week: Date, cx: &mut Context<Self>) {
        if self.week != week {
            self.week = week;
            cx.notify();
        }
    }

    pub(super) fn show_week_of(&mut self, start: Timestamp, cx: &mut Context<Self>) {
        let day = start.to_zoned_datetime(TimeZone::system()).date();
        self.set_week(monday(day), cx);
    }

    fn create_draft(&mut self, day: Date, window: &mut Window, cx: &mut Context<Self>) {
        let title = cx.new(|cx| InputState::new(window, cx).placeholder("Titre"));
        let location = cx.new(|cx| InputState::new(window, cx).placeholder("Lieu"));
        let description = cx.new(|cx| InputState::new(window, cx).placeholder("Description"));
        let time = cx.new(|cx| TimeFieldState::new(window, cx));
        time.update(cx, |time, cx| {
            time.set_time(Time::constant(20, 0, 0, 0), window, cx)
        });
        let subscriptions = [&title, &location, &description].map(|input| {
            cx.subscribe_in(input, window, |this, _, event, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.save(cx);
                }
            })
        });
        title.read(cx).focus_handle(cx).focus(window, cx);
        self.form_error = None;
        self.draft = Some(Draft {
            id: format!("op_{}", uuid::Uuid::new_v4()),
            invitees: BTreeSet::new(),
            day,
            title,
            time,
            location,
            description,
            _subscriptions: subscriptions,
        });
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = &self.draft else { return };
        let title = draft.title.read(cx).value().trim().to_owned();
        if title.is_empty() {
            self.form_error = Some("Saisis un titre.".into());
            cx.notify();
            return;
        }
        let start = draft.day.to_datetime(draft.time.read(cx).time());
        let Ok(start) = TimeZone::system().to_timestamp(start) else {
            self.form_error = Some("La date ou l’heure est invalide.".into());
            cx.notify();
            return;
        };
        self.form_error = None;
        let location = draft.location.read(cx).value().trim().to_owned();
        let description = draft.description.read(cx).value().trim().to_owned();
        let view = cx.weak_entity();
        self.corporation.update(cx, |data, cx| {
            data.change_operation(
                OperationChange::Create {
                    id: draft.id.clone(),
                    invitees: draft.invitees.iter().cloned().collect(),
                    title,
                    location,
                    description,
                    start,
                },
                move |cx| {
                    let _ = view.update(cx, |this, cx| {
                        this.draft = None;
                        cx.notify();
                    });
                },
                cx,
            );
        });
    }

    fn open_event(&self, id: String, title: &str, window: &mut Window, cx: &mut Context<Self>) {
        let corporation = self.corporation.clone();
        let account = self.account.clone();
        let details = cx.new(|cx| {
            let subscription = cx.observe(&corporation, |_, _, cx| cx.notify());
            EventDetails {
                id,
                corporation,
                account,
                _subscription: subscription,
            }
        });
        let title = title.to_owned();
        window.open_sheet_at(Placement::Right, cx, move |sheet, _, _| {
            sheet
                .title(heading(title.clone()))
                .size(px(480.0))
                .child(details.clone())
        });
    }

    fn draft_form(&self, draft: &Draft, members: &[Member], busy: bool, cx: &Context<Self>) -> Div {
        let account = self.account.upgrade();
        let me = account
            .as_ref()
            .and_then(|a| a.read(cx).member())
            .map(|m| m.id.as_str());
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                Input::new(&draft.title)
                    .w_full()
                    .accessibility_id("planning.title")
                    .disabled(busy),
            )
            .child(TimeField::new(&draft.time).disabled(busy))
            .child(
                Input::new(&draft.location)
                    .w_full()
                    .accessibility_id("planning.location")
                    .disabled(busy),
            )
            .child(
                Input::new(&draft.description)
                    .w_full()
                    .accessibility_id("planning.description")
                    .disabled(busy),
            )
            .child(muted("Inviter des membres"))
            .child(
                div()
                    .id("planning-draft-members")
                    .max_h(px(160.))
                    .overflow_y_scroll()
                    .children(
                        members
                            .iter()
                            .filter(|m| Some(m.id.as_str()) != me)
                            .map(|m| {
                                let id = m.id.clone();
                                Checkbox::new(format!("draft-invite-{id}"))
                                    .label(format!("{} · @{}", m.display_name, m.handle))
                                    .disabled(busy)
                                    .checked(draft.invitees.contains(&id))
                                    .on_click(cx.listener(move |this, checked, _, cx| {
                                        if let Some(draft) = &mut this.draft {
                                            if *checked {
                                                draft.invitees.insert(id.clone());
                                            } else {
                                                draft.invitees.remove(&id);
                                            }
                                            cx.notify();
                                        }
                                    }))
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .child(
                        Button::new("planning-add")
                            .primary()
                            .label("Ajouter")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                    )
                    .child(
                        Button::new("planning-cancel")
                            .ghost()
                            .label("Annuler")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.draft = None;
                                this.form_error = None;
                                cx.notify();
                            })),
                    ),
            )
            .children(
                self.form_error
                    .iter()
                    .map(|error| data_error("planning-form-error", error.clone())),
            )
    }
}

impl Render for Planning {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let data = self.corporation.read(cx);
        let operations = data
            .operations
            .as_ref()
            .map(|snapshot| snapshot.rows.as_slice())
            .unwrap_or_default();
        let participants = data
            .participants
            .as_ref()
            .map(|snapshot| snapshot.rows.as_slice())
            .unwrap_or_default();
        let members = data
            .members
            .as_ref()
            .map(|snapshot| snapshot.rows.as_slice())
            .unwrap_or_default();
        let zone = TimeZone::system();
        let today = ZonedDateTime::now().date();
        let week_events = events_in_week(operations, self.week, &zone);
        let undated: Vec<_> = operations
            .iter()
            .filter(|operation| operation.start_time().is_none())
            .collect();
        let mut attendees: HashMap<&str, Vec<&Participant>> = HashMap::new();
        for participant in participants {
            attendees
                .entry(&participant.operation_id)
                .or_default()
                .push(participant);
        }
        let busy = data.reading || data.saving;
        let accent = self
            .account
            .upgrade()
            .map_or(0x35c8ff, |account| account.read(cx).accent().color());
        let narrow = window.viewport_size().width < px(1100.0);
        div()
            .id("planning-scroll")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_3()
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(muted(format!(
                        "{} – {}",
                        day_label(self.week),
                        day_label(shift_day(self.week, 6))
                    )))
                    .child(
                        Button::new("planning-refresh")
                            .ghost()
                            .label(if data.reading {
                                "Actualisation…"
                            } else {
                                "Actualiser"
                            })
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.corporation.update(cx, |data, cx| data.load(true, cx))
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        Button::new("week-prev")
                            .ghost()
                            .label("‹ Semaine précédente")
                            .disabled(data.saving)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_week(shift_day(this.week, -7), cx)
                            })),
                    )
                    .child(
                        Button::new("week-current")
                            .ghost()
                            .label("Cette semaine")
                            .disabled(data.saving)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_week(monday(ZonedDateTime::now().date()), cx)
                            })),
                    )
                    .child(
                        Button::new("week-next")
                            .ghost()
                            .label("Semaine suivante ›")
                            .disabled(data.saving)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_week(shift_day(this.week, 7), cx)
                            })),
                    ),
            )
            .children(
                data.error
                    .iter()
                    .map(|error| data_error("planning-error", error.clone())),
            )
            .when(data.reading && operations.is_empty(), |page| {
                page.child(muted("Chargement du calendrier…"))
            })
            .child(
                div()
                    .flex()
                    .gap_2()
                    .when(narrow, |grid| grid.flex_col())
                    .when(!narrow, |grid| grid.items_start())
                    .children((0..7).map(|offset| {
                        let day = shift_day(self.week, offset);
                        let draft = self.draft.as_ref().filter(|draft| draft.day == day);
                        card()
                            .id(("planning-day", offset as usize))
                            .min_w_0()
                            .min_h(px(150.0))
                            .p_2()
                            .gap_2()
                            .when(!narrow, |column| column.flex_1())
                            .when(day == today, |column| column.border_color(rgb(accent)))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .justify_between()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::BOLD)
                                            .child(day_label(day)),
                                    )
                                    .when(day == today, |header| {
                                        header.child(
                                            div()
                                                .text_xs()
                                                .text_color(rgb(accent))
                                                .child("Aujourd’hui"),
                                        )
                                    }),
                            )
                            .children(
                                week_events
                                    .iter()
                                    .filter(|event| event.local.date() == day)
                                    .map(|event| {
                                        let operation = event.operation;
                                        let people = attendees.get(operation.id.as_str());
                                        let id = operation.id.clone();
                                        let title = operation.title.clone();
                                        Button::new(format!("week-event-{id}"))
                                            .ghost()
                                            .w_full()
                                            .h_auto()
                                            .p_2()
                                            .accessibility_label(format!(
                                                "Ouvrir l’opération · {title}"
                                            ))
                                            .bg(rgba((accent << 8) | 0x22))
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_col()
                                                    .gap_1()
                                                    .items_start()
                                                    .min_w_0()
                                                    .child(
                                                        div()
                                                            .text_color(rgb(accent))
                                                            .font_family("Consolas")
                                                            .child(time_label(&event.local)),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_color(rgb(HEADING))
                                                            .child(title.clone()),
                                                    )
                                                    .children(
                                                        operation
                                                            .location
                                                            .iter()
                                                            .filter(|location| !location.is_empty())
                                                            .map(|location| {
                                                                muted(location.clone())
                                                            }),
                                                    )
                                                    .when_some(people, |event, people| {
                                                        event.child(muted(participation_summary(
                                                            people.iter().copied(),
                                                        )))
                                                    }),
                                            )
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.open_event(id.clone(), &title, window, cx)
                                            }))
                                    }),
                            )
                            .child(if let Some(draft) = draft {
                                self.draft_form(draft, members, busy, cx).into_any_element()
                            } else {
                                Button::new("add-week-event")
                                    .ghost()
                                    .label("+")
                                    .accessibility_label(format!(
                                        "Ajouter un événement · {}",
                                        day_label(day)
                                    ))
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.create_draft(day, window, cx)
                                    }))
                                    .into_any_element()
                            })
                    })),
            )
            .when(!undated.is_empty(), |page| {
                page.child(card().child(heading("Opérations sans date")).children(
                    undated.into_iter().map(|operation| {
                        let id = operation.id.clone();
                        let title = operation.title.clone();
                        Button::new(format!("undated-operation-{id}"))
                            .ghost()
                            .label(title.clone())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_event(id.clone(), &title, window, cx)
                            }))
                    }),
                ))
            })
            .child(weekly_recap(
                &week_events,
                &attendees,
                members,
                if data.reading {
                    "Chargement des inscriptions…"
                } else if data.participants.is_none() && data.error.is_some() {
                    "Inscriptions indisponibles."
                } else {
                    "Aucune participation enregistrée cette semaine."
                },
            ))
    }
}

struct EventDetails {
    id: String,
    corporation: Entity<Corporation>,
    account: WeakEntity<Connection>,
    _subscription: Subscription,
}

impl EventDetails {
    fn change(&self, change: OperationChange, cx: &mut Context<Self>) {
        self.corporation
            .update(cx, |data, cx| data.change_operation(change, |_| {}, cx));
    }

    fn operation_status(
        &self,
        status: OperationStatus,
        busy: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let view = cx.weak_entity();
        Button::new("planning-operation-status")
            .ghost()
            .label(status.label())
            .accessibility_label(format!("Statut de l’opération · {}", status.label()))
            .dropdown_caret(true)
            .disabled(busy)
            .dropdown_menu(move |mut menu, _, _| {
                for choice in OperationStatus::ALL {
                    let view = view.clone();
                    menu = menu.item(
                        PopupMenuItem::new(choice.label())
                            .checked(choice == status)
                            .on_click(move |_, _, cx| {
                                if choice != status {
                                    let _ = view.update(cx, |this, cx| {
                                        this.change(
                                            OperationChange::SetStatus {
                                                id: this.id.clone(),
                                                status: choice,
                                            },
                                            cx,
                                        );
                                    });
                                }
                            }),
                    );
                }
                menu
            })
    }

    fn delete(&self, title: &str, window: &mut Window, cx: &mut Context<Self>) {
        let answer = crate::confirmation::confirm(
            window,
            cx,
            "Supprimer cet événement ?",
            Some(title),
            crate::confirmation::Action::Delete,
        );
        let window = window.window_handle();
        let id = self.id.clone();
        let data = self.corporation.downgrade();
        cx.spawn(async move |details, cx| {
            if answer.recv().await.is_ok() && details.upgrade().is_some() {
                let _ = data.update(cx, |data, cx| {
                    data.change_operation(
                        OperationChange::Delete { id },
                        move |cx| {
                            if details.upgrade().is_some() {
                                let _ = cx
                                    .update_window(window, |_, window, cx| window.close_sheet(cx));
                            }
                        },
                        cx,
                    );
                });
            }
        })
        .detach();
    }
}

impl Render for EventDetails {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let data = self.corporation.read(cx);
        let Some(operation) = data.operations.as_ref().and_then(|snapshot| {
            snapshot
                .rows
                .iter()
                .find(|operation| operation.id == self.id)
        }) else {
            return muted("Cet événement n’est plus disponible.").into_any_element();
        };
        let Some(account) = self.account.upgrade() else {
            return div().into_any_element();
        };
        let Some(member) = account.read(cx).member() else {
            return div().into_any_element();
        };
        let creator = operation.created_by.as_deref() == Some(member.id.as_str());
        let participants: Vec<_> = data
            .participants
            .as_ref()
            .into_iter()
            .flat_map(|snapshot| &snapshot.rows)
            .filter(|participant| participant.operation_id == operation.id)
            .collect();
        let members = data
            .members
            .as_ref()
            .map(|snapshot| snapshot.rows.as_slice())
            .unwrap_or_default();
        let mine = participants
            .iter()
            .copied()
            .find(|participant| participant.member_id == member.id);
        let my_status = mine.map(|p| p.status);
        let names = owner_names(members);
        let busy = data.reading || data.saving;
        let date = operation
            .start_time()
            .map(|start| {
                let start = start.to_zoned_datetime(TimeZone::system());
                format!("{} à {}", day_label(start.date()), time_label(&start))
            })
            .unwrap_or_else(|| "Date inconnue".into());
        let location = operation
            .location
            .as_deref()
            .filter(|place| !place.is_empty());
        let title = operation.title.clone();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(muted(location.map_or_else(
                        || date.clone(),
                        |place| format!("{date} — {place}"),
                    )))
                    .child(if creator {
                        self.operation_status(operation.status, busy, cx)
                            .into_any_element()
                    } else {
                        chip(operation.status.label().into()).into_any_element()
                    }),
            )
            .children(
                operation
                    .description
                    .iter()
                    .filter(|description| !description.is_empty())
                    .map(|description| div().child(description.clone())),
            )
            .children(
                data.error
                    .iter()
                    .map(|error| data_error("planning-event-error", error.clone())),
            )
            .child(heading(format!("Participants ({})", participants.len())))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .when(participants.is_empty(), |container| {
                        container.child(muted("Personne pour le moment."))
                    })
                    .children(participants.iter().map(|participant| {
                        let name = names.get(participant.member_id.as_str()).map_or_else(
                            || participant.member_id.chars().take(8).collect(),
                            |name| (*name).to_owned(),
                        );
                        chip(format!("{name} ({})", participant.status.label()))
                    })),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .flex_wrap()
                    .child(response_buttons(
                        &self.corporation,
                        &operation.id,
                        my_status,
                        busy,
                        None,
                    ))
                    .when(creator, |buttons| {
                        buttons.child(
                            Button::new("planning-delete-event")
                                .danger()
                                .label("Supprimer l’événement")
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.delete(&title, window, cx)
                                })),
                        )
                    }),
            )
            .when(creator && !members.is_empty(), |details| {
                details.child(heading("Invitations")).children(
                    members
                        .iter()
                        .filter(|other| other.id != member.id)
                        .filter_map(|other| {
                            let current = participants
                                .iter()
                                .find(|p| p.member_id == other.id)
                                .map(|p| p.status);
                            if current.is_some_and(|s| s != ParticipationStatus::Invited) {
                                return None;
                            }
                            let id = other.id.clone();
                            let label = if current.is_some() {
                                "Annuler l’invitation"
                            } else {
                                "Inviter"
                            };
                            Some(
                                Button::new(format!("invite-{id}"))
                                    .ghost()
                                    .label(format!(
                                        "{label} · {} (@{})",
                                        other.display_name, other.handle
                                    ))
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.change(
                                            OperationChange::Participation {
                                                id: this.id.clone(),
                                                member: Some(id.clone()),
                                                expected: current,
                                                status: current
                                                    .is_none()
                                                    .then_some(ParticipationStatus::Invited),
                                            },
                                            cx,
                                        );
                                    })),
                            )
                        }),
                )
            })
            .into_any_element()
    }
}

fn response_buttons(
    data: &Entity<Corporation>,
    operation: &str,
    expected: Option<ParticipationStatus>,
    busy: bool,
    invitation_accent: Option<u32>,
) -> Div {
    let choices = ParticipationStatus::RESPONSES
        .into_iter()
        .map(Some)
        .chain(expected.is_some().then_some(None));
    div()
        .flex()
        .flex_wrap()
        .gap_2()
        .children(choices.map(|status| {
            let data = data.clone();
            let id = operation.to_owned();
            let label = status.map(ParticipationStatus::label).unwrap_or(
                if expected == Some(ParticipationStatus::Invited) {
                    "Décliner"
                } else {
                    "Me désinscrire"
                },
            );
            let confirm =
                invitation_accent.is_some() && status == Some(ParticipationStatus::Confirmed);
            Button::new(format!("response-{id}-{label}"))
                .label(if confirm { "Confirmer" } else { label })
                .when(confirm || expected == status, |button| button.primary())
                .when_some(
                    invitation_accent.filter(|_| confirm && !busy),
                    |button, accent| button.bg(rgb(accent)).text_color(rgb(BACKGROUND)),
                )
                .when(invitation_accent.is_some() && status.is_none(), |button| {
                    button.danger()
                })
                .disabled(busy || status == expected)
                .on_click(move |_, _, cx| {
                    data.update(cx, |data, cx| {
                        data.change_operation(
                            OperationChange::Participation {
                                id: id.clone(),
                                member: None,
                                expected,
                                status,
                            },
                            |_| {},
                            cx,
                        )
                    });
                })
        }))
}

pub(super) fn pending_invitations<'a>(
    operations: &'a [Operation],
    participants: &[Participant],
    member: &str,
    now: Timestamp,
) -> Vec<&'a Operation> {
    let invited: HashSet<_> = participants
        .iter()
        .filter(|p| p.member_id == member && p.status == ParticipationStatus::Invited)
        .map(|p| p.operation_id.as_str())
        .collect();
    let mut pending: Vec<_> = operations
        .iter()
        .filter(|op| {
            invited.contains(op.id.as_str())
                && op.status == OperationStatus::Planned
                && op.upcoming(now)
        })
        .collect();
    pending.sort_by_key(|op| (op.start_time(), &op.id));
    pending
}

pub(super) fn invitation_list(
    corporation: &Entity<Corporation>,
    member: &str,
    accent: u32,
    cx: &App,
) -> impl IntoElement + use<> {
    let data = corporation.read(cx);
    let members = data
        .members
        .as_ref()
        .map(|s| s.rows.as_slice())
        .unwrap_or_default();
    let names = owner_names(members);
    let pending = pending_invitations(
        data.operations
            .as_ref()
            .map(|s| s.rows.as_slice())
            .unwrap_or_default(),
        data.participants
            .as_ref()
            .map(|s| s.rows.as_slice())
            .unwrap_or_default(),
        member,
        Timestamp::now(),
    );
    div()
        .id("invitations-scroll")
        .max_h(px(360.))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap_2()
        .children(
            data.error
                .iter()
                .map(|e| data_error("invitation-error", e.clone())),
        )
        .children(pending.into_iter().map(|op| {
            let organizer = op
                .created_by
                .as_deref()
                .and_then(|id| names.get(id).copied())
                .unwrap_or("Inconnu");
            card()
                .child(heading(op.title.clone()))
                .child(muted(format!(
                    "{} · Organisateur · {organizer}",
                    local_date(op.start_time().unwrap(), true)
                )))
                .children(
                    op.location
                        .iter()
                        .filter(|s| !s.is_empty())
                        .map(|s| muted(s.clone())),
                )
                .children(
                    op.description
                        .iter()
                        .filter(|s| !s.is_empty())
                        .map(|s| div().child(s.clone())),
                )
                .child(response_buttons(
                    corporation,
                    &op.id,
                    Some(ParticipationStatus::Invited),
                    data.reading || data.saving,
                    Some(accent),
                ))
        }))
}

fn weekly_recap(
    events: &[WeekEvent<'_>],
    attendees: &HashMap<&str, Vec<&Participant>>,
    members: &[Member],
    empty_message: &str,
) -> Div {
    let mut by_member: HashMap<&str, Vec<String>> = HashMap::new();
    for event in events {
        for participant in attendees
            .get(event.operation.id.as_str())
            .into_iter()
            .flatten()
        {
            by_member
                .entry(&participant.member_id)
                .or_default()
                .push(format!(
                    "{} {} — {} ({})",
                    day_label(event.local.date()),
                    time_label(&event.local),
                    event.operation.title,
                    participant.status.label()
                ));
        }
    }
    let rows: Vec<_> = members
        .iter()
        .filter_map(|member| {
            by_member
                .remove(member.id.as_str())
                .map(|events| (member, events))
        })
        .collect();
    card()
        .child(heading("Récap — qui participe à quoi cette semaine"))
        .when(rows.is_empty(), |table| {
            table.child(muted(empty_message.to_owned()))
        })
        .children(rows.into_iter().map(|(member, events)| {
            div()
                .flex()
                .items_start()
                .gap_3()
                .child(
                    div()
                        .w(px(175.0))
                        .flex_shrink_0()
                        .child(member.display_name.clone())
                        .child(muted(format!("@{}", member.handle))),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .flex_1()
                        .children(events.into_iter().map(chip)),
                )
        }))
}

fn chip(label: String) -> Div {
    div()
        .text_sm()
        .px_2()
        .py_1()
        .rounded_lg()
        .bg(rgba(0x35c8ff22))
        .child(label)
}

struct WeekEvent<'a> {
    operation: &'a Operation,
    local: ZonedDateTime,
}

fn events_in_week<'a>(
    operations: &'a [Operation],
    week: Date,
    zone: &TimeZone,
) -> Vec<WeekEvent<'a>> {
    let next = shift_day(week, 7);
    operations
        .iter()
        .filter_map(|operation| {
            let local = operation.start_time()?.to_zoned_datetime(zone.clone());
            (local.date() >= week && local.date() < next).then_some(WeekEvent { operation, local })
        })
        .collect()
}

fn shift_day(date: Date, offset: i64) -> Date {
    date.checked_add(offset.days()).unwrap_or(date)
}

fn monday(day: Date) -> Date {
    shift_day(day, -i64::from(day.weekday().to_monday_zero_offset()))
}

fn day_label(day: Date) -> String {
    const DAYS: [&str; 7] = ["Lun", "Mar", "Mer", "Jeu", "Ven", "Sam", "Dim"];
    const MONTHS: [&str; 12] = [
        "janv.", "févr.", "mars", "avr.", "mai", "juin", "juil.", "août", "sept.", "oct.", "nov.",
        "déc.",
    ];
    format!(
        "{} {} {}",
        DAYS[day.weekday().to_monday_zero_offset() as usize],
        day.day(),
        MONTHS[day.month() as usize - 1]
    )
}

fn time_label(time: &ZonedDateTime) -> String {
    time.strftime("%H:%M").to_string()
}

#[cfg(test)]
mod tests {
    use jiff::{civil::Date, tz::TimeZone};
    use serde_json::json;

    use super::{day_label, events_in_week, monday, shift_day};
    use crate::corporation::Operation;

    #[test]
    fn reminders_only_include_my_pending_future_planned_operations_in_time_order() {
        let start = "2030-01-02T12:00:00Z";
        let operations: Vec<Operation> = [
            ("later", "2030-02-01T10:00:00Z", "planned"),
            ("now", start, "planned"),
            ("past", "2029-01-01T10:00:00Z", "planned"),
            ("undated", "", "planned"),
            ("ongoing", start, "ongoing"),
            ("done", start, "done"),
            ("cancelled", start, "cancelled"),
            ("other", start, "planned"),
            ("maybe", start, "planned"),
            ("yes", start, "planned"),
        ]
        .into_iter()
        .map(|(id, time, status)| {
            serde_json::from_value(json!({
                "id": id, "title": id, "start_time": time, "status": status
            }))
            .unwrap()
        })
        .collect();
        let participants = operations.iter().map(|op| {
            let mut row = json!({"operation_id": op.id, "member_id": if op.id == "other" { "someone" } else { "me" }});
            match op.id.as_str() {
                "now" => (),
                "maybe" => row["status"] = "bench".into(),
                "yes" => row["status"] = "confirmed".into(),
                _ => row["status"] = "registered".into(),
            }
            serde_json::from_value(row).unwrap()
        }).chain([serde_json::from_value(json!({"operation_id":"deleted","member_id":"me"})).unwrap()])
        .collect::<Vec<_>>();
        let pending =
            super::pending_invitations(&operations, &participants, "me", start.parse().unwrap());
        assert_eq!(
            pending.iter().map(|op| op.id.as_str()).collect::<Vec<_>>(),
            ["now", "later"]
        );
        assert_eq!(
            super::participation_summary(participants.iter()),
            "1 confirmé · 1 peut-être · 9 invités"
        );
    }

    #[test]
    fn calendar_groups_a_dst_week_by_local_day() {
        let sunday: Date = "2026-03-29".parse().unwrap();
        let week = monday(sunday);
        assert_eq!(week.to_string(), "2026-03-23");
        assert_eq!(shift_day(week, 7).to_string(), "2026-03-30");
        assert_eq!(day_label(sunday), "Dim 29 mars");
        let paris = TimeZone::get("Europe/Paris").unwrap();
        let operations: Vec<Operation> = [
            ("before", "2026-03-22T22:59:59Z"),
            ("monday", "2026-03-22T23:00:00Z"),
            ("sunday", "2026-03-29T21:59:59Z"),
            ("after", "2026-03-29T22:00:00Z"),
        ]
        .into_iter()
        .map(|(id, time)| {
            serde_json::from_value(json!({
                "id": id, "title": id, "start_time": time, "status": "planned",
            }))
            .unwrap()
        })
        .collect();
        let events = events_in_week(&operations, week, &paris);
        assert_eq!(
            events
                .iter()
                .map(|event| event.operation.id.as_str())
                .collect::<Vec<_>>(),
            ["monday", "sunday"]
        );
        assert_eq!(events[0].local.date(), week);
        assert_eq!(events[1].local.date(), sunday);
    }
}
