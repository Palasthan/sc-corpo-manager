use std::collections::BTreeMap;

use gpui_kit::{
    base::Disableable,
    component::{
        IconName, Placement, Sizable, WindowExt,
        button::{Button, ButtonVariants},
        date_picker::{DatePicker, DatePickerState},
        input::{Input, InputEvent, InputState},
        menu::{DropdownMenu, PopupMenuItem},
        tooltip::Tooltip,
    },
    prelude::FluentBuilder,
    *,
};
use jiff::{Timestamp, ZonedDateTime, civil::Weekday};

use crate::table_sort::{self, Key, Table};
use crate::{
    backend::Member,
    corporation::Corporation,
    dashboard::{data_error, muted},
    expense_queue::PendingQueue,
    expenses::{auec, auec_number, manual_player, parse_amount},
    salvage_data::{
        CmType, SalvageChange, SalvageSession, SalvageStatus, crew_handle, sale_prices,
    },
    theme::{BORDER, HEADING, card, heading},
};

struct PendingSession {
    session: SalvageSession,
    error: Option<String>,
}

pub struct Salvage {
    data: Entity<Corporation>,
    member_id: String,
    queue: Result<PendingQueue<SalvageSession>, String>,
    drafts: Vec<PendingSession>,
    filter: Option<SalvageStatus>,
    error: Option<String>,
    _subscription: Subscription,
}

