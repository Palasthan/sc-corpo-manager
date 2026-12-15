use std::collections::HashMap;

use gpui_kit::{
    base::Disableable,
    component::{
        button::{Button, ButtonVariants},
        checkbox::Checkbox,
        input::{Input, InputEvent, InputState},
    },
    prelude::FluentBuilder,
    *,
};
use jiff::Timestamp;

use crate::table_sort::{self, Key, Table};
use crate::{
    connection::Connection,
    corporation::{Corporation, Ship, ShipChange, owner_names},
    dashboard::{data_error, muted},
    ship_detail,
    theme::{BORDER, HEADING, card},
    vehicles,
};

struct Form {
    name: Entity<InputState>,
    model: Entity<InputState>,
    manufacturer: Entity<InputState>,
    pledge: bool,
    suggestions: bool,
    _subscriptions: Vec<Subscription>,
}

struct PendingShip {
    ship: Ship,
    error: Option<String>,
}

pub struct Fleet {
    data: Entity<Corporation>,
    account: WeakEntity<Connection>,
    search: Entity<InputState>,
    form: Option<Form>,
    looking_up_model: bool,
    drafts: Vec<PendingShip>,
    names: Option<Vec<String>>,
    wiki_error: Option<String>,
    loading_names: bool,
    error: Option<String>,
    _subscription: Subscription,
    _search_subscription: Subscription,
}

