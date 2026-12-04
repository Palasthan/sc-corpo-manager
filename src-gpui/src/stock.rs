use std::collections::{BTreeMap, BTreeSet};

use gpui_kit::{
    base::Disableable,
    component::{
        Sizable,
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
    expense_queue::PendingQueue,
    market::{CommodityId, list_commodity_ids},
    refinery_data::material_name,
    stock_data::{
        StockChange, StockLot, format_quantity, parse_stock_quantity, stock_key, thousandths,
    },
    theme::{BORDER, HEADING, card, heading},
    wiki::wiki_client,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Location,
    Owner,
    Table,
}

#[derive(Clone, Copy)]
enum Filter {
    Owner,
    Location,
}

struct Draft {
    lot: StockLot,
    error: Option<String>,
    restored: bool,
}

struct Form {
    original: Option<StockLot>,
    commodity: Entity<InputState>,
    choice: Option<(String, String)>,
    location: Entity<InputState>,
    quality: Entity<InputState>,
    quantity: Entity<InputState>,
    note: Entity<InputState>,
    suggest_commodity: bool,
    suggest_location: bool,
    _subscriptions: Vec<Subscription>,
}

pub struct Stock {
    data: Entity<Corporation>,
    member: Member,
    queue: Result<PendingQueue<StockLot>, String>,
    drafts: Vec<Draft>,
    catalog: Option<Vec<CommodityId>>,
    catalog_loading: bool,
    catalog_error: Option<String>,
    tab: Tab,
    query: Entity<InputState>,
    owner: Option<String>,
    location: Option<String>,
    form: Option<Form>,
    relocate: Entity<InputState>,
    relocation_open: bool,
    error: Option<String>,
    _subscriptions: [Subscription; 3],
}

impl Stock {
    pub fn new(
        data: Entity<Corporation>,
        endpoint: &str,
        member: Member,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let queue = PendingQueue::open(endpoint, &member.id).map_err(|error| error.to_string());
        let (drafts, error) =
            match queue
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|queue: &PendingQueue<StockLot>| {
                    queue.load().map_err(|error| error.to_string())
                }) {
                Ok((mut lots, unreadable)) => {
                    lots.sort_by(|a, b| a.created_at.cmp(&b.created_at));
                    (
                        lots.into_iter()
                            .map(|lot| Draft {
                                lot,
                                restored: true,
                                error: Some("Confirmation du dépôt en attente.".into()),
                            })
                            .collect(),
                        (unreadable > 0)
                            .then(|| format!("{unreadable} dépôt(s) en attente illisible(s).")),
                    )
                }
                Err(error) => (Vec::new(), Some(error)),
            };
        let query = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Rechercher une marchandise, un membre ou un lieu…")
        });
        let relocate = cx.new(|cx| InputState::new(window, cx).placeholder("Lieu cible"));
        let query_subscription = cx.subscribe(&query, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let relocate_subscription = cx.subscribe_in(
            &relocate,
            window,
            |this, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } if this.relocation_open => {
                    this.move_filtered(window, cx)
                }
                InputEvent::Change => cx.notify(),
                _ => {}
            },
        );
        let data_subscription = cx.observe(&data, |_, _, cx| cx.notify());
        Self {
            data,
            member,
            queue,
            drafts,
            catalog: None,
            catalog_loading: false,
            catalog_error: None,
            tab: Tab::Location,
            query,
            owner: None,
            location: None,
            form: None,
            relocate,
            relocation_open: false,
            error,
            _subscriptions: [query_subscription, relocate_subscription, data_subscription],
        }
    }

    pub fn load_catalog(&mut self, cx: &mut Context<Self>) {
        if self.catalog_loading || self.catalog.is_some() {
            return;
        }
        self.catalog_loading = true;
        self.catalog_error = None;
        let request = cx.background_spawn(async { list_commodity_ids(&wiki_client()?, Some(3)) });
        cx.spawn(async move |view, cx| {
            let result = request.await;
            let _ = view.update(cx, |this, cx| {
                this.catalog_loading = false;
                match result {
                    Ok(rows) => this.catalog = Some(rows),
                    Err(error) => this.catalog_error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn rows<'a>(&self, cx: &'a App) -> &'a [StockLot] {
        self.data
            .read(cx)
            .stock
            .as_ref()
            .map(|snapshot| snapshot.rows.as_slice())
            .unwrap_or_default()
    }

    fn filtered<'a>(&self, rows: &'a [StockLot], cx: &App) -> Vec<&'a StockLot> {
        let query = stock_key(&self.query.read(cx).value());
        rows.iter()
            .filter(|row| {
                self.owner
                    .as_ref()
                    .is_none_or(|owner| *owner == stock_key(&row.owner))
                    && self
                        .location
                        .as_ref()
                        .is_none_or(|location| *location == stock_key(&row.location))
                    && (query.is_empty()
                        || [
                            &row.name,
                            &material_name(&row.name),
                            &row.owner,
                            &row.location,
                        ]
                        .into_iter()
                        .any(|value| stock_key(value).contains(&query)))
            })
            .collect()
    }

    fn busy(&self, cx: &App) -> bool {
        let data = self.data.read(cx);
        data.reading || data.saving
    }

    fn open_form(&mut self, lot: Option<StockLot>, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy(cx) || !self.drafts.is_empty() {
            return;
        }
        let commodity = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(lot.as_ref().map(|row| row.name.clone()).unwrap_or_default())
                .placeholder("Ex. Gold (Ore)")
        });
        let location = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(
                    lot.as_ref()
                        .map(|row| row.location.clone())
                        .unwrap_or_default(),
                )
                .placeholder("Ex. Orison, Hangar perso")
        });
        let quality = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(
                    lot.as_ref()
                        .and_then(|row| row.quality)
                        .map(|value| value.to_string())
                        .unwrap_or_default(),
                )
                .placeholder("Ex. 245")
        });
        let quantity = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(
                    lot.as_ref()
                        .map(|row| row.scu.to_string())
                        .unwrap_or_default(),
                )
                .placeholder("Ex. 1,125")
        });
        let note = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(lot.as_ref().map(|row| row.note.clone()).unwrap_or_default())
                .placeholder("Optionnel")
        });
        let subscriptions = [&commodity, &location, &quality, &quantity, &note]
            .into_iter()
            .enumerate()
            .map(|(index, field)| {
                cx.subscribe_in(field, window, move |this, _, event, _, cx| match event {
                    InputEvent::PressEnter { .. } => this.submit(cx),
                    InputEvent::Focus | InputEvent::Change if index < 2 => {
                        if let Some(form) = &mut this.form {
                            form.suggest_commodity = index == 0;
                            form.suggest_location = index == 1;
                        }
                        cx.notify();
                    }
                    InputEvent::Focus => {
                        if let Some(form) = &mut this.form {
                            form.suggest_commodity = false;
                            form.suggest_location = false;
                        }
                        cx.notify();
                    }
                    _ => {}
                })
            })
            .collect();
        let choice = lot
            .as_ref()
            .map(|row| (row.commodity_uuid.clone(), row.name.clone()));
        self.form = Some(Form {
            original: lot,
            commodity: commodity.clone(),
            choice,
            location,
            quality,
            quantity,
            note,
            suggest_commodity: false,
            suggest_location: false,
            _subscriptions: subscriptions,
        });
        self.error = None;
        commodity.read(cx).focus_handle(cx).focus(window, cx);
        self.load_catalog(cx);
        cx.notify();
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.busy(cx) || !self.drafts.is_empty() {
            return;
        }
        let Some(form) = &self.form else { return };
        let name = stock_key(&form.commodity.read(cx).value());
        let commodity = form
            .choice
            .as_ref()
            .filter(|(_, picked)| stock_key(picked) == name)
            .cloned()
            .or_else(|| {
                self.catalog
                    .iter()
                    .flatten()
                    .find(|row| {
                        stock_key(&row.name) == name || stock_key(&material_name(&row.name)) == name
                    })
                    .map(|row| (row.uuid.clone(), row.name.clone()))
            });
        let Some((commodity_uuid, name)) = commodity else {
            self.error = Some("Choisis une marchandise du catalogue.".into());
            cx.notify();
            return;
        };
        let location = form.location.read(cx).value().trim().to_owned();
        if location.is_empty() {
            self.error = Some("Saisis un lieu de stockage.".into());
            cx.notify();
            return;
        }
        let Some(scu) = parse_stock_quantity(&form.quantity.read(cx).value()) else {
            self.error = Some("Saisis une quantité positive avec au plus trois décimales.".into());
            cx.notify();
            return;
        };
        let quality_input = form.quality.read(cx).value();
        let quality = if quality_input.trim().is_empty() {
            None
        } else {
            let Ok(value) = quality_input.trim().replace(',', ".").parse::<f64>() else {
                self.error = Some("Saisis une qualité positive ou laisse le champ vide.".into());
                cx.notify();
                return;
            };
            if !value.is_finite() || value < 0.0 {
                self.error = Some("Saisis une qualité positive ou laisse le champ vide.".into());
                cx.notify();
                return;
            }
            Some(value)
        };
        let now = Timestamp::now().to_string();
        let lot = StockLot {
            id: form
                .original
                .as_ref()
                .map(|row| row.id.clone())
                .unwrap_or_else(|| format!("st_{}", uuid::Uuid::new_v4())),
            owner: self.member.handle.clone(),
            owner_id: Some(self.member.id.clone()),
            commodity_uuid,
            name,
            location,
            quality,
            scu,
            note: form.note.read(cx).value().trim().to_owned(),
            deposited_at: form
                .original
                .as_ref()
                .map(|row| row.deposited_at.clone())
                .unwrap_or_else(|| now.clone()),
            created_at: form
                .original
                .as_ref()
                .map(|row| row.created_at.clone())
                .unwrap_or(now),
        };
        if form.original.is_some() {
            self.change(StockChange::Edit(lot), cx);
            return;
        }
        let saved = self
            .queue
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|queue| queue.save(&lot).map_err(|error| error.to_string()));
        if let Err(error) = saved {
            self.error = Some(format!(
                "Impossible de conserver le dépôt en attente. {error}"
            ));
            cx.notify();
            return;
        }
        self.form = None;
        self.drafts.push(Draft {
            lot: lot.clone(),
            error: None,
            restored: false,
        });
        self.change(StockChange::Deposit(lot), cx);
    }

    fn change(&mut self, change: StockChange, cx: &mut Context<Self>) {
        if self.busy(cx) {
            return;
        }
        let draft_id = match &change {
            StockChange::Deposit(lot) => Some(lot.id.clone()),
            _ => None,
        };
        let editing = matches!(&change, StockChange::Edit(_));
        let moving = matches!(&change, StockChange::Move { .. });
        self.error = None;
        if let Some(draft) = self
            .drafts
            .iter_mut()
            .find(|draft| Some(&draft.lot.id) == draft_id.as_ref())
        {
            draft.error = None;
        }
        let view = cx.weak_entity();
        self.data.update(cx, |data, cx| data.change_stock(change, move |result, cx| {
            cx.defer(move |cx| {
                let _ = view.update(cx, |this, cx| {
                    match (result, draft_id) {
                        (Ok(()), Some(id)) => {
                            if let Ok(queue) = &this.queue && let Err(error) = queue.remove(&id) {
                                this.error = Some(format!("Dépôt confirmé. Impossible de nettoyer le brouillon. {error}"));
                            }
                            this.drafts.retain(|draft| draft.lot.id != id);
                        }
                        (Ok(()), None) => {
                            if editing { this.form = None; }
                            if moving {
                                this.relocation_open = false;
                                this.location = None;
                            }
                        }
                        (Err(error), Some(id)) => {
                            if let Some(draft) = this.drafts.iter_mut().find(|draft| draft.lot.id == id) {
                                draft.error = Some(error);
                                draft.restored = true;
                            }
                        }
                        (Err(error), None) => this.error = Some(error),
                    }
                    cx.notify();
                });
            });
        }, cx));
        cx.notify();
    }

    fn move_filtered(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.relocate.read(cx).value().trim().to_owned();
        let ids: Vec<_> = self
            .filtered(self.rows(cx), cx)
            .into_iter()
            .filter(|row| row.owned_by(&self.member))
            .map(|row| row.id.clone())
            .collect();
        if target.is_empty() || ids.is_empty() || self.busy(cx) || !self.drafts.is_empty() {
            return;
        }
        let message = format!("Déplacer {} lot(s) vers « {target} » ?", ids.len());
        let answer = crate::confirmation::confirm(
            window,
            cx,
            message,
            Some("Les lots identiques au lieu de destination seront fusionnés."),
            crate::confirmation::Action::Move,
        );
        cx.spawn(async move |view, cx| {
            if answer.recv().await.is_ok() {
                let _ = view.update(cx, |this, cx| {
                    this.change(
                        StockChange::Move {
                            ids,
                            location: target,
                        },
                        cx,
                    )
                });
            }
        })
        .detach();
    }

    fn delete(&self, lot: &StockLot, window: &mut Window, cx: &mut Context<Self>) {
        let id = lot.id.clone();
        let answer = crate::confirmation::confirm(
            window,
            cx,
            "Supprimer ce lot ?",
            Some(&lot.name),
            crate::confirmation::Action::Delete,
        );
        cx.spawn(async move |view, cx| {
            if answer.recv().await.is_ok() {
                let _ = view.update(cx, |this, cx| this.change(StockChange::Delete(id), cx));
            }
        })
        .detach();
    }

    fn filter_menu(
        &self,
        filter: Filter,
        options: &BTreeMap<String, String>,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let (id, all, value) = match filter {
            Filter::Owner => ("stock-owner-filter", "Tous les membres", &self.owner),
            Filter::Location => ("stock-location-filter", "Tous les lieux", &self.location),
        };
        let label = value
            .as_ref()
            .map(|key| options.get(key).unwrap_or(key).clone())
            .unwrap_or_else(|| all.to_owned());
        let options: Vec<_> = std::iter::once((None, all.to_owned()))
            .chain(
                options
                    .iter()
                    .map(|(key, label)| (Some(key.clone()), label.clone())),
            )
            .collect();
        let current = value.clone();
        let view = cx.weak_entity();
        Button::new(id)
            .ghost()
            .dropdown_caret(true)
            .label(label)
            .dropdown_menu(move |mut menu, _, _| {
                for (key, label) in &options {
                    let view = view.clone();
                    let choice = key.clone();
                    menu = menu.item(
                        PopupMenuItem::new(label.clone())
                            .checked(*key == current)
                            .on_click(move |_, _, cx| {
                                let _ = view.update(cx, |this, cx| {
                                    match filter {
                                        Filter::Owner => this.owner = choice.clone(),
                                        Filter::Location => this.location = choice.clone(),
                                    }
                                    cx.notify();
                                });
                            }),
                    );
                }
                menu
            })
    }

    fn actions(&self, lot: &StockLot, busy: bool, cx: &Context<Self>) -> Div {
        let edit = lot.clone();
        let remove = lot.clone();
        div()
            .flex()
            .flex_wrap()
            .gap_1()
            .when(lot.owned_by(&self.member), |cell| {
                cell.child(
                    Button::new(format!("stock-edit-{}", lot.id))
                        .small()
                        .ghost()
                        .label("Modifier")
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_form(Some(edit.clone()), window, cx)
                        })),
                )
                .child(
                    Button::new(format!("stock-delete-{}", lot.id))
                        .small()
                        .danger()
                        .label("Suppr.")
                        .disabled(busy)
                        .accessibility_label("Supprimer le lot")
                        .on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.delete(&remove, window, cx)
                            }),
                        ),
                )
            })
    }

    fn form(
        &self,
        form: &Form,
        locations: &BTreeMap<String, String>,
        busy: bool,
        cx: &Context<Self>,
    ) -> Div {
        let query = stock_key(&form.commodity.read(cx).value());
        let matching: Vec<_> = self
            .catalog
            .iter()
            .flatten()
            .filter(|choice| {
                stock_key(&choice.name).contains(&query)
                    || stock_key(&material_name(&choice.name)).contains(&query)
            })
            .take(8)
            .collect();
        let probe = stock_key(&form.location.read(cx).value());
        card()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(heading(if form.original.is_some() {
                        "Modifier le lot"
                    } else {
                        "Ajouter un lot"
                    }))
                    .child(
                        Button::new("stock-close-form")
                            .ghost()
                            .label("Fermer")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.form = None;
                                cx.notify();
                            })),
                    ),
            )
            .child(field("Marchandise", &form.commodity, busy))
            .when(form.suggest_commodity && !matching.is_empty(), |panel| {
                panel.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_1()
                        .children(matching.iter().map(|choice| {
                            let (id, name) = (choice.uuid.clone(), choice.name.clone());
                            Button::new(format!("stock-choice-{id}"))
                                .small()
                                .ghost()
                                .label(material_name(&name))
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if let Some(form) = &mut this.form {
                                        form.choice = Some((id.clone(), name.clone()));
                                        form.commodity.update(cx, |input, cx| {
                                            input.set_value(name.clone(), window, cx)
                                        });
                                        form.suggest_commodity = false;
                                    }
                                    cx.notify();
                                }))
                        })),
                )
            })
            .child(muted(format!("Propriétaire · {}", self.member.handle)))
            .child(field("Lieu de stockage", &form.location, busy))
            .when(form.suggest_location, |panel| {
                panel.child(
                    div().flex().flex_wrap().gap_1().children(
                        locations
                            .iter()
                            .filter(|(key, _)| key.contains(&probe))
                            .take(8)
                            .map(|(key, label)| {
                                let location = label.clone();
                                Button::new(format!("stock-form-location-{key}"))
                                    .small()
                                    .ghost()
                                    .label(location.clone())
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        if let Some(form) = &mut this.form {
                                            form.location.update(cx, |input, cx| {
                                                input.set_value(location.clone(), window, cx)
                                            });
                                            form.suggest_location = false;
                                        }
                                        cx.notify();
                                    }))
                            }),
                    ),
                )
            })
            .child(
                div()
                    .flex()
                    .gap_3()
                    .child(field("Quantité (SCU)", &form.quantity, busy))
                    .child(field("Qualité (optionnel)", &form.quality, busy)),
            )
            .child(field("Note", &form.note, busy))
            .child(
                Button::new("stock-submit")
                    .primary()
                    .disabled(busy)
                    .label(if form.original.is_some() {
                        "Enregistrer la modification"
                    } else {
                        "Ajouter au stock"
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
            )
    }
}