fn can_manage_salvage(session: &SalvageSession, member_id: &str, members: &[Member]) -> bool {
    members.iter().any(|member| {
        member.id == member_id
            && (member.role.can_moderate()
                || crew_handle(&session.crew, &session.crew_ids, member).is_some())
    })
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn salvage_permissions_follow_crew_ids_and_current_roles() {
    let session: SalvageSession = serde_json::from_value(serde_json::json!({
        "id":"sv_1", "date":"2026-12-01", "crew":["Ada","Lin"],
        "crew_ids":{"Ada":"pilot","Lin":"guest:lin"},
        "rmc_scu":1,"cm_scu":0,"price_rmc":1,"price_cm":0,"costs":0,
        "status":"En vol","created_at":"2026-12-01T10:00:00Z"
    }))
    .unwrap();
    let members: Vec<Member> = serde_json::from_value(serde_json::json!([
        {"id":"pilot","handle":"NewName","display_name":"Pilot"},
        {"id":"other","handle":"Ada","display_name":"Ada"},
        {"id":"guest-name","handle":"Lin","display_name":"Lin"},
        {"id":"mod","handle":"Mod","display_name":"Mod","role":"moderator"},
        {"id":"admin","handle":"Admin","display_name":"Admin","role":"admin"}
    ]))
    .unwrap();
    for id in ["pilot", "mod", "admin"] {
        assert!(can_manage_salvage(&session, id, &members));
    }
    for id in ["other", "guest-name", "unknown"] {
        assert!(!can_manage_salvage(&session, id, &members));
    }
}

impl Salvage {
    pub fn new(
        data: Entity<Corporation>,
        endpoint: &str,
        member_id: &str,
        cx: &mut Context<Self>,
    ) -> Self {
        let queue = PendingQueue::open(endpoint, member_id).map_err(|error| error.to_string());
        let (drafts, error) = match queue.as_ref().map_err(Clone::clone).and_then(
            |queue: &PendingQueue<SalvageSession>| queue.load().map_err(|error| error.to_string()),
        ) {
            Ok((sessions, unreadable)) => (
                sessions
                    .into_iter()
                    .map(|session| PendingSession {
                        session,
                        error: Some("Confirmation en attente.".into()),
                    })
                    .collect(),
                (unreadable > 0)
                    .then(|| format!("{unreadable} session(s) en attente illisible(s).")),
            ),
            Err(error) => (Vec::new(), Some(error)),
        };
        let subscription = cx.observe(&data, |this: &mut Self, data, cx| {
            if let Some(snapshot) = &data.read(cx).salvage {
                let confirmed: Vec<_> = this
                    .drafts
                    .iter()
                    .filter(|draft| snapshot.rows.iter().any(|row| row.id == draft.session.id))
                    .map(|draft| draft.session.id.clone())
                    .collect();
                for id in confirmed {
                    this.confirm(&id);
                }
            }
            cx.notify();
        });
        Self {
            data,
            member_id: member_id.to_owned(),
            queue,
            drafts,
            filter: None,
            error,
            _subscription: subscription,
        }
    }

    fn enqueue(&mut self, session: SalvageSession, cx: &mut Context<Self>) -> Result<(), String> {
        self.queue
            .as_ref()
            .map_err(Clone::clone)?
            .save(&session)
            .map_err(|error| format!("Impossible de conserver la session en attente. {error}"))?;
        if self.filter.is_some_and(|status| status != session.status) {
            self.filter = None;
        }
        self.drafts.push(PendingSession {
            session: session.clone(),
            error: None,
        });
        self.send(SalvageChange::Create(session), cx);
        Ok(())
    }

    fn confirm(&mut self, id: &str) {
        if let Ok(queue) = &self.queue
            && let Err(error) = queue.remove(id)
        {
            self.error = Some(format!(
                "Session confirmée. Impossible de nettoyer le brouillon. {error}"
            ));
        }
        self.drafts.retain(|draft| draft.session.id != id);
    }

    fn send(&mut self, change: SalvageChange, cx: &mut Context<Self>) {
        let id = change.id().to_owned();
        let creating = matches!(&change, SalvageChange::Create(_));
        if let Some(draft) = self.drafts.iter_mut().find(|draft| draft.session.id == id) {
            draft.error = None;
        }
        self.error = None;
        let view = cx.weak_entity();
        self.data.update(cx, |data, cx| {
            data.change_salvage(
                change,
                move |result, cx| {
                    cx.defer(move |cx| {
                        let _ = view.update(cx, |this, cx| {
                            match result {
                                Ok(()) if creating => this.confirm(&id),
                                Ok(()) => {}
                                Err(error) => {
                                    if let Some(draft) =
                                        this.drafts.iter_mut().find(|draft| draft.session.id == id)
                                    {
                                        draft.error = Some(error);
                                    } else {
                                        this.error = Some(error);
                                    }
                                }
                            }
                            cx.notify();
                        });
                    });
                },
                cx,
            );
        });
        cx.notify();
    }

    fn delete(&self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let answer = crate::confirmation::confirm(
            window,
            cx,
            "Supprimer cette session de salvage ?",
            None,
            crate::confirmation::Action::Delete,
        );
        cx.spawn(async move |view, cx| {
            if answer.recv().await.is_ok() {
                let _ = view.update(cx, |this, cx| this.send(SalvageChange::Delete(id), cx));
            }
        })
        .detach();
    }

    fn open_editor(
        &self,
        original: Option<SalvageSession>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title = if original.is_some() {
            "Modifier la session"
        } else {
            "Nouvelle session de salvage"
        };
        let parent = cx.weak_entity();
        let editor = cx.new(|cx| {
            SalvageEditor::new(
                self.data.clone(),
                parent,
                original,
                self.member_id.clone(),
                window,
                cx,
            )
        });
        window.open_sheet_at(Placement::Right, cx, move |sheet, _, _| {
            sheet
                .title(heading(title))
                .size(px(565.0))
                .child(editor.clone())
        });
    }

    fn open_detail(&self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let data = self.data.clone();
        let detail = cx.new(|cx| {
            let subscription = cx.observe(&data, |_: &mut SalvageDetail, _, cx| cx.notify());
            SalvageDetail {
                id,
                data,
                member_id: self.member_id.clone(),
                error: None,
                _subscription: subscription,
            }
        });
        window.open_sheet_at(Placement::Right, cx, move |sheet, _, _| {
            sheet
                .title(heading("Session de salvage"))
                .size(px(500.0))
                .child(detail.clone())
        });
    }

    fn row(
        &self,
        session: &SalvageSession,
        draft: Option<&PendingSession>,
        members: &[Member],
        busy: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let id = session.id.clone();
        let session_edit = session.clone();
        let remove_id = id.clone();
        let cm_type = session.cm_type;
        let can_manage = can_manage_salvage(session, &self.member_id, members);
        let actions = match draft {
            Some(draft) => match &draft.error {
                Some(error) => {
                    let session = session.clone();
                    div().child(
                        Button::new(format!("salvage-retry-{id}"))
                            .ghost()
                            .small()
                            .icon(IconName::RefreshCw)
                            .accessibility_label("Réessayer l’enregistrement")
                            .tooltip(format!("Réessayer · {error}"))
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.send(SalvageChange::Create(session.clone()), cx)
                            })),
                    )
                }
                None => div().child(muted("Sauvegarde…")),
            },
            None if session.status == SalvageStatus::Closed || !can_manage => div(),
            None => div()
                .flex()
                .gap_1()
                .child(
                    crate::theme::edit_button(format!("salvage-edit-{id}"), "Modifier la session")
                        .small()
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.open_editor(Some(session_edit.clone()), window, cx);
                        })),
                )
                .child(
                    crate::theme::delete_button(
                        format!("salvage-delete-{id}"),
                        "Supprimer la session",
                    )
                    .small()
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.delete(remove_id.clone(), window, cx);
                    })),
                ),
        };
        row()
            .id(format!("salvage-session-{id}"))
            .hover(|row| row.bg(rgba(0xffffff09)))
            .when(draft.is_none(), |row| {
                row.cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_detail(id.clone(), window, cx);
                    }))
            })
            .children([
                cell(0).child(date_label(session)),
                text_cell(1, session.crew.join(", ")),
                text_cell(2, quantity(session.rmc_scu)),
                text_cell(3, quantity(session.cm_scu)),
                cell(4).child(
                    div()
                        .id("cm-type")
                        .truncate()
                        .tooltip(move |window, cx| Tooltip::new(cm_type.label()).build(window, cx))
                        .child(match cm_type {
                            CmType::Rubble => "Débris",
                            CmType::Pieces => "Morceaux",
                            CmType::Salvage => "Récupération",
                        }),
                ),
                text_cell(5, quantity(session.refined())),
                text_cell(6, auec_number(rounded_amount(session.gross()))),
                text_cell(7, auec_number(rounded_amount(-session.costs))),
                text_cell(8, auec_number(rounded_amount(session.net()))),
                text_cell(9, auec_number(rounded_amount(session.share()))),
            ])
            .child(
                cell(10)
                    .text_color(rgb(session.status.color()))
                    .child(session.status.label()),
            )
            .child(cell(11).child(actions))
    }
}

