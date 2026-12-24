use std::collections::{BTreeSet, HashMap};

use gpui_kit::{
    base::Disableable,
    component::{
        IconName, Sizable,
        button::{Button, ButtonVariants},
        input::{Input, InputEvent, InputState},
        menu::{DropdownMenu, PopupMenuItem},
    },
    prelude::FluentBuilder,
    *,
};
use jiff::Timestamp;

use crate::table_sort::{self, Key, Table};
use crate::{
    backend::Member,
    corporation::{Corporation, local_date, parse_time},
    dashboard::{data_error, muted},
    expense_queue::ExpenseQueue,
    expenses::{
        Expense, ExpenseChange, ExpenseKind, Settlement, auec, balances, is_guest, manual_player,
        name, parse_amount, settlements,
    },
    theme::{BORDER, HEADING, card, heading},
};

struct PendingExpense {
    expense: Expense,
    error: Option<String>,
}

pub struct Tricount {
    data: Entity<Corporation>,
    member_id: String,
    queue: Result<ExpenseQueue, String>,
    drafts: Vec<PendingExpense>,
    label: Entity<InputState>,
    amount: Entity<InputState>,
    external_participant: Entity<InputState>,
    kind: ExpenseKind,
    payer: Option<String>,
    participant_overrides: HashMap<String, bool>,
    guests: Vec<(String, String)>,
    receipts_open: bool,
    error: Option<String>,
    _subscriptions: [Subscription; 4],
}

impl Tricount {
    #[cfg(windows)]
    pub(crate) fn editing(&self, cx: &App) -> bool {
        !self.guests.is_empty()
            || !self.participant_overrides.is_empty()
            || [&self.label, &self.amount, &self.external_participant]
                .iter()
                .any(|field| !field.read(cx).value().is_empty())
    }