impl Render for Stock {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let data = self.data.read(cx);
        let busy = data.reading || data.saving;
        let locked = busy || !self.drafts.is_empty();
        let mut lots = self.rows(cx).to_vec();
        let mut pending_rows = BTreeSet::new();
        for draft in &self.drafts {
            if let Some(row) = lots
                .iter_mut()
                .find(|row| row.same_deposit(&draft.lot, &self.member))
            {
                pending_rows.insert(row.id.clone());
                if !draft.restored && data.saving {
                    row.scu = (thousandths(row.scu) + thousandths(draft.lot.scu)) as f64 / 1_000.0;
                    row.deposited_at.clone_from(&draft.lot.deposited_at);
                }
            } else {
                pending_rows.insert(draft.lot.id.clone());
                lots.insert(0, draft.lot.clone());
            }
        }
        let mut filtered = self.filtered(&lots, cx);
        if self.tab == Tab::Table {
            table_sort::sort(
                cx,
                Table::Stock,
                &mut filtered,
                |lot, column| match column {
                    0 => Key::text(lot.owner.as_str()),
                    1 => Key::text(material_name(&lot.name)),
                    2 => Key::text(lot.location.as_str()),
                    3 => lot.quality.map_or(Key::Missing, Key::float),
                    4 => Key::integer(thousandths(lot.scu)),
                    5 => Key::time(parse_time(&lot.deposited_at)),
                    _ => unreachable!(),
                },
            );
        }
        let owners = choices(&lots, |row| &row.owner);
        let locations = choices(&lots, |row| &row.location);
        let movable = filtered
            .iter()
            .filter(|row| row.owned_by(&self.member))
            .count();
        let total: i128 = lots.iter().map(|row| thousandths(row.scu)).sum();
        let groups = if self.tab == Tab::Table {
            Vec::new()
        } else {
            stock_groups(&filtered, self.tab)
        };
        let columns = if window.viewport_size().width < px(1050.0) {
            1
        } else {
            2
        };
        div()
            .id("stock-scroll")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_3()
            .overflow_y_scroll()
            .child(muted(
                "Les dépôts de même membre, marchandise, lieu et qualité fusionnent automatiquement.",
            ))
            .children(
                self.error
                    .as_ref()
                    .or(data.error.as_ref())
                    .map(|error| data_error("stock-error", error.clone())),
            )
            .children(self.drafts.iter().map(|draft| {
                let prefix = format!(
                    "Dépôt de {} SCU",
                    format_quantity(thousandths(draft.lot.scu))
                );
                let lot = draft.lot.clone();
                match &draft.error {
                    Some(error) => card()
                        .child(muted(format!("{prefix} à confirmer · {error}")))
                        .child(
                            Button::new(format!("stock-retry-{}", lot.id))
                                .ghost()
                                .label("Réessayer")
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.change(StockChange::Deposit(lot.clone()), cx)
                                })),
                        ),
                    None => card().child(muted(format!("{prefix} en cours d’enregistrement…"))),
                }
            }))
            .child(
                div().flex().gap_3().children(
                    [
                        ("Total stocké", format!("{} SCU", format_quantity(total))),
                        ("Lots", lots.len().to_string()),
                        ("Membres", owners.len().to_string()),
                        ("Lieux", locations.len().to_string()),
                    ]
                    .map(|(label, value)| {
                        card()
                            .flex_1()
                            .gap_1()
                            .child(heading(value).text_size(px(23.0)))
                            .child(muted(label))
                    }),
                ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("stock-add")
                            .primary()
                            .label("+ Ajouter un lot")
                            .disabled(locked)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_form(None, window, cx)),
                            ),
                    )
                    .child(
                        div().flex_1().min_w(px(215.0)).child(
                            Input::new(&self.query)
                                .w_full()
                                .accessibility_id("stock.search"),
                        ),
                    )
                    .child(self.filter_menu(Filter::Owner, &owners, cx))
                    .child(self.filter_menu(Filter::Location, &locations, cx))
                    .child(
                        Button::new("stock-relocate")
                            .ghost()
                            .label("⇄ Relocaliser")
                            .disabled(locked || movable == 0)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.relocation_open = !this.relocation_open;
                                if this.relocation_open {
                                    this.relocate.read(cx).focus_handle(cx).focus(window, cx);
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("stock-refresh")
                            .ghost()
                            .label("Actualiser")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.error = None;
                                this.data.update(cx, |data, cx| data.load(true, cx));
                                this.load_catalog(cx);
                            })),
                    ),
            )
            .when(self.relocation_open, |view| {
                view.child(
                    card()
                        .child(muted(format!(
                            "Nouveau lieu pour {movable} lot(s) à déplacer"
                        )))
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(
                                    div().flex_1().child(
                                        Input::new(&self.relocate).w_full().disabled(locked),
                                    ),
                                )
                                .child(
                                    Button::new("stock-move-confirm")
                                        .primary()
                                        .label("Tout déplacer ici")
                                        .disabled(
                                            locked
                                                || movable == 0
                                                || self.relocate.read(cx).value().trim().is_empty(),
                                        )
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.move_filtered(window, cx)
                                        })),
                                )
                                .child(
                                    Button::new("stock-move-cancel")
                                        .ghost()
                                        .label("Annuler")
                                        .disabled(busy)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.relocation_open = false;
                                            this.relocate.update(cx, |input, cx| {
                                                input.set_value("", window, cx)
                                            });
                                            cx.notify();
                                        })),
                                ),
                        ),
                )
            })
            .children(
                self.catalog_error
                    .as_ref()
                    .map(|error| data_error("stock-catalog-error", error.clone())),
            )
            .children(
                self.form
                    .as_ref()
                    .map(|form| self.form(form, &locations, busy, cx)),
            )
            .child(
                div().flex().gap_2().children(
                    [
                        (Tab::Location, "Par lieu"),
                        (Tab::Owner, "Par membre"),
                        (Tab::Table, "Tableau"),
                    ]
                    .map(|(tab, label)| {
                        Button::new(label)
                            .ghost()
                            .label(label)
                            .toggled(self.tab == tab)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.tab = tab;
                                cx.notify();
                            }))
                    }),
                ),
            )
            .when(!filtered.is_empty() && self.tab == Tab::Table, |view| {
                view.child(
                    card()
                        .p_0()
                        .gap_0()
                        .child(
                            table_row()
                                .font_weight(FontWeight::BOLD)
                                .text_color(rgb(HEADING))
                                .children(
                                    [
                                        "Propriétaire",
                                        "Marchandise",
                                        "Lieu",
                                        "Qualité",
                                        "SCU",
                                        "Dernier dépôt",
                                        "Actions",
                                    ]
                                    .into_iter()
                                    .enumerate()
                                    .map(|(column, label)| {
                                        table_cell().child(table_sort::header(cx, Table::Stock, column, label))
                                    }),
                                ),
                        )
                        .children(filtered.iter().map(|lot| {
                            table_row()
                                .children(
                                    [
                                        lot.owner.clone(),
                                        row_title(lot, &pending_rows),
                                        lot.location.clone(),
                                        quality_label(lot),
                                        format_quantity(thousandths(lot.scu)),
                                        deposit_date(lot, true),
                                    ]
                                    .map(|value| table_cell().child(value)),
                                )
                                .child(table_cell().child(self.actions(lot, locked, cx)))
                        })),
                )
            })
            .children(groups.chunks(columns).map(|chunk| {
                div()
                    .flex()
                    .gap_3()
                    .items_start()
                    .children(chunk.iter().map(|group| {
                        card()
                            .min_w_0()
                            .w(if columns == 1 {
                                relative(1.0)
                            } else {
                                relative(0.49)
                            })
                            .child(
                                div()
                                    .flex()
                                    .justify_between()
                                    .gap_2()
                                    .child(heading(group.label.clone()))
                                    .child(muted(format!("{} SCU", format_quantity(group.total)))),
                            )
                            .children(group.lots.iter().map(|lot| {
                                table_row()
                                    .px_0()
                                    .items_start()
                                    .child(
                                        div()
                                            .min_w_0()
                                            .flex_1()
                                            .child(row_title(lot, &pending_rows))
                                            .child(muted(format!(
                                                "{} SCU · {} · {}",
                                                format_quantity(thousandths(lot.scu)),
                                                quality_label(lot),
                                                deposit_date(lot, false)
                                            )))
                                            .child(muted(if self.tab == Tab::Location {
                                                lot.owner.clone()
                                            } else {
                                                lot.location.clone()
                                            })),
                                    )
                                    .child(self.actions(lot, locked, cx))
                            }))
                    }))
            }))
            .when(filtered.is_empty(), |view| {
                view.child(muted(if data.reading {
                    "Chargement des lots…"
                } else {
                    "Aucun lot."
                }))
            })
    }
}