impl Render for Salvage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let data = self.data.read(cx);
        let members = data
            .members
            .as_ref()
            .map_or(&[][..], |snapshot| snapshot.rows.as_slice());
        let sessions = data
            .salvage
            .as_ref()
            .map_or(&[][..], |snapshot| snapshot.rows.as_slice());
        let mut rows: Vec<_> = sessions
            .iter()
            .map(|session| (session, None))
            .chain(
                self.drafts
                    .iter()
                    .filter(|draft| {
                        !sessions
                            .iter()
                            .any(|session| session.id == draft.session.id)
                    })
                    .map(|draft| (&draft.session, Some(draft))),
            )
            .filter(|(session, _)| self.filter.is_none_or(|status| status == session.status))
            .collect();
        rows.sort_by(|(a, _), (b, _)| b.date.cmp(&a.date));
        table_sort::sort(
            cx,
            Table::Salvage,
            &mut rows,
            |(session, _), column| match column {
                0 => session.day().map_or(Key::Missing, Key::Day),
                1 => Key::text(session.crew.join(", ")),
                2 => Key::float(session.rmc_scu),
                3 => Key::float(session.cm_scu),
                4 => Key::text(session.cm_type.label()),
                5 => Key::float(session.refined()),
                6 => Key::float(session.gross()),
                7 => Key::float(-session.costs),
                8 => Key::float(session.net()),
                9 => Key::float(session.share()),
                10 => Key::text(session.status.label()),
                _ => unreachable!(),
            },
        );
        let busy = data.reading || data.saving;
        let view = cx.weak_entity();
        let filters = std::iter::once((None, "Tous les statuts".to_owned()))
            .chain(SalvageStatus::ALL.map(|status| (Some(status), status.label().to_owned())))
            .collect();
        let stats = [
            (
                "Bénéfice total (clôturé)",
                money(
                    sessions
                        .iter()
                        .filter(|s| s.status == SalvageStatus::Closed)
                        .map(SalvageSession::net)
                        .sum(),
                ),
            ),
            (
                "Total récolté (RMC + CM)",
                format!(
                    "{} SCU",
                    quantity(
                        sessions
                            .iter()
                            .fold(0.0, |total, s| total + (s.rmc_scu + s.cm_scu))
                    )
                ),
            ),
            (
                "Sessions actives",
                sessions
                    .iter()
                    .filter(|s| s.status != SalvageStatus::Closed)
                    .count()
                    .to_string(),
            ),
            (
                "En attente de vente",
                money(
                    sessions
                        .iter()
                        .filter(|s| s.status == SalvageStatus::Ready)
                        .map(SalvageSession::gross)
                        .sum(),
                ),
            ),
        ];
        div()
            .id("salvage-scroll")
            .flex()
            .flex_col()
            .gap_3()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(muted("Volumes en SCU · Montants en aUEC"))
            .children(
                self.error
                    .as_ref()
                    .or(data.error.as_ref())
                    .map(|error| data_error("salvage-error", error.clone())),
            )
            .child(div().flex().gap_3().children(stats.map(|(label, value)| {
                card()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(heading(value).text_size(px(20.0)))
                    .child(muted(label))
            })))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(
                        Button::new("salvage-create")
                            .primary()
                            .label("+ Nouvelle session")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_editor(None, window, cx)
                            })),
                    )
                    .child(picker(
                        "salvage-filter",
                        self.filter,
                        filters,
                        false,
                        move |status, cx| {
                            let _ = view.update(cx, |this, cx| {
                                this.filter = status;
                                cx.notify();
                            });
                        },
                    ))
                    .child(div().flex_1())
                    .child(
                        Button::new("salvage-refresh")
                            .ghost()
                            .label("Actualiser")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.error = None;
                                this.data.update(cx, |data, cx| data.load(true, cx));
                                cx.notify();
                            })),
                    ),
            )
            .child(
                card()
                    .id("salvage-history")
                    .min_w_0()
                    .w_full()
                    .flex_shrink_0()
                    .p_0()
                    .gap_0()
                    .child(
                        row()
                            .bg(rgb(crate::theme::TABLE_HEAD))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(HEADING))
                            .children(
                                [
                                    "Date",
                                    "Équipage",
                                    "RMC",
                                    "CM",
                                    "Type CM",
                                    "Raffiné",
                                    "Brut",
                                    "Coûts",
                                    "Net",
                                    "Part/joueur",
                                    "Statut",
                                    "Actions",
                                ]
                                .into_iter()
                                .enumerate()
                                .map(|(index, label)| {
                                    cell(index).child(table_sort::header(
                                        cx,
                                        Table::Salvage,
                                        index,
                                        label,
                                    ))
                                }),
                            ),
                    )
                    .children(
                        rows.iter()
                            .map(|(session, draft)| self.row(session, *draft, members, busy, cx)),
                    )
                    .when(rows.is_empty(), |table| {
                        table.child(
                            muted(if data.reading {
                                "Chargement des sessions…"
                            } else {
                                "Aucune session."
                            })
                            .p_3(),
                        )
                    }),
            )
    }
}

