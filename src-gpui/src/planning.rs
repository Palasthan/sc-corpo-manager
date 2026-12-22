use std::collections::{BTreeSet, HashMap, HashSet};

use gpui_kit::{
    base::Disableable,
    component::{
        Placement, WindowExt,
        button::{Button, ButtonVariants},
        checkbox::Checkbox,
        date_picker::{DatePicker, DatePickerState},
        input::{Input, InputEvent, InputState, Textarea, TextareaState},
        menu::{DropdownMenu, PopupMenuItem},
        time_field::{TimeField, TimeFieldState},
    },
    prelude::FluentBuilder,
    *,
};
use jiff::{
    Timestamp, ToSpan, ZonedDateTime,
    civil::{Date, Time, Weekday},
    tz::TimeZone,
};

use crate::{
    backend::{ApiError, Member},
    connection::Connection,
    corporation::{
        Corporation, Operation, OperationChange, OperationEdit, OperationStatus, Participant,
        ParticipationStatus, local_date, owner_names, participation_summary,
    },
    dashboard::{data_error, muted},
    discussion::Discussion,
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
    message_counts: HashMap<String, usize>,
    requested_counts: Option<Vec<String>>,
    count_request: u64,
    loading_counts: bool,
    draft: Option<Draft>,
    form_error: Option<String>,
    active_discussion: Option<(String, WeakEntity<Discussion>)>,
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
            message_counts: HashMap::new(),
            requested_counts: None,
            count_request: 0,
            loading_counts: false,
            draft: None,
            form_error: None,
            active_discussion: None,
            _subscription: subscription,
        }
    }

    fn set_week(&mut self, week: Date, cx: &mut Context<Self>) {
        if self.week != week {
            self.week = week;
            self.requested_counts = None;
            cx.notify();
        }
    }

    pub(crate) fn update_message_count(&mut self, id: &str, count: usize, cx: &mut Context<Self>) {
        self.message_counts.insert(id.to_owned(), count);
        if self.loading_counts {
            self.count_request += 1;
            self.requested_counts = None;
            self.loading_counts = false;
        }
        cx.notify();
    }

    pub(crate) fn refresh_message_counts(&mut self, cx: &mut Context<Self>) {
        self.requested_counts = None;
        cx.notify();
    }

    pub(crate) fn on_messages_invalidated(
        &mut self,
        operation_id: Option<&str>,
        visible: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.requested_counts = None;
        if visible {
            cx.notify();
        }
        if let Some((open_id, weak)) = &self.active_discussion
            && operation_id.is_none_or(|id| id == open_id)
            && let Some(discussion) = weak.upgrade()
        {
            discussion.update(cx, |discussion, cx| discussion.refresh_now(window, cx));
        }
    }

    fn load_counts(&mut self, cx: &mut Context<Self>) {
        let Some(snapshot) = &self.corporation.read(cx).operations else {
            return;
        };
        let week = events_in_week(&snapshot.rows, self.week, &TimeZone::system());
        let ids: Vec<_> = week
            .iter()
            .map(|event| event.operation.id.clone())
            .chain(
                snapshot
                    .rows
                    .iter()
                    .filter(|op| op.start_time().is_none())
                    .map(|op| op.id.clone()),
            )
            .collect();
        if self.requested_counts.as_ref() == Some(&ids) {
            return;
        }
        let Some(account) = self.account.upgrade() else {
            return;
        };
        let Some(api) = account.read(cx).api().cloned() else {
            return;
        };
        self.requested_counts = Some(ids.clone());
        self.count_request += 1;
        let request = self.count_request;
        self.loading_counts = !ids.is_empty();
        if ids.is_empty() {
            return;
        }
        let client = api.clone();
        let task = cx.background_spawn(async move { client.message_counts(&ids) });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                if this.count_request != request {
                    return;
                }
                this.loading_counts = false;
                match result {
                    Ok(counts) => this.message_counts.extend(counts),
                    Err(ApiError::InvalidToken) => {
                        account.update(cx, |a, cx| a.reject_token(&api, cx))
                    }
                    Err(_) => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn message_badge(&self, id: &str) -> impl IntoElement + use<> {
        let count = self.message_counts.get(id);
        div()
            .id(format!("message-count-{id}"))
            .text_xs()
            .role(Role::Label)
            .aria_label(match count {
                Some(1) => "1 message".to_owned(),
                Some(n) => format!("{n} messages"),
                None => "Nombre de messages indisponible".to_owned(),
            })
            .child(format!(
                "💬 {}",
                count.map_or_else(|| "—".into(), usize::to_string)
            ))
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

    fn open_event(&mut self, id: String, title: &str, window: &mut Window, cx: &mut Context<Self>) {
        let corporation = self.corporation.clone();
        let account = self.account.clone();
        let Some(session) = account.upgrade() else {
            return;
        };
        let Some(api) = session.read(cx).api().cloned() else {
            return;
        };
        let Some(member) = session.read(cx).member().map(|m| m.id.clone()) else {
            return;
        };
        let owner = corporation
            .read(cx)
            .operations
            .as_ref()
            .and_then(|s| s.rows.iter().find(|op| op.id == id))
            .is_some_and(|op| op.created_by.as_ref() == Some(&member));
        let planning = cx.weak_entity();
        let discussion = cx.new(|cx| {
            Discussion::new(
                id.clone(),
                member,
                owner,
                api,
                account.clone(),
                planning,
                window,
                cx,
            )
        });
        self.active_discussion = Some((id.clone(), discussion.downgrade()));
        let details = cx.new(|cx| {
            let subscription = cx.observe(&corporation, |_, _, cx| cx.notify());
            EventDetails {
                id,
                corporation,
                account,
                edit: None,
                discussion,
                _subscription: subscription,
            }
        });
        let title = title.to_owned();
        window.open_sheet_at(Placement::Right, cx, move |sheet, _, cx| {
            let current = details.read(cx);
            let title = current.operation(cx).map_or(&title, |op| &op.title);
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
        self.load_counts(cx);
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
        let narrow = crate::theme::workspace_width(window.viewport_size().width) < px(980.);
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
                                this.requested_counts = None;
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
                            .bg(rgba((accent << 8) | 0x22))
                            .text_color(rgb(accent))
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
                            .min_h(px(if narrow { 70. } else { 124. }))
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
                                                    .child(self.message_badge(&id))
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
                                    .label("+ Ajouter")
                                    .text_color(rgb(accent))
                                    .bg(rgba((accent << 8) | 0x10))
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
                            .child(self.message_badge(&id))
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
    discussion: Entity<Discussion>,
    id: String,
    corporation: Entity<Corporation>,
    account: WeakEntity<Connection>,
    edit: Option<EventEditForm>,
    _subscription: Subscription,
}

struct EventEditForm {
    title: Entity<InputState>,
    description: Entity<TextareaState>,
    day: Entity<DatePickerState>,
    time: Entity<TimeFieldState>,
    original_title: String,
    original_description: String,
    original_start: Option<ZonedDateTime>,
    error: Option<String>,
}

impl EventEditForm {
    fn fields(&self, cx: &App) -> Result<OperationEdit, &'static str> {
        let title = self.title.read(cx).value().trim().to_owned();
        if title.is_empty() {
            return Err("Saisis un titre.");
        }
        let description = self.description.read(cx).value().to_string();
        let original = self.original_start.as_ref();
        let day = self.day.read(cx).date_time().start().map(|d| d.date());
        let time = self.time.read(cx).time();
        let start_time = match day {
            None if original.is_none() => None,
            None => return Err("Choisis une date."),
            Some(day)
                if original.is_some_and(|s| {
                    s.date() == day && s.hour() == time.hour() && s.minute() == time.minute()
                }) =>
            {
                None
            }
            Some(day) => Some(
                TimeZone::system()
                    .to_timestamp(day.to_datetime(time))
                    .map_err(|_| "La date ou l’heure est invalide.")?
                    .to_string(),
            ),
        };
        Ok(OperationEdit {
            title: (title != self.original_title).then_some(title),
            description: (description != self.original_description).then_some(description),
            start_time,
        })
    }
}

impl EventDetails {
    fn operation<'a>(&self, cx: &'a App) -> Option<&'a Operation> {
        self.corporation
            .read(cx)
            .operations
            .as_ref()?
            .rows
            .iter()
            .find(|op| op.id == self.id)
    }

    fn begin_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(operation) = self.operation(cx) else {
            return;
        };
        let original_title = operation.title.clone();
        let original_description = operation.description.clone().unwrap_or_default();
        let original_start = operation
            .start_time()
            .map(|t| t.to_zoned_datetime(TimeZone::system()));
        let day = cx.new(|cx| {
            let mut field = DatePickerState::new(window, cx)
                .first_day_of_week(Weekday::Monday)
                .date_format("%d/%m/%Y");
            if let Some(start) = &original_start {
                field.set_date(start.date(), window, cx);
            }
            field
        });
        let time = cx.new(|cx| {
            let mut field = TimeFieldState::new(window, cx);
            field.set_time(
                original_start
                    .as_ref()
                    .map_or(Time::constant(20, 0, 0, 0), |s| s.time()),
                window,
                cx,
            );
            field
        });
        let title = cx.new(|cx| InputState::new(window, cx).default_value(original_title.clone()));
        let description =
            cx.new(|cx| TextareaState::new(window, cx).default_value(original_description.clone()));
        title.read(cx).focus_handle(cx).focus(window, cx);
        self.edit = Some(EventEditForm {
            title,
            description,
            day,
            time,
            original_title,
            original_description,
            original_start,
            error: None,
        });
        cx.notify();
    }

    fn save_edit(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = &mut self.edit else { return };
        let fields = match edit.fields(cx) {
            Ok(fields) => fields,
            Err(message) => {
                edit.error = Some(message.into());
                cx.notify();
                return;
            }
        };
        if fields.title.is_none() && fields.description.is_none() && fields.start_time.is_none() {
            self.edit = None;
            cx.notify();
            return;
        }
        edit.error = None;
        let view = cx.weak_entity();
        self.corporation.update(cx, |data, cx| {
            data.change_operation(
                OperationChange::Edit {
                    id: self.id.clone(),
                    fields,
                },
                move |cx| {
                    let _ = view.update(cx, |this, cx| {
                        this.edit = None;
                        cx.notify();
                    });
                },
                cx,
            )
        });
    }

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
        let Some(operation) = self.operation(cx) else {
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
        if creator && let Some(edit) = &self.edit {
            return div()
                .flex()
                .flex_col()
                .gap_2()
                .child(muted("Titre"))
                .child(Input::new(&edit.title).disabled(busy))
                .child(muted("Date et heure locales"))
                .child(DatePicker::new(&edit.day).disabled(busy))
                .child(TimeField::new(&edit.time).disabled(busy))
                .child(muted("Description"))
                .child(Textarea::new(&edit.description).h(px(100.)).disabled(busy))
                .children(
                    edit.error
                        .iter()
                        .chain(data.error.iter())
                        .map(|e| muted(e.clone())),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            Button::new("save-event-edit")
                                .primary()
                                .label("Enregistrer")
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, _, cx| this.save_edit(cx))),
                        )
                        .child(
                            Button::new("cancel-event-edit")
                                .ghost()
                                .label("Annuler")
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.edit = None;
                                    cx.notify();
                                })),
                        ),
                )
                .into_any_element();
        }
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
                        buttons
                            .child(
                                crate::theme::edit_button(
                                    "planning-edit-event",
                                    "Modifier l’événement",
                                )
                                .disabled(busy)
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.begin_edit(window, cx)),
                                ),
                            )
                            .child(
                                crate::theme::delete_button(
                                    "planning-delete-event",
                                    "Supprimer l’événement",
                                )
                                .disabled(busy)
                                .on_click(cx.listener(
                                    move |this, _, window, cx| this.delete(&title, window, cx),
                                )),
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
            .child(self.discussion.clone())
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