    pub fn new(
        data: Entity<Corporation>,
        endpoint: &str,
        member_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let queue = ExpenseQueue::open(endpoint, &member_id).map_err(|error| error.to_string());
        let (drafts, error) = match queue
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|queue| queue.load().map_err(|error| error.to_string()))
        {
            Ok((mut expenses, unreadable)) => {
                expenses.sort_by(|a, b| b.created_at.cmp(&a.created_at));
                (
                    expenses
                        .into_iter()
                        .map(|expense| PendingExpense {
                            expense,
                            error: Some("Confirmation en attente.".into()),
                        })
                        .collect(),
                    (unreadable > 0)
                        .then(|| format!("{unreadable} écriture(s) locale(s) illisible(s).")),
                )
            }
            Err(error) => (
                Vec::new(),
                Some(format!(
                    "Impossible de relire les écritures en attente. {error}"
                )),
            ),
        };
        let label = cx.new(|cx| InputState::new(window, cx).placeholder("Libellé"));
        let amount = cx.new(|cx| InputState::new(window, cx).placeholder("Montant (aUEC)"));
        let external_participant =
            cx.new(|cx| InputState::new(window, cx).placeholder("Pseudo externe"));
        let submit = |this: &mut Self,
                      _: &Entity<InputState>,
                      event: &InputEvent,
                      window: &mut Window,
                      cx: &mut Context<Self>| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.submit(window, cx);
            }
        };
        let label_subscription = cx.subscribe_in(&label, window, submit);
        let amount_subscription = cx.subscribe_in(&amount, window, submit);
        let guest_subscription = cx.subscribe_in(
            &external_participant,
            window,
            |this, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } => this.add_participant(window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            },
        );
        let data_subscription = cx.observe(&data, |this: &mut Self, data, cx| {
            if let Some(snapshot) = &data.read(cx).tricount {
                let confirmed: Vec<_> = this
                    .drafts
                    .iter()
                    .filter(|draft| {
                        snapshot
                            .entries
                            .rows
                            .iter()
                            .any(|expense| expense.id == draft.expense.id)
                    })
                    .map(|draft| draft.expense.id.clone())
                    .collect();
                for id in confirmed {
                    this.confirm(&id);
                }
            }
            cx.notify();
        });
        Self {
            data,
            member_id,
            queue,
            drafts,
            label,
            amount,
            external_participant,
            kind: ExpenseKind::Gain,
            payer: None,
            participant_overrides: HashMap::new(),
            guests: Vec::new(),
            receipts_open: false,
            error,
            _subscriptions: [
                label_subscription,
                amount_subscription,
                guest_subscription,
                data_subscription,
            ],
        }
    }

    fn payer_id<'a>(&'a self, members: &'a [Member]) -> Option<&'a str> {
        self.payer
            .as_deref()
            .filter(|id| members.iter().any(|member| member.id == *id))
            .or_else(|| {
                members
                    .iter()
                    .find(|member| member.id == self.member_id)
                    .map(|member| member.id.as_str())
            })
            .or_else(|| members.first().map(|member| member.id.as_str()))
    }

    fn members<'a>(&self, cx: &'a App) -> &'a [Member] {
        self.data
            .read(cx)
            .members
            .as_ref()
            .map(|snapshot| snapshot.rows.as_slice())
            .unwrap_or_default()
    }

    fn add_participant(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.data.read(cx).reading || self.data.read(cx).saving {
            return;
        }
        let value = self.external_participant.read(cx).value();
        let handle = value.trim();
        if handle.is_empty() {
            return;
        }
        let Some(id) = manual_player(handle, self.members(cx)) else {
            self.error = Some("Saisis un seul pseudo externe à la fois.".into());
            cx.notify();
            return;
        };
        if is_guest(&id) {
            if !self.guests.iter().any(|(guest, _)| guest == &id) {
                self.guests.push((id, handle.to_owned()));
            }
        } else {
            self.participant_overrides.insert(id, true);
        }
        self.external_participant.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.focus_handle(cx).focus(window, cx);
        });
        self.error = None;
        cx.notify();
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.data.read(cx).reading || self.data.read(cx).saving {
            return;
        }
        if !self.external_participant.read(cx).value().trim().is_empty() {
            self.error = Some("Clique sur + pour ajouter le pseudo externe saisi.".into());
            cx.notify();
            return;
        }
        let label = self.label.read(cx).value().trim().to_owned();
        let amount = parse_amount(&self.amount.read(cx).value());
        let members = self.members(cx);
        let payer = self.payer_id(members);
        let participant_ids: Vec<_> = members
            .iter()
            .filter(|member| {
                participant_is_selected(&self.participant_overrides, &member.id, payer)
            })
            .map(|member| &member.id)
            .chain(self.guests.iter().map(|(id, _)| id))
            .cloned()
            .collect();
        let Some((amount, payer)) = amount
            .zip(payer)
            .filter(|_| !label.is_empty() && !participant_ids.is_empty())
        else {
            self.error = Some("Renseigne un libellé, un montant entier positif en aUEC, la personne qui a payé ou reçu le gain et au moins un participant.".into());
            cx.notify();
            return;
        };
        let expense = Expense {
            id: format!("exp_{}", uuid::Uuid::new_v4()),
            label,
            amount: amount as f64,
            kind: self.kind,
            payer_id: payer.to_owned(),
            participant_ids,
            created_by: None,
            created_at: Timestamp::now().to_string(),
            guest_names: self.guests.iter().cloned().collect(),
        };
        let saved = self
            .queue
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|queue| queue.save(&expense).map_err(|error| error.to_string()));
        if let Err(error) = saved {
            self.error = Some(format!(
                "Impossible de conserver cette écriture sur ce poste. {error}"
            ));
            cx.notify();
            return;
        }
        self.drafts.insert(
            0,
            PendingExpense {
                expense: expense.clone(),
                error: None,
            },
        );
        self.participant_overrides.clear();
        self.guests.clear();
        for input in [&self.label, &self.amount, &self.external_participant] {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
        self.send(expense, cx);
    }

    fn send(&mut self, expense: Expense, cx: &mut Context<Self>) {
        let id = expense.id.clone();
        if let Some(draft) = self.drafts.iter_mut().find(|draft| draft.expense.id == id) {
            draft.error = None;
        }
        self.error = None;
        let view = cx.weak_entity();
        self.data.update(cx, |data, cx| {
            data.change_expense(
                ExpenseChange::Create(expense),
                move |outcome, cx| {
                    cx.defer(move |cx| {
                        let _ = view.update(cx, |this, cx| {
                            match outcome {
                                Ok(()) => this.confirm(&id),
                                Err(error) => {
                                    if let Some(draft) =
                                        this.drafts.iter_mut().find(|draft| draft.expense.id == id)
                                    {
                                        draft.error = Some(error);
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

    fn confirm(&mut self, id: &str) {
        if let Ok(queue) = &self.queue
            && let Err(error) = queue.remove(id)
        {
            self.error = Some(format!(
                "Écriture confirmée. Impossible de nettoyer son brouillon local. {error}"
            ));
            return;
        }
        self.drafts.retain(|draft| draft.expense.id != id);
    }

    fn delete(&self, id: String, label: &str, window: &mut Window, cx: &mut Context<Self>) {
        let answer = crate::confirmation::confirm(
            window,
            cx,
            "Supprimer cette entrée ?",
            Some(label),
            crate::confirmation::Action::Delete,
        );
        cx.spawn(async move |view, cx| {
            if answer.recv().await.is_ok() {
                let next = view.clone();
                let _ = view.update(cx, |this, cx| {
                    this.error = None;
                    this.data.update(cx, |data, cx| {
                        data.change_expense(
                            ExpenseChange::Delete(id),
                            move |outcome, cx| {
                                if let Err(error) = outcome {
                                    cx.defer(move |cx| {
                                        let _ = next.update(cx, |this, cx| {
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
                });
            }
        })
        .detach();
    }

    fn receive(&mut self, change: ExpenseChange, cx: &mut Context<Self>) {
        self.error = None;
        let view = cx.weak_entity();
        self.data.update(cx, |data, cx| {
            data.change_expense(
                change,
                move |outcome, cx| {
                    if let Err(error) = outcome {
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

    fn form(&self, members: &[Member], busy: bool, cx: &Context<Self>) -> Div {
        let is_gain = self.kind == ExpenseKind::Gain;
        let has_external_pseudo = !self.external_participant.read(cx).value().trim().is_empty();
        let payer = self.payer_id(members);
        card()
            .child(heading("Nouvelle entrée"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(self.kind_menu(cx))
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.label)
                                .w_full()
                                .accessibility_id("tricount.label")
                                .disabled(busy),
                        ),
                    )
                    .child(
                        div().w(px(148.0)).child(
                            Input::new(&self.amount)
                                .w_full()
                                .accessibility_id("tricount.amount")
                                .disabled(busy),
                        ),
                    )
                    .child(self.payer_menu(members, cx))
                    .child(
                        Button::new("tricount-add")
                            .primary()
                            .label("Ajouter")
                            .disabled(busy || members.is_empty())
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(muted(if is_gain {
                        "Crédité à"
                    } else {
                        "Partagé entre"
                    }))
                    .children(members.iter().map(|member| {
                        let id = member.id.clone();
                        let checked =
                            participant_is_selected(&self.participant_overrides, &id, payer);
                        Button::new(format!("tricount-pick-{id}"))
                            .ghost()
                            .when(checked, |button| button.bg(rgba(0x35c8ff2b)))
                            .label(member.display_name.clone())
                            .toggled(checked)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let payer = this.payer_id(this.members(cx));
                                let checked = participant_is_selected(
                                    &this.participant_overrides,
                                    &id,
                                    payer,
                                );
                                this.participant_overrides.insert(id.clone(), !checked);
                                cx.notify();
                            }))
                    }))
                    .child(
                        Button::new("tricount-pick-all")
                            .ghost()
                            .label("Tous")
                            .disabled(members.is_empty())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.participant_overrides = this
                                    .members(cx)
                                    .iter()
                                    .map(|member| (member.id.clone(), true))
                                    .collect();
                                cx.notify();
                            })),
                    )
                    .children(self.guests.iter().map(|(id, handle)| {
                        let id = id.clone();
                        Button::new(format!("tricount-guest-{id}"))
                            .ghost()
                            .small()
                            .bg(rgba(0x35c8ff2b))
                            .label(handle.clone())
                            .icon(IconName::Close)
                            .accessibility_label(format!("Retirer {handle} des participants"))
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.guests.retain(|(guest, _)| guest != &id);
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
                                div().w(px(132.0)).child(
                                    Input::new(&self.external_participant)
                                        .small()
                                        .w_full()
                                        .accessibility_id("tricount.external-participant")
                                        .disabled(busy),
                                ),
                            )
                            .child(
                                Button::new("tricount-add-participant")
                                    .outline()
                                    .small()
                                    .icon(IconName::Plus)
                                    .accessibility_label("Ajouter un participant externe")
                                    .tooltip("Ajouter un participant externe")
                                    .disabled(busy || !has_external_pseudo)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.add_participant(window, cx);
                                    })),
                            ),
                    ),
            )
    }

    fn kind_menu(&self, cx: &Context<Self>) -> impl IntoElement {
        let view = cx.weak_entity();
        let kind = self.kind;
        Button::new("tricount-type")
            .ghost()
            .dropdown_caret(true)
            .label(kind.label())
            .accessibility_label(format!("Type d’écriture · {}", kind.label()))
            .dropdown_menu(move |mut menu, _, _| {
                for choice in ExpenseKind::ALL {
                    let view = view.clone();
                    menu = menu.item(
                        PopupMenuItem::new(choice.label())
                            .checked(choice == kind)
                            .on_click(move |_, _, cx| {
                                let _ = view.update(cx, |this, cx| {
                                    this.kind = choice;
                                    cx.notify();
                                });
                            }),
                    );
                }
                menu
            })
    }

    fn payer_menu(&self, members: &[Member], cx: &Context<Self>) -> impl IntoElement {
        let view = cx.weak_entity();
        let payer = self.payer_id(members).map(str::to_owned);
        let action = if self.kind == ExpenseKind::Depense {
            "Payé par"
        } else {
            "Reçu par"
        };
        let chosen = payer.as_deref().map_or_else(
            || format!("{action}…"),
            |id| name(id, members, None).to_owned(),
        );
        let members: Vec<_> = members
            .iter()
            .map(|member| (member.id.clone(), member.display_name.clone()))
            .collect();
        Button::new("tricount-payer")
            .ghost()
            .dropdown_caret(true)
            .label(chosen.clone())
            .accessibility_label(format!("{action} · {chosen}"))
            .disabled(members.is_empty())
            .dropdown_menu(move |mut menu, _, _| {
                for (id, label) in &members {
                    let view = view.clone();
                    let checked = payer.as_ref() == Some(id);
                    let id = id.clone();
                    menu = menu.item(PopupMenuItem::new(label.clone()).checked(checked).on_click(
                        move |_, _, cx| {
                            let _ = view.update(cx, |this, cx| {
                                this.payer = Some(id.clone());
                                cx.notify();
                            });
                        },
                    ));
                }
                menu
            })
    }

    fn settlement_row(
        &self,
        transfer: &Settlement,
        description: String,
        revision: Option<&str>,
        busy: bool,
        cx: &Context<Self>,
    ) -> Div {
        let mut entry = div().flex().flex_col().gap_1().child(line(
            description,
            auec(transfer.amount),
            0x35c8ff,
        ));
        if let Some(revision) = revision.filter(|_| transfer.can_confirm(&self.member_id)) {
            let label = if transfer.to == self.member_id {
                "Règlement reçu"
            } else {
                "Valider le virement"
            };
            let from_id = transfer.from.to_owned();
            let to_id = transfer.to.to_owned();
            let amount = transfer.amount;
            let revision = revision.to_owned();
            entry = entry.child(
                div().flex().justify_end().child(
                    Button::new(format!("tricount-receive-{from_id}->{to_id}"))
                        .ghost()
                        .label(label)
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.receive(
                                ExpenseChange::Receive {
                                    from_id: from_id.clone(),
                                    to_id: to_id.clone(),
                                    amount,
                                    revision: revision.clone(),
                                },
                                cx,
                            );
                        })),
                ),
            );
        }
        entry
    }
}

impl Render for Tricount {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let data = self.data.read(cx);
        let members = self.members(cx);
        let snapshot = data.tricount.as_ref();
        let expenses = snapshot
            .map(|snapshot| snapshot.entries.rows.as_slice())
            .unwrap_or_default();
        let receipts = snapshot
            .map(|snapshot| snapshot.receipts.as_slice())
            .unwrap_or_default();
        let revision = snapshot.and_then(|snapshot| snapshot.revision.as_deref());
        let busy = data.reading || data.saving;
        let mut guests = HashMap::new();
        for expense in expenses {
            for (id, handle) in &expense.guest_names {
                guests.entry(id.as_str()).or_insert(handle.as_str());
            }
        }
        let player = |id: &str| name(id, members, guests.get(id).copied()).to_owned();
        let mut balances = balances(expenses, receipts);
        let settled_guests: BTreeSet<_> = balances
            .iter()
            .filter(|balance| balance.is_settled_guest())
            .map(|balance| balance.member_id)
            .collect();
        balances.retain(|balance| !settled_guests.contains(balance.member_id));
        let settlements = settlements(&balances);
        balances.sort_by_key(|balance| balance.amount);
        let spending: i128 = expenses
            .iter()
            .filter(|expense| expense.kind == ExpenseKind::Depense)
            .map(|expense| i128::from(expense.units()))
            .sum();
        let gains: i128 = expenses
            .iter()
            .filter(|expense| expense.kind == ExpenseKind::Gain)
            .map(|expense| i128::from(expense.units()))
            .sum();
        let mut rows: Vec<_> = self
            .drafts
            .iter()
            .filter(|draft| {
                !expenses
                    .iter()
                    .any(|expense| expense.id == draft.expense.id)
            })
            .map(|draft| (&draft.expense, Some(draft)))
            .chain(expenses.iter().map(|expense| (expense, None)))
            .collect();
        table_sort::sort(
            cx,
            Table::Expenses,
            &mut rows,
            |&(expense, _), column| match column {
                0 => Key::text(expense.kind.label()),
                1 => Key::text(expense.label.as_str()),
                2 => Key::integer(signed_amount(expense)),
                3 => Key::text(expense_payer(expense, members, &settled_guests)),
                4 => Key::text(expense_participants(expense, members, &settled_guests)),
                5 => Key::time(parse_time(&expense.created_at)),
                _ => unreachable!(),
            },
        );
        let empty = if data.reading {
            "Chargement des écritures…"
        } else if data.error.is_some() && snapshot.is_none() {
            "Données indisponibles."
        } else {
            "Aucune dépense pour le moment."
        };
        div()
            .id("tricount-scroll")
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
                    .child(muted("Partage des dépenses de la corpo."))
                    .child(
                        Button::new("tricount-refresh")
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
            .children(
                self.error
                    .as_ref()
                    .or(data.error.as_ref())
                    .map(|error| data_error("tricount-error", error.clone())),
            )
            .child(
                div()
                    .flex()
                    .gap_3()
                    .child(stat("Dépenses", auec(-spending), 0xff5d6c))
                    .child(stat("Gains", format!("+{}", auec(gains)), 0x3ddc97))
                    .child(stat(
                        "Entrées enregistrées",
                        expenses.len().to_string(),
                        HEADING,
                    ))
                    .child(stat("Membres suivis", members.len().to_string(), HEADING)),
            )
            .child(self.form(members, busy, cx))
            .child(
                div()
                    .flex()
                    .gap_3()
                    .items_start()
                    .child(
                        card()
                            .flex_1()
                            .min_w_0()
                            .child(heading("Soldes"))
                            .when(balances.is_empty(), |panel| {
                                panel.child(muted(if !expenses.is_empty() {
                                    "Aucun solde à afficher."
                                } else {
                                    empty
                                }))
                            })
                            .children(balances.iter().map(|balance| {
                                let (amount, color) = if balance.amount > 0 {
                                    (format!("on lui doit {}", auec(balance.amount)), 0x3ddc97)
                                } else if balance.amount < 0 {
                                    (format!("il doit {}", auec(-balance.amount)), 0xff5d6c)
                                } else {
                                    ("équilibré".into(), HEADING)
                                };
                                line(player(balance.member_id), amount, color)
                            })),
                    )
                    .child(
                        card()
                            .flex_1()
                            .min_w_0()
                            .child(heading("Règlements suggérés"))
                            .when(settlements.is_empty(), |panel| {
                                panel.child(muted(if snapshot.is_none() {
                                    empty
                                } else {
                                    "Rien à régler, tout est équilibré."
                                }))
                            })
                            .children(settlements.iter().map(|transfer| {
                                self.settlement_row(
                                    transfer,
                                    format!("{} → {}", player(transfer.from), player(transfer.to)),
                                    revision, busy, cx,
                                )
                            }))
                            .when(!busy && data.error.is_none() && snapshot.is_some() && revision.is_none(), |panel| {
                                panel.child(muted("Mets à jour le serveur backend pour confirmer les règlements."))
                            }),
                    ),
            )
            .child(
                card()
                    .child(
                        div().flex().items_center().justify_between()
                            .child(heading("Règlements reçus"))
                            .child(
                                Button::new("tricount-toggle-receipts")
                                    .ghost()
                                    .small()
                                    .icon(if self.receipts_open { IconName::ChevronDown } else { IconName::ChevronRight })
                                    .accessibility_label(if self.receipts_open {
                                        "Replier les règlements reçus"
                                    } else {
                                        "Déployer les règlements reçus"
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.receipts_open = !this.receipts_open;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .when(self.receipts_open, |panel| {
                        panel.when(receipts.is_empty(), |panel| {
                            panel.child(muted(if snapshot.is_none() && data.reading {
                                "Chargement des règlements…"
                            } else {
                                "Aucun règlement reçu."
                            }))
                        })
                        .children(receipts.iter().map(|receipt| {
                            let date = parse_time(&receipt.created_at)
                                .map(|date| local_date(date, false))
                                .unwrap_or_else(|| "—".into());
                            line(
                                format!("{} → {} · {date}", player(&receipt.from_id), player(&receipt.to_id)),
                                auec(receipt.amount),
                                0x3ddc97,
                            )
                        }))
                    }),
            )
            .child(
                card()
                    .p_0()
                    .gap_0()
                    .child(
                        row().bg(rgb(crate::theme::TABLE_HEAD))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(HEADING))
                            .children(
                                [
                                    (0.8, "Type"),
                                    (1.4, "Libellé"),
                                    (0.9, "Montant"),
                                    (1.0, "Payé / Reçu par"),
                                    (1.6, "Partagé / Crédité"),
                                    (0.8, "Date"),
                                    (0.85, "Actions"),
                                ]
                                .into_iter()
                                .enumerate()
                                .map(|(column, (width, label))| {
                                    cell(width).child(table_sort::header(cx, Table::Expenses, column, label))
                                }),
                            ),
                    )
                    .children(
                        rows.iter().map(|(expense, draft)| {
                            expense_row(expense, *draft, members, &settled_guests, &self.member_id, busy, cx)
                        }),
                    )
                    .when(rows.is_empty(), |table| {
                        table.child(muted(empty).p_3())
                    }),
            )
    }
}

fn participant_is_selected(
    overrides: &HashMap<String, bool>,
    member_id: &str,
    payer_id: Option<&str>,
) -> bool {
    overrides
        .get(member_id)
        .copied()
        .unwrap_or(payer_id == Some(member_id))
}

fn signed_amount(expense: &Expense) -> i128 {
    let amount = i128::from(expense.units());
    if expense.kind == ExpenseKind::Gain {
        amount
    } else {
        -amount
    }
}

fn expense_payer<'a>(
    expense: &'a Expense,
    members: &'a [Member],
    settled_guests: &BTreeSet<&str>,
) -> &'a str {
    let id = expense.payer_id.as_str();
    if settled_guests.contains(id) {
        "—"
    } else {
        name(id, members, expense.guest_names.get(id).map(String::as_str))
    }
}

fn expense_participants(
    expense: &Expense,
    members: &[Member],
    settled_guests: &BTreeSet<&str>,
) -> String {
    expense
        .participant_ids
        .iter()
        .filter(|id| !settled_guests.contains(id.as_str()))
        .map(|id| name(id, members, expense.guest_names.get(id).map(String::as_str)))
        .collect::<Vec<_>>()
        .join(", ")
}

fn expense_row(
    expense: &Expense,
    draft: Option<&PendingExpense>,
    members: &[Member],
    settled_guests: &BTreeSet<&str>,
    viewer_id: &str,
    busy: bool,
    cx: &Context<Tricount>,
) -> impl IntoElement {
    let id = expense.id.clone();
    let label = expense.label.clone();
    let (sign, color) = if expense.kind == ExpenseKind::Gain {
        ("+", 0x3ddc97)
    } else {
        ("-", 0xff5d6c)
    };
    let payer = expense_payer(expense, members, settled_guests).to_owned();
    let names = expense_participants(expense, members, settled_guests);
    let (base, remainder) = expense.split();
    let split = if remainder > 0 {
        format!("{} à {}/pers.", auec(base), auec(base + 1))
    } else {
        format!("{}/pers.", auec(base))
    };
    let participants = if names.is_empty() {
        split
    } else {
        format!("{names} ({split})")
    };
    let date = parse_time(&expense.created_at)
        .map(|date| local_date(date, false))
        .unwrap_or_else(|| "—".into());
    row()
        .id(format!("expense-{id}"))
        .child(cell(0.8).text_color(rgb(color)).child(expense.kind.label()))
        .child(cell(1.4).child(label.clone()))
        .child(
            cell(0.9)
                .font_family("Consolas")
                .text_color(rgb(color))
                .child(format!("{sign}{}", auec(expense.units()))),
        )
        .child(cell(1.0).child(payer))
        .child(cell(1.6).child(muted(participants)))
        .child(cell(0.8).child(muted(date)))
        .child(
            cell(0.85).child(match draft {
                Some(draft) => match &draft.error {
                    None => muted("Enregistrement…").into_any_element(),
                    Some(error) => {
                        let expense = expense.clone();
                        Button::new("tricount-retry")
                            .ghost()
                            .label("Réessayer")
                            .tooltip(error.clone())
                            .disabled(busy)
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.send(expense.clone(), cx)),
                            )
                            .into_any_element()
                    }
                },
                None if expense.created_by.as_deref() == Some(viewer_id) => {
                    crate::theme::delete_button("tricount-delete", "Supprimer l’entrée")
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.delete(id.clone(), &label, window, cx)
                        }))
                        .into_any_element()
                }
                None => div().into_any_element(),
            }),
        )
}

fn row() -> Div {
    div()
        .flex()
        .w_full()
        .min_h(px(42.0))
        .items_center()
        .gap_2()
        .px_3()
        .py_1()
        .border_b_1()
        .border_color(rgba(BORDER))
}

fn cell(width: f32) -> Div {
    div().flex_basis(px(0.0)).flex_grow(width).min_w_0()
}

fn stat(label: &'static str, amount: String, color: u32) -> Div {
    card()
        .flex_1()
        .min_w_0()
        .gap_1()
        .child(muted(label).text_sm())
        .child(heading(amount).text_size(px(21.)).text_color(rgb(color)))
}

fn line(label: String, amount: String, color: u32) -> Div {
    div().flex().justify_between().gap_2().child(label).child(
        div()
            .font_family("Consolas")
            .text_color(rgb(color))
            .child(amount),
    )
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::participant_is_selected;

    #[test]
    fn participant_selection_follows_the_payer_and_resets_to_that_default() {
        let mut overrides = HashMap::new();
        assert!(participant_is_selected(
            &overrides,
            "aurore",
            Some("aurore")
        ));
        assert!(!participant_is_selected(
            &overrides,
            "aurore",
            Some("boreal")
        ));
        assert!(participant_is_selected(
            &overrides,
            "boreal",
            Some("boreal")
        ));

        overrides.insert("aurore".into(), true);
        overrides.insert("boreal".into(), false);
        assert!(participant_is_selected(
            &overrides,
            "aurore",
            Some("boreal")
        ));
        assert!(!participant_is_selected(
            &overrides,
            "boreal",
            Some("boreal")
        ));

        overrides.insert("boreal".into(), true);
        assert!(participant_is_selected(
            &overrides,
            "aurore",
            Some("boreal")
        ));
        assert!(participant_is_selected(
            &overrides,
            "boreal",
            Some("boreal")
        ));
        overrides.clear();
        assert!(!participant_is_selected(
            &overrides,
            "aurore",
            Some("boreal")
        ));
        assert!(participant_is_selected(
            &overrides,
            "boreal",
            Some("boreal")
        ));
    }
}