struct SalvageEditor {
    data: Entity<Corporation>,
    parent: WeakEntity<Salvage>,
    original: Option<SalvageSession>,
    member_id: String,
    date: Entity<DatePickerState>,
    crew: Vec<String>,
    crew_ids: BTreeMap<String, String>,
    external_participant: Entity<InputState>,
    cm_type: CmType,
    rmc: Entity<InputState>,
    cm: Entity<InputState>,
    rmc_price: Entity<InputState>,
    cm_price: Entity<InputState>,
    costs: Entity<InputState>,
    refinery: Entity<InputState>,
    seller: String,
    loading_prices: bool,
    error: Option<String>,
    _subscriptions: [Subscription; 2],
}

impl SalvageEditor {
    fn new(
        data: Entity<Corporation>,
        parent: WeakEntity<Salvage>,
        original: Option<SalvageSession>,
        member_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let date = original
            .as_ref()
            .and_then(SalvageSession::day)
            .unwrap_or_else(|| ZonedDateTime::now().date());
        let date = cx.new(|cx| {
            let mut input = DatePickerState::new(window, cx)
                .first_day_of_week(Weekday::Monday)
                .date_format("%d/%m/%Y");
            input.set_date(date, window, cx);
            input
        });
        let initial = original.as_ref();
        let [rmc, cm, rmc_price, cm_price, costs, refinery] = [
            initial.map(|s| quantity(s.rmc_scu)).unwrap_or_default(),
            initial.map(|s| quantity(s.cm_scu)).unwrap_or_default(),
            initial.map(|s| quantity(s.price_rmc)).unwrap_or_default(),
            initial.map(|s| quantity(s.price_cm)).unwrap_or_default(),
            initial.map_or_else(|| "0".into(), |s| quantity(s.costs)),
            initial
                .map(|s| s.refinery_location.clone())
                .unwrap_or_default(),
        ]
        .map(|value| cx.new(|cx| InputState::new(window, cx).default_value(value)));
        let crew = initial.map(|s| s.crew.clone()).unwrap_or_default();
        let crew_ids = initial
            .map(|session| {
                crew.iter()
                    .filter_map(|handle| {
                        session
                            .crew_ids
                            .get(handle)
                            .map(|id| (handle.clone(), id.clone()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let external_participant =
            cx.new(|cx| InputState::new(window, cx).placeholder("Pseudo externe"));
        let external_subscription = cx.subscribe_in(
            &external_participant,
            window,
            |this, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } => this.add_external(window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            },
        );
        let data_subscription = cx.observe(&data, |_: &mut Self, _, cx| cx.notify());
        Self {
            data,
            parent,
            crew,
            crew_ids,
            external_participant,
            date,
            cm_type: initial.map(|s| s.cm_type).unwrap_or_default(),
            member_id,
            seller: initial
                .map(|s| s.seller.trim().to_owned())
                .unwrap_or_default(),
            original,
            rmc,
            cm,
            rmc_price,
            cm_price,
            costs,
            refinery,
            loading_prices: false,
            error: None,
            _subscriptions: [data_subscription, external_subscription],
        }
    }

    fn members<'a>(&self, cx: &'a App) -> &'a [Member] {
        self.data
            .read(cx)
            .members
            .as_ref()
            .map(|snapshot| snapshot.rows.as_slice())
            .unwrap_or_default()
    }

    fn selected_handle(&self, member: &Member) -> Option<&str> {
        crew_handle(&self.crew, &self.crew_ids, member)
    }

    fn can_edit(&self, cx: &App) -> bool {
        let Some(original) = &self.original else {
            return true;
        };
        self.data
            .read(cx)
            .salvage
            .as_ref()
            .and_then(|snapshot| snapshot.rows.iter().find(|row| row.id == original.id))
            .is_some_and(|session| {
                session.status != SalvageStatus::Closed
                    && can_manage_salvage(session, &self.member_id, self.members(cx))
            })
    }

    fn add_participant(&mut self, handle: &str, id: String) {
        if self.crew_ids.values().any(|selected| selected == &id) {
            return;
        }
        // A historical label can now belong to a different member.
        if self
            .crew
            .iter()
            .any(|name| name.eq_ignore_ascii_case(handle))
        {
            self.error = Some(format!(
                "Le pseudo {handle} est déjà utilisé par un autre participant de cet équipage."
            ));
            return;
        }
        self.crew.push(handle.to_owned());
        self.crew_ids.insert(handle.to_owned(), id);
    }

    fn add_member(&mut self, member: &Member) {
        if self.selected_handle(member).is_none() {
            self.add_participant(&member.handle, member.id.clone());
        }
    }

    fn remove_participant(&mut self, handle: &str) {
        self.crew.retain(|selected| selected != handle);
        self.crew_ids.remove(handle);
        self.error = None;
        if self.seller.eq_ignore_ascii_case(handle) {
            self.seller.clear();
        }
    }

    fn seller_options<'a>(&'a self, cx: &'a App) -> impl Iterator<Item = &'a str> {
        self.members(cx)
            .iter()
            .filter_map(|member| self.selected_handle(member))
    }

    fn selected_seller(&self, cx: &App) -> String {
        self.seller_options(cx)
            .find(|handle| self.seller.eq_ignore_ascii_case(handle))
            .unwrap_or_default()
            .to_owned()
    }

    fn add_external(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.data.read(cx).reading || self.data.read(cx).saving || !self.can_edit(cx) {
            return;
        }
        let value = self.external_participant.read(cx).value();
        let handle = value.trim();
        if handle.is_empty() {
            return;
        }
        let members = self.members(cx);
        let Some(id) = manual_player(handle, members) else {
            self.error = Some("Saisis un seul pseudo externe à la fois.".into());
            cx.notify();
            return;
        };
        self.error = None;
        if let Some(member) = members.iter().find(|member| member.id == id) {
            self.add_member(member);
        } else {
            self.add_participant(handle, id);
        }
        self.external_participant.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.focus_handle(cx).focus(window, cx);
        });
        cx.notify();
    }

    fn fill_prices(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.loading_prices = true;
        self.error = None;
        let window = window.window_handle();
        let work = cx.background_spawn(async { sale_prices() });
        cx.spawn(async move |editor, cx| {
            let result = work.await;
            let _ = cx.update_window(window, |_, window, cx| {
                let _ = editor.update(cx, |this, cx| {
                    this.loading_prices = false;
                    match result {
                        Ok((rmc, cm)) => {
                            for (input, value) in [(&this.rmc_price, rmc), (&this.cm_price, cm)] {
                                if let Some(value) = value {
                                    input.update(cx, |input, cx| {
                                        input.set_value(quantity(value), window, cx)
                                    });
                                }
                            }
                        }
                        Err(error) => this.error = Some(error),
                    }
                    cx.notify();
                });
            });
        })
        .detach();
        cx.notify();
    }

    fn read_form(&self, cx: &App) -> Result<SalvageSession, String> {
        if !self.external_participant.read(cx).value().trim().is_empty() {
            return Err("Clique sur + pour ajouter le pseudo externe saisi.".into());
        }
        let date = self
            .date
            .read(cx)
            .date_time()
            .start()
            .map(|value| value.date())
            .ok_or("Choisis une date.")?;
        if self.crew.is_empty() {
            return Err("Sélectionne au moins un membre de l’équipage.".into());
        }
        let number = |input: &Entity<InputState>, field: &str| {
            let value = input.read(cx).value();
            parse_nonnegative(&value).ok_or_else(|| format!("Valeur invalide pour {field}."))
        };
        let mut crew_ids = self.crew_ids.clone();
        for member in self.members(cx) {
            if let Some(handle) = self.selected_handle(member) {
                crew_ids
                    .entry(handle.to_owned())
                    .or_insert_with(|| member.id.clone());
            }
        }
        let session = SalvageSession {
            id: self.original.as_ref().map_or_else(
                || format!("sv_{}", uuid::Uuid::new_v4()),
                |session| session.id.clone(),
            ),
            date: format!("{date}T00:00:00.000Z"),
            crew: self.crew.clone(),
            crew_ids,
            rmc_scu: number(&self.rmc, "la quantité de RMC")?,
            cm_scu: number(&self.cm, "la quantité de CM")?,
            cm_type: self.cm_type,
            price_rmc: number(&self.rmc_price, "le prix du RMC")?,
            price_cm: number(&self.cm_price, "le prix du CM")?,
            costs: number(&self.costs, "les coûts")?,
            status: self
                .original
                .as_ref()
                .map(|session| session.status)
                .unwrap_or_default(),
            refinery_location: self.refinery.read(cx).value().trim().to_owned(),
            seller: self.selected_seller(cx),
            created_at: self.original.as_ref().map_or_else(
                || Timestamp::now().to_string(),
                |session| session.created_at.clone(),
            ),
            revision: None,
        };
        if !session.gross().is_finite() || !session.net().is_finite() {
            return Err("La valeur de la session est trop élevée.".into());
        }
        Ok(session)
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.data.read(cx).reading || self.data.read(cx).saving || !self.can_edit(cx) {
            return;
        }
        let session = match self.read_form(cx) {
            Ok(session) => session,
            Err(error) => {
                self.error = Some(error);
                cx.notify();
                return;
            }
        };
        if self.original.is_none() {
            let result = self
                .parent
                .update(cx, |parent, cx| parent.enqueue(session, cx));
            if let Ok(Err(error)) = result {
                self.error = Some(error);
                cx.notify();
            } else {
                window.close_sheet(cx);
            }
            return;
        }
        self.error = None;
        let view = cx.weak_entity();
        let window = window.window_handle();
        self.data.update(cx, |data, cx| {
            data.change_salvage(
                SalvageChange::Edit(session),
                move |result, cx| {
                    cx.defer(move |cx| {
                        if view.upgrade().is_none() {
                            return;
                        }
                        match result {
                            Ok(()) => {
                                let _ = cx
                                    .update_window(window, |_, window, cx| window.close_sheet(cx));
                            }
                            Err(error) => {
                                let _ = view.update(cx, |this, cx| {
                                    this.error = Some(error);
                                    cx.notify();
                                });
                            }
                        }
                    });
                },
                cx,
            );
        });
        cx.notify();
    }

    fn seller_picker(&self, busy: bool, cx: &Context<Self>) -> Div {
        let mut choices = vec![(String::new(), "Aucun vendeur".into())];
        choices.extend(
            self.seller_options(cx)
                .map(|handle| (handle.into(), handle.into())),
        );
        let disabled = busy || choices.len() == 1;
        let editor = cx.weak_entity();
        div()
            .flex_1()
            .min_w_0()
            .child(muted("Vendeur"))
            .child(picker(
                "salvage-seller",
                self.selected_seller(cx),
                choices,
                disabled,
                move |seller, cx| {
                    let _ = editor.update(cx, |this, cx| {
                        this.seller = seller;
                        cx.notify();
                    });
                },
            ))
    }

    fn crew_picker(&self, busy: bool, cx: &Context<Self>) -> Div {
        let members = self.members(cx);
        let has_external_pseudo = !self.external_participant.read(cx).value().trim().is_empty();
        let choices: Vec<_> = members
            .iter()
            .map(|member| (member, self.selected_handle(member)))
            .collect();
        let others = self.crew.iter().filter(|handle| {
            !choices
                .iter()
                .any(|(_, selected)| *selected == Some(handle.as_str()))
        });
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(muted("Équipage"))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .children(choices.iter().map(|(member, selected)| {
                        let selected = selected.is_some();
                        let member = (*member).clone();
                        Button::new(format!("salvage-crew-{}", member.id))
                            .ghost()
                            .when(selected, |button| button.bg(rgba(0x35c8ff2b)))
                            .toggled(selected)
                            .label(member.display_name.clone())
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(handle) =
                                    this.selected_handle(&member).map(str::to_owned)
                                {
                                    this.remove_participant(&handle);
                                } else {
                                    this.add_member(&member);
                                }
                                cx.notify();
                            }))
                    }))
                    .when(!members.is_empty(), |row| {
                        row.child(
                            Button::new("salvage-crew-all")
                                .ghost()
                                .label("Tous")
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    for member in this.members(cx) {
                                        this.add_member(member);
                                    }
                                    cx.notify();
                                })),
                        )
                    })
                    .children(others.map(|handle| {
                        let handle = handle.clone();
                        Button::new(format!("salvage-crew-other-{handle}"))
                            .ghost()
                            .small()
                            .bg(rgba(0x35c8ff2b))
                            .label(handle.clone())
                            .icon(IconName::Close)
                            .accessibility_label(format!("Retirer {handle} de l’équipage"))
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.remove_participant(&handle);
                                cx.notify();
                            }))
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap_1()
                            .child(
                                Input::new(&self.external_participant)
                                    .small()
                                    .w(px(132.0))
                                    .accessibility_id("salvage.external-participant")
                                    .disabled(busy),
                            )
                            .child(
                                Button::new("salvage-crew-add-external")
                                    .outline()
                                    .small()
                                    .icon(IconName::Plus)
                                    .accessibility_label("Ajouter un participant externe")
                                    .tooltip("Ajouter un participant externe")
                                    .disabled(busy || !has_external_pseudo)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.add_external(window, cx);
                                    })),
                            ),
                    ),
            )
    }
}