struct StockGroup<'a> {
    label: String,
    total: i128,
    lots: Vec<&'a StockLot>,
}

fn stock_groups<'a>(rows: &[&'a StockLot], tab: Tab) -> Vec<StockGroup<'a>> {
    let mut groups = BTreeMap::new();
    for &row in rows {
        let label = if tab == Tab::Location {
            &row.location
        } else {
            &row.owner
        };
        let group = groups
            .entry(stock_key(label))
            .or_insert_with(|| StockGroup {
                label: if label.trim().is_empty() {
                    "Non renseigné".into()
                } else {
                    label.clone()
                },
                total: 0,
                lots: Vec::new(),
            });
        group.total += thousandths(row.scu);
        group.lots.push(row);
    }
    let mut groups: Vec<_> = groups.into_values().collect();
    groups.sort_by(|a, b| b.total.cmp(&a.total));
    groups
}

fn choices(rows: &[StockLot], value: impl Fn(&StockLot) -> &str) -> BTreeMap<String, String> {
    let mut choices = BTreeMap::new();
    for row in rows {
        let name = value(row).trim();
        if !name.is_empty() {
            choices
                .entry(stock_key(name))
                .or_insert_with(|| name.to_owned());
        }
    }
    choices
}

fn row_title(lot: &StockLot, pending: &BTreeSet<String>) -> String {
    let mut name = material_name(&lot.name);
    if pending.contains(&lot.id) {
        name.push_str(" · Dépôt en attente");
    }
    name
}

fn deposit_date(lot: &StockLot, time: bool) -> String {
    parse_time(&lot.deposited_at).map_or_else(|| "—".into(), |date| local_date(date, time))
}

fn quality_label(lot: &StockLot) -> String {
    lot.quality
        .map_or_else(|| "—".into(), |value| format!("q{value}"))
}

fn field(label: &'static str, input: &Entity<InputState>, disabled: bool) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .child(muted(label))
        .child(Input::new(input).w_full().disabled(disabled))
}

fn table_row() -> Div {
    div()
        .flex()
        .w_full()
        .gap_2()
        .items_center()
        .px_3()
        .py_2()
        .border_b_1()
        .border_color(rgba(BORDER))
}

fn table_cell() -> Div {
    div().min_w_0().flex_1()
}