impl Fleet {
    pub fn new(
        data: Entity<Corporation>,
        account: WeakEntity<Connection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Rechercher un vaisseau, un modèle, un constructeur, un propriétaire ou une catégorie…")
        });
        let search_subscription = cx.subscribe(&search, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let subscription = cx.observe(&data, |this: &mut Self, data, cx| {
            if let Some(snapshot) = &data.read(cx).ships {
                this.drafts
                    .retain(|draft| !snapshot.rows.iter().any(|ship| ship.id == draft.ship.id));
            }
            cx.notify();
        });
        Self {
            data,
            account,
            search,
            form: None,
            looking_up_model: false,
            drafts: Vec::new(),
            names: None,
            wiki_error: None,
            loading_names: false,
            error: None,
            _subscription: subscription,
            _search_subscription: search_subscription,
        }
    }

    fn toggle_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        if self.form.take().is_none() {
            let name = cx.new(|cx| InputState::new(window, cx).placeholder("Nom (ex. Nomade)"));
            let model = cx.new(|cx| {
                InputState::new(window, cx).placeholder("Modèle (ex. Drake Cutlass Black)")
            });
            let manufacturer =
                cx.new(|cx| InputState::new(window, cx).placeholder("Constructeur (auto)"));
            let mut subscriptions: Vec<_> = [&name, &manufacturer]
                .into_iter()
                .map(|input| {
                    cx.subscribe_in(input, window, |this, _, event, _, cx| {
                        if matches!(event, InputEvent::PressEnter { .. }) {
                            this.submit(cx);
                        }
                    })
                })
                .collect();
            subscriptions.push(cx.subscribe_in(&model, window, |this, _, event, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit(cx);
                } else if matches!(event, InputEvent::Focus | InputEvent::Change) {
                    if let Some(form) = &mut this.form {
                        form.suggestions = true;
                    }
                    cx.notify();
                }
            }));
            self.form = Some(Form {
                name,
                model,
                manufacturer,
                pledge: false,
                suggestions: false,
                _subscriptions: subscriptions,
            });
            self.load_names(cx);
        }
        cx.notify();
    }

    fn load_names(&mut self, cx: &mut Context<Self>) {
        if self.names.is_some() || self.loading_names {
            return;
        }
        self.loading_names = true;
        self.wiki_error = None;
        let task = cx.background_spawn(async { vehicles::names() });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                this.loading_names = false;
                match result {
                    Ok(names) => this.names = Some(names),
                    Err(error) => this.wiki_error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn pick(&mut self, model: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &mut self.form else { return };
        form.suggestions = false;
        form.model
            .update(cx, |input, cx| input.set_value(model.clone(), window, cx));
        let input_id = form.model.entity_id();
        let original_manufacturer = form.manufacturer.read(cx).value();
        let query = model.clone();
        let task = cx.background_spawn(async move { vehicles::find_by_name(&query) });
        cx.spawn_in(window, async move |view, cx| {
            let Ok(Some(vehicle)) = task.await else {
                return;
            };
            let _ = cx.update(|window, cx| {
                let _ = view.update(cx, |this, cx| {
                    let Some(form) = &this.form else { return };
                    if form.model.entity_id() != input_id
                        || form.model.read(cx).value().as_ref() != model
                    {
                        return;
                    }
                    form.model.update(cx, |input, cx| {
                        input.set_value(vehicle.name.clone(), window, cx)
                    });
                    if form.name.read(cx).value().trim().is_empty() {
                        form.name
                            .update(cx, |input, cx| input.set_value(vehicle.name, window, cx));
                    }
                    if form.manufacturer.read(cx).value() == original_manufacturer
                        && vehicle.manufacturer != "—"
                    {
                        form.manufacturer.update(cx, |input, cx| {
                            input.set_value(vehicle.manufacturer, window, cx)
                        });
                    }
                    cx.notify();
                });
            });
        })
        .detach();
        cx.notify();
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.looking_up_model || self.data.read(cx).saving || self.data.read(cx).reading {
            return;
        }
        let Some(form) = &self.form else { return };
        let Some(account) = self.account.upgrade() else {
            return;
        };
        let Some(member) = account.read(cx).member() else {
            return;
        };
        let name = form.name.read(cx).value().trim().to_owned();
        let model = form.model.read(cx).value().trim().to_owned();
        if name.is_empty() || model.is_empty() {
            self.error = Some("Saisis le nom et le modèle du vaisseau.".into());
            cx.notify();
            return;
        }
        let mut ship = Ship {
            id: format!("sh_{}", uuid::Uuid::new_v4()),
            name,
            model,
            manufacturer: form.manufacturer.read(cx).value().trim().to_owned(),
            owner_id: Some(member.id.clone()),
            category: None,
            capacity_scu: None,
            pledge: form.pledge,
            created_at: Timestamp::now().to_string(),
        };
        self.error = None;
        self.looking_up_model = true;
        let model = ship.model.clone();
        let lookup = cx.background_spawn(async move { vehicles::find_by_name(&model) });
        cx.spawn(async move |view, cx| {
            if let Ok(Some(vehicle)) = lookup.await {
                ship.category = vehicle.category;
                ship.capacity_scu = vehicle.capacity_scu;
                if ship.manufacturer.is_empty() && vehicle.manufacturer != "—" {
                    ship.manufacturer = vehicle.manufacturer;
                }
            }
            let _ = view.update(cx, |this, cx| {
                this.looking_up_model = false;
                this.form = None;
                this.send_draft(ship, cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn send_draft(&mut self, ship: Ship, cx: &mut Context<Self>) {
        let id = ship.id.clone();
        if let Some(draft) = self.drafts.iter_mut().find(|draft| draft.ship.id == id) {
            draft.error = None;
        } else {
            self.drafts.push(PendingShip {
                ship: ship.clone(),
                error: None,
            });
        }
        self.error = None;
        let view = cx.weak_entity();
        self.data.update(cx, |data, cx| {
            data.change_ship(
                ShipChange::Create(ship),
                move |outcome, cx| {
                    // The store may reject immediately while the view is handling an input event.
                    cx.defer(move |cx| {
                        let _ = view.update(cx, |this, cx| {
                            match outcome {
                                Ok(()) => this.drafts.retain(|draft| draft.ship.id != id),
                                Err(error) => {
                                    if let Some(draft) =
                                        this.drafts.iter_mut().find(|draft| draft.ship.id == id)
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

    fn change(&mut self, change: ShipChange, cx: &mut Context<Self>) {
        self.error = None;
        let view = cx.weak_entity();
        self.data.update(cx, |data, cx| {
            data.change_ship(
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

    fn confirm_delete(&self, ship: &Ship, window: &mut Window, cx: &mut Context<Self>) {
        let answer = crate::confirmation::confirm(
            window,
            cx,
            "Supprimer ce vaisseau ?",
            Some(&ship.name),
            crate::confirmation::Action::Delete,
        );
        let id = ship.id.clone();
        cx.spawn(async move |view, cx| {
            if answer.recv().await.is_ok() {
                let _ = view.update(cx, |this, cx| this.change(ShipChange::Delete(id), cx));
            }
        })
        .detach();
    }

    fn form(&self, form: &Form, busy: bool, cx: &Context<Self>) -> Div {
        let model_query = form.model.read(cx).value().trim().to_lowercase();
        let matches: Vec<_> = self
            .names
            .as_deref()
            .unwrap_or_default()
            .iter()
            .filter(|name| name.to_lowercase().contains(&model_query))
            .take(12)
            .collect();
        card()
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(field("fleet.name", &form.name, busy))
                    .child(field("fleet.model", &form.model, busy))
                    .child(field("fleet.manufacturer", &form.manufacturer, busy)),
            )
            .when(form.suggestions, |panel| {
                panel.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_1()
                        .children(matches.iter().map(|name| {
                            let value = (*name).clone();
                            Button::new(format!("fleet-suggest-{value}"))
                                .ghost()
                                .label(value.clone())
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.pick(value.clone(), window, cx)
                                }))
                        }))
                        .when(matches.is_empty(), |list| {
                            list.child(muted(if self.loading_names {
                                "Chargement des modèles…"
                            } else if self.wiki_error.is_some() {
                                "Catalogue Wiki indisponible. La saisie libre reste disponible."
                            } else {
                                "Aucun modèle correspondant. Tu peux saisir le modèle."
                            }))
                        }),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Checkbox::new("fleet-form-pledge")
                            .label("★ Pledge")
                            .checked(form.pledge)
                            .disabled(busy)
                            .on_click(cx.listener(|this, checked, _, cx| {
                                if let Some(form) = &mut this.form {
                                    form.pledge = *checked;
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        Button::new("fleet-submit")
                            .primary()
                            .label(if self.looking_up_model {
                                "Recherche du modèle…"
                            } else {
                                "Enregistrer"
                            })
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
                    ),
            )
    }

    fn ship_row(
        &self,
        ship: &Ship,
        state: Option<&PendingShip>,
        owner: &str,
        own: bool,
        busy: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let editable = own && state.is_none();
        let id = ship.id.clone();
        let name = if ship.name.is_empty() {
            ship.model.clone()
        } else {
            ship.name.clone()
        };
        let category = ship.category.as_deref().unwrap_or("—");
        let capacity = ship
            .capacity_scu
            .map_or_else(|| "—".into(), |scu| scu.to_string());
        let pledge = ship.pledge;
        let row_ship = ship.clone();
        let button_ship = ship.clone();
        row()
            .id(format!("fleet-row-{id}"))
            .hover(|row| row.bg(rgba(0xffffff09)))
            .cursor_pointer()
            .on_click(move |_, window, cx| ship_detail::open(&row_ship, window, cx))
            .child(
                cell(1.2).child(
                    Button::new("fleet-open-details")
                        .ghost()
                        .w_full()
                        .label(name.clone())
                        .accessibility_label(format!("Fiche vaisseau · {name}"))
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            ship_detail::open(&button_ship, window, cx);
                        }),
                ),
            )
            .child(text_cell(1.2, &ship.model))
            .child(text_cell(1.1, &ship.manufacturer))
            .child(text_cell(1.0, owner))
            .child(text_cell(1.1, &capacity))
            .child(text_cell(1.15, category))
            .child(cell(0.7).child(if editable {
                Button::new("fleet-pledge")
                    .ghost()
                    .label(if pledge { "★ Pledge" } else { "☆" })
                    .accessibility_label("Pledge")
                    .toggled(pledge)
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.change(
                            ShipChange::SetPledge {
                                id: id.clone(),
                                pledge: !pledge,
                            },
                            cx,
                        )
                    }))
                    .into_any_element()
            } else {
                muted(if pledge { "★ Pledge" } else { "—" }).into_any_element()
            }))
            .child(
                cell(1.05)
                    .self_stretch()
                    .flex()
                    .items_center()
                    .cursor_default()
                    .id("fleet-actions")
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(if let Some(draft) = state {
                        if let Some(error) = &draft.error {
                            let ship = draft.ship.clone();
                            Button::new("fleet-retry")
                                .ghost()
                                .label("Réessayer")
                                .tooltip(error.clone())
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.send_draft(ship.clone(), cx);
                                }))
                                .into_any_element()
                        } else {
                            muted("Enregistrement…").into_any_element()
                        }
                    } else if editable {
                        let ship = ship.clone();
                        Button::new("fleet-delete")
                            .danger()
                            .label("Suppr.")
                            .accessibility_label("Supprimer le vaisseau")
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.confirm_delete(&ship, window, cx)
                            }))
                            .into_any_element()
                    } else {
                        div().into_any_element()
                    }),
            )
    }
}

impl Render for Fleet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let data = self.data.read(cx);
        let ships = data
            .ships
            .as_ref()
            .map(|snapshot| snapshot.rows.as_slice())
            .unwrap_or_default();
        let members = data
            .members
            .as_ref()
            .map(|snapshot| snapshot.rows.as_slice())
            .unwrap_or_default();
        let names: HashMap<_, _> = owner_names(members);
        let account = self.account.upgrade();
        let me = account
            .as_ref()
            .and_then(|account| account.read(cx).member());
        let my_id = me.map(|member| member.id.as_str());
        let busy = data.reading || data.saving || self.looking_up_model;
        let query = self.search.read(cx).value().trim().to_lowercase();
        let mut rows: Vec<_> = self
            .drafts
            .iter()
            .map(|draft| {
                (
                    &draft.ship,
                    Some(draft),
                    me.map_or("—", |me| me.display_name.as_str()),
                )
            })
            .chain(ships.iter().map(|ship| {
                let owner = ship
                    .owner_id
                    .as_deref()
                    .and_then(|id| names.get(id))
                    .copied()
                    .unwrap_or("—");
                (ship, None, owner)
            }))
            .filter(|(ship, _, owner)| {
                query.is_empty()
                    || [
                        ship.name.as_str(),
                        ship.model.as_str(),
                        ship.manufacturer.as_str(),
                        *owner,
                        ship.category.as_deref().unwrap_or_default(),
                    ]
                    .iter()
                    .any(|value| value.to_lowercase().contains(&query))
            })
            .collect();
        table_sort::sort(
            cx,
            Table::Fleet,
            &mut rows,
            |&(ship, _, owner), column| match column {
                0 => Key::text(if ship.name.is_empty() {
                    ship.model.as_str()
                } else {
                    ship.name.as_str()
                }),
                1 => Key::text(ship.model.as_str()),
                2 => Key::text(ship.manufacturer.as_str()),
                3 => Key::text(owner),
                4 => ship.capacity_scu.map_or(Key::Missing, Key::float),
                5 => Key::text(ship.category.as_deref().unwrap_or_default()),
                6 => Key::integer(u8::from(ship.pledge)),
                _ => unreachable!(),
            },
        );
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_3()
            .child(muted(format!("Vaisseaux enregistrés · {}", ships.len())))
            .child(
                Input::new(&self.search)
                    .w_full()
                    .accessibility_id("fleet.search"),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        Button::new("fleet-toggle-form")
                            .primary()
                            .label(if self.form.is_some() {
                                "Annuler"
                            } else {
                                "+ Déclarer un vaisseau"
                            })
                            .disabled(self.looking_up_model)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.toggle_form(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("fleet-refresh")
                            .ghost()
                            .label("Actualiser")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.data.update(cx, |data, cx| data.load(true, cx))
                            })),
                    ),
            )
            .children(
                self.error
                    .as_ref()
                    .or(data.error.as_ref())
                    .map(|error| data_error("fleet-error", error.clone())),
            )
            .children(self.form.as_ref().map(|form| self.form(form, busy, cx)))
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
                            .children(
                                [
                                    (1.2, "Vaisseau"),
                                    (1.2, "Modèle"),
                                    (1.1, "Constructeur"),
                                    (1.0, "Propriétaire"),
                                    (1.1, "Capacité (SCU)"),
                                    (1.15, "Catégorie"),
                                    (0.7, "Pledge"),
                                    (1.05, "Actions"),
                                ]
                                .into_iter()
                                .enumerate()
                                .map(|(column, (width, label))| {
                                    cell(width).child(table_sort::header(
                                        cx,
                                        Table::Fleet,
                                        column,
                                        label,
                                    ))
                                }),
                            ),
                    )
                    .child(
                        div()
                            .id("fleet-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .when(rows.is_empty(), |list| {
                                list.child(
                                    muted(if data.reading {
                                        "Chargement de la flotte…"
                                    } else if data.error.is_some() {
                                        "Données indisponibles."
                                    } else if ships.is_empty() && self.drafts.is_empty() {
                                        "Aucun vaisseau enregistré."
                                    } else {
                                        "Aucun vaisseau ne correspond à la recherche."
                                    })
                                    .p_3(),
                                )
                            })
                            .children(rows.into_iter().map(|(ship, draft, owner)| {
                                self.ship_row(
                                    ship,
                                    draft,
                                    owner,
                                    draft.is_none()
                                        && my_id.is_some()
                                        && ship.owner_id.as_deref() == my_id,
                                    busy,
                                    cx,
                                )
                            })),
                    ),
            )
    }
}

fn field(id: &'static str, value: &Entity<InputState>, busy: bool) -> Div {
    div().flex_1().min_w_0().child(
        Input::new(value)
            .w_full()
            .accessibility_id(id)
            .disabled(busy),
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
        .border_b_1()
        .border_color(rgba(BORDER))
}

fn cell(width: f32) -> Div {
    div().flex_basis(px(0.0)).flex_grow(width).min_w_0()
}

fn text_cell(width: f32, text: &str) -> Div {
    cell(width).truncate().child(text.to_owned())
}