impl Render for SalvageEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let data = self.data.read(cx);
        let can_edit = self.can_edit(cx);
        let busy = data.reading || data.saving || !can_edit;
        let view = cx.weak_entity();
        div()
            .id("salvage-editor")
            .flex()
            .flex_col()
            .gap_3()
            .min_h_0()
            .overflow_y_scroll()
            .when(!can_edit, |panel| {
                panel.child(muted("Cette session ne peut plus être modifiée."))
            })
            .children(
                self.error
                    .as_ref()
                    .map(|error| data_error("salvage-edit-error", error.clone())),
            )
            .child(
                div()
                    .child(muted("Date"))
                    .child(DatePicker::new(&self.date).w_full().disabled(busy)),
            )
            .child(self.crew_picker(busy, cx))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(field("RMC (SCU)", &self.rmc, busy))
                    .child(field("CM (SCU)", &self.cm, busy)),
            )
            .child(
                div().child(muted("Type de CM")).child(picker(
                    "salvage-cm-type",
                    self.cm_type,
                    CmType::ALL
                        .map(|value| {
                            (
                                value,
                                format!("{} ({} %)", value.label(), value.yield_pct()),
                            )
                        })
                        .into(),
                    busy,
                    move |value, cx| {
                        let _ = view.update(cx, |this, cx| {
                            this.cm_type = value;
                            cx.notify();
                        });
                    },
                )),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(field(
                        "Prix RMC (aUEC/SCU)",
                        &self.rmc_price,
                        busy || self.loading_prices,
                    ))
                    .child(field(
                        "Prix CM raffiné (aUEC/SCU)",
                        &self.cm_price,
                        busy || self.loading_prices,
                    ))
                    .child(field("Coûts (aUEC)", &self.costs, busy)),
            )
            .child(
                Button::new("salvage-prices")
                    .ghost()
                    .label(if self.loading_prices {
                        "Chargement des prix UEX…"
                    } else {
                        "Remplir les prix UEX"
                    })
                    .disabled(busy || self.loading_prices)
                    .on_click(cx.listener(|this, _, window, cx| this.fill_prices(window, cx))),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(field("Lieu de raffinage", &self.refinery, busy))
                    .child(self.seller_picker(busy, cx)),
            )
            .child(
                Button::new("salvage-save")
                    .primary()
                    .disabled(busy || self.loading_prices)
                    .label(if self.original.is_some() {
                        "Enregistrer"
                    } else {
                        "Créer la session"
                    })
                    .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
            )
    }
}

struct SalvageDetail {
    id: String,
    data: Entity<Corporation>,
    member_id: String,
    error: Option<String>,
    _subscription: Subscription,
}

impl SalvageDetail {
    fn confirm_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let data = self.data.read(cx);
        let Some(session) = data
            .salvage
            .as_ref()
            .and_then(|snapshot| snapshot.rows.iter().find(|session| session.id == self.id))
        else {
            return;
        };
        let Some(revision) = session.revision.clone() else {
            self.error = Some(
                "Mets à jour le serveur backend et actualise les sessions avant de clôturer."
                    .into(),
            );
            cx.notify();
            return;
        };
        let Some(amount) = parse_amount(&session.net().round().to_string()) else {
            self.error =
                Some("Le bénéfice net doit être positif et représentable en aUEC entiers.".into());
            cx.notify();
            return;
        };
        let sellers: Vec<_> = data
            .members
            .as_ref()
            .into_iter()
            .flat_map(|snapshot| &snapshot.rows)
            .filter_map(|member| {
                crew_handle(&session.crew, &session.crew_ids, member)
                    .map(|handle| (member.id.clone(), handle.to_owned()))
            })
            .collect();
        let seller = sellers
            .iter()
            .find(|(_, handle)| handle.eq_ignore_ascii_case(session.seller.trim()))
            .cloned();
        let detail = cx.weak_entity();
        let id = self.id.clone();
        let data = self.data.clone();
        let dialog = cx.new(|_| CloseSalvage {
            id,
            data,
            detail,
            revision,
            amount,
            sellers,
            seller_id: seller
                .as_ref()
                .map(|(id, _)| id.clone())
                .unwrap_or_default(),
            recorded_seller: seller.map(|(_, handle)| handle),
            submitting: false,
        });
        self.error = None;
        window.open_dialog(cx, move |popup, _, _| {
            popup
                .title(heading("Clôturer la session"))
                .overlay_closable(false)
                .keyboard(false)
                .close_button(false)
                .child(dialog.clone())
        });
        cx.notify();
    }

    fn change_status(&mut self, status: SalvageStatus, cx: &mut Context<Self>) {
        self.error = None;
        let view = cx.weak_entity();
        let id = self.id.clone();
        self.data.update(cx, |data, cx| {
            data.change_salvage(
                SalvageChange::Status(id, status),
                move |result, cx| {
                    if let Err(error) = result {
                        cx.defer(move |cx| {
                            let _ = view.update(cx, |this, cx| {
                                this.error = Some(error);
                                cx.notify();
                            });
                        });
                    }
                },
                cx,
            );
        });
        cx.notify();
    }
}

impl Render for SalvageDetail {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let data = self.data.read(cx);
        let Some(session) = data
            .salvage
            .as_ref()
            .and_then(|snapshot| snapshot.rows.iter().find(|session| session.id == self.id))
        else {
            return muted("Cette session n’est plus disponible.").into_any_element();
        };
        let busy = data.reading || data.saving;
        let can_change = session.status != SalvageStatus::Closed
            && data.members.as_ref().is_some_and(|snapshot| {
                can_manage_salvage(session, &self.member_id, &snapshot.rows)
            });
        div()
            .id("salvage-detail")
            .flex()
            .flex_col()
            .gap_3()
            .min_h_0()
            .overflow_y_scroll()
            .child(heading(date_label(session)))
            .children(
                self.error
                    .as_ref()
                    .map(|error| data_error("salvage-detail-error", error.clone())),
            )
            .children(
                [
                    ("Équipage", session.crew.join(", ")),
                    (
                        "RMC",
                        format!(
                            "{} SCU × {}",
                            quantity(session.rmc_scu),
                            money(session.price_rmc)
                        ),
                    ),
                    (
                        "CM",
                        format!(
                            "{} · {} SCU → {} SCU raffinés ({} %) × {}",
                            session.cm_type.label(),
                            quantity(session.cm_scu),
                            quantity(session.refined()),
                            session.cm_type.yield_pct(),
                            money(session.price_cm)
                        ),
                    ),
                    ("Valeur brute", money(session.gross())),
                    ("Coûts", money(-session.costs)),
                    ("Bénéfice net", money(session.net())),
                ]
                .map(|(label, value)| detail_row(label, value)),
            )
            .when(!session.refinery_location.is_empty(), |panel| {
                panel.child(detail_row("Raffinage", session.refinery_location.clone()))
            })
            .when(!session.seller.is_empty(), |panel| {
                panel.child(detail_row("Vendeur", session.seller.clone()))
            })
            .child(heading(format!(
                "Répartition · {} joueur(s)",
                session.crew.len()
            )))
            .children(
                session
                    .crew
                    .iter()
                    .map(|name| detail_row(name.clone(), money(session.share()))),
            )
            .child(detail_row("Statut", session.status.label().to_owned()))
            .when(can_change, |panel| {
                panel.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .children(SalvageStatus::OPEN.map(|status| {
                            Button::new(status.label())
                                .ghost()
                                .label(status.label())
                                .toggled(session.status == status)
                                .disabled(busy || session.status == status)
                                .on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.change_status(status, cx)
                                    }),
                                )
                        }))
                        .child(
                            Button::new("salvage-close")
                                .danger()
                                .label("Clôturer")
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.confirm_close(window, cx)
                                })),
                        ),
                )
            })
            .into_any_element()
    }
}

struct CloseSalvage {
    id: String,
    data: Entity<Corporation>,
    detail: WeakEntity<SalvageDetail>,
    revision: String,
    amount: i64,
    sellers: Vec<(String, String)>,
    seller_id: String,
    recorded_seller: Option<String>,
    submitting: bool,
}

impl CloseSalvage {
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.submitting || self.seller_id.is_empty() {
            return;
        }
        self.submitting = true;
        let change = SalvageChange::Close {
            id: self.id.clone(),
            revision: self.revision.clone(),
            seller_id: self.seller_id.clone(),
        };
        let detail = self.detail.clone();
        let corporation = self.data.downgrade();
        let dialog = cx.weak_entity();
        let window = window.window_handle();
        self.data.update(cx, |data, cx| {
            data.change_salvage(
                change,
                move |result, cx| {
                    cx.defer(move |cx| {
                        if dialog.upgrade().is_some() {
                            let _ =
                                cx.update_window(window, |_, window, cx| window.close_dialog(cx));
                        }
                        if let Err(error) = result {
                            let _ = detail.update(cx, |this, cx| {
                                this.error = Some(error);
                                cx.notify();
                            });
                            let _ = corporation.update(cx, |data, cx| data.load(true, cx));
                        }
                    });
                },
                cx,
            );
        });
        cx.notify();
    }
}

impl Render for CloseSalvage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.weak_entity();
        let mut choices = vec![(String::new(), "Choisir un vendeur".into())];
        choices.extend(self.sellers.iter().cloned());
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                "La clôture est définitive. Le bénéfice sera crédité à l’équipage dans Tricount.",
            )
            .child(detail_row("Bénéfice net", auec(self.amount)))
            .when_some(self.recorded_seller.clone(), |panel, handle| {
                panel.child(detail_row("Vendeur", handle))
            })
            .when(self.recorded_seller.is_none(), |panel| {
                panel.child(picker(
                    "salvage-close-seller",
                    self.seller_id.clone(),
                    choices,
                    self.submitting || self.sellers.is_empty(),
                    move |seller, cx| {
                        let _ = view.update(cx, |this, cx| {
                            this.seller_id = seller;
                            cx.notify();
                        });
                    },
                ))
            })
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("salvage-close-cancel")
                            .ghost()
                            .label("Annuler")
                            .disabled(self.submitting)
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("salvage-close-confirm")
                            .danger()
                            .label("Confirmer la clôture")
                            .disabled(self.submitting || self.seller_id.is_empty())
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    ),
            )
    }
}

fn picker<T: Clone + PartialEq + 'static>(
    id: &'static str,
    selected: T,
    choices: Vec<(T, String)>,
    busy: bool,
    apply: impl Fn(T, &mut App) + Clone + 'static,
) -> impl IntoElement {
    let current = choices
        .iter()
        .find(|(value, _)| value == &selected)
        .map(|(_, label)| label.clone())
        .unwrap_or_default();
    Button::new(id)
        .ghost()
        .label(current)
        .dropdown_caret(true)
        .disabled(busy)
        .dropdown_menu(move |mut menu, _, _| {
            for (value, label) in &choices {
                let choice = value.clone();
                let apply = apply.clone();
                menu = menu.item(
                    PopupMenuItem::new(label.clone())
                        .checked(choice == selected)
                        .on_click(move |_, _, cx| apply(choice.clone(), cx)),
                );
            }
            menu
        })
}

fn field(label: &'static str, input: &Entity<InputState>, busy: bool) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .child(muted(label))
        .child(Input::new(input).w_full().disabled(busy))
}

fn parse_nonnegative(text: &str) -> Option<f64> {
    let text = text.trim();
    let value = if text.is_empty() {
        0.0
    } else {
        text.replace(',', ".").parse::<f64>().ok()?
    };
    (value.is_finite() && value >= 0.0).then_some(value)
}

fn quantity(value: f64) -> String {
    value.to_string().replace('.', ",")
}

fn money(value: f64) -> String {
    auec(rounded_amount(value))
}

fn rounded_amount(value: f64) -> i128 {
    // Match Math.round for the negative half-unit case as well.
    (value + 0.5).floor() as i128
}

fn date_label(session: &SalvageSession) -> String {
    session
        .day()
        .map_or_else(|| "—".into(), |date| date.strftime("%d/%m/%Y").to_string())
}

fn row() -> Div {
    div()
        .flex()
        .w_full()
        .items_center()
        .gap_1()
        .px_2()
        .text_sm()
        .py_2()
        .border_b_1()
        .border_color(rgba(BORDER))
}

fn cell(index: usize) -> Div {
    let weight = match index {
        0 => return div().w(px(76.0)).flex_shrink_0(),
        11 => return div().w(px(88.0)).flex_shrink_0(),
        1 => 1.65,
        2 | 3 => 0.65,
        4 => 1.15,
        5 => 0.8,
        9 | 10 => 1.2,
        _ => 1.0,
    };
    div().min_w_0().flex_basis(px(0.0)).flex_grow(weight)
}

fn text_cell(index: usize, value: String) -> Div {
    let value = SharedString::from(value);
    cell(index).child(
        div()
            .id(index)
            .truncate()
            .child(value.clone())
            .tooltip(move |window, cx| Tooltip::new(value.clone()).build(window, cx)),
    )
}

fn detail_row(label: impl Into<SharedString>, value: String) -> Div {
    div()
        .flex()
        .justify_between()
        .gap_3()
        .py_1()
        .border_b_1()
        .border_color(rgba(BORDER))
        .child(muted(label))
        .child(div().text_right().child(value))
}
