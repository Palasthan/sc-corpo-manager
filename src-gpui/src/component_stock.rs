use std::{borrow::Cow, collections::BTreeMap};

use gpui_kit::{
    base::Disableable,
    component::{
        IndexPath, Sizable,
        button::{Button, ButtonVariants},
        input::{Input, InputEvent, InputState},
        menu::{DropdownMenu, PopupMenuItem},
        scroll::{Scrollbar, ScrollbarMode},
        select::{SearchableVec, Select, SelectItem, SelectState},
    },
    prelude::FluentBuilder,
    *,
};

use crate::{
    backend::Member,
    component_stock_data::{self, CatalogItem, ComponentChange, ComponentDeposit, ComponentLot},
    confirmation::{self, Action},
    corporation::{ComponentDepositStatuses, Corporation, french_collator},
    dashboard::{data_error, muted},
    expense_queue::PendingQueue,
    stock_data::stock_key,
    stock_locations::{LocationCatalog, LocationPicker, LocationSeed},
    table_sort::{self, Key, Table},
    theme::{BORDER, HEADING, card, heading},
};

const HEADERS: [&str; 8] = [
    "Propriétaire",
    "Nom",
    "Type",
    "Taille",
    "Grade",
    "Classe",
    "Lieu",
    "Actions",
];

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Filter {
    Owner,
    Type,
    Size,
    Grade,
    Class,
    Location,
}

impl Filter {
    const ALL: [Self; 6] = [
        Self::Owner,
        Self::Type,
        Self::Size,
        Self::Grade,
        Self::Class,
        Self::Location,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Owner => "Tous les propriétaires",
            Self::Type => "Tous les types",
            Self::Size => "Toutes les tailles",
            Self::Grade => "Tous les grades",
            Self::Class => "Toutes les classes",
            Self::Location => "Tous les lieux",
        }
    }

    fn value(self, lot: &ComponentLot) -> Cow<'_, str> {
        let component = &lot.deposit.component;
        match self {
            Self::Owner => lot.owner.as_str().into(),
            Self::Type => component
                .classification
                .as_deref()
                .unwrap_or_default()
                .into(),
            Self::Size => component
                .size
                .map_or(Cow::Borrowed(""), |size| size.to_string().into()),
            Self::Grade => component.grade.as_deref().unwrap_or_default().into(),
            Self::Class => component.item_class.as_deref().unwrap_or_default().into(),
            Self::Location => lot.deposit.location.as_str().into(),
        }
    }

    fn key(self, lot: &ComponentLot) -> String {
        if self == Self::Owner {
            lot.owner_id.clone()
        } else {
            stock_key(&self.value(lot))
        }
    }
}

struct FilterSelection {
    key: String,
    label: String,
}

fn matches_filters(
    row: &ComponentLot,
    filters: &BTreeMap<Filter, FilterSelection>,
    needle: &str,
) -> bool {
    filters
        .iter()
        .all(|(filter, selected)| filter.key(row) == selected.key)
        && (needle.is_empty()
            || stock_key(&row.deposit.component.name).contains(needle)
            || Filter::ALL
                .into_iter()
                .any(|filter| stock_key(&filter.value(row)).contains(needle)))
}

impl SelectItem for CatalogItem {
    type Value = String;

    fn title(&self) -> SharedString {
        self.label.clone().into()
    }

    fn value(&self) -> &String {
        &self.component.item_uuid
    }

    fn matches(&self, query: &str) -> bool {
        stock_key(&self.label).contains(&stock_key(query))
    }
}

struct EditorRow {
    id: String,
    component: Entity<SelectState<SearchableVec<CatalogItem>>>,
    location: LocationPicker,
    error: Option<String>,
}

struct Editor {
    rows: Vec<EditorRow>,
    original: Option<ComponentLot>,
}

enum Catalog {
    Unloaded,
    Loading,
    Ready(Vec<CatalogItem>),
    Failed(String),
}

pub struct ComponentStock {
    data: Entity<Corporation>,
    member: Member,
    catalog: Catalog,
    locations: Entity<LocationCatalog>,
    editor: Option<Editor>,
    queue: Result<PendingQueue<ComponentDeposit>, String>,
    pending: BTreeMap<String, (ComponentDeposit, Option<String>)>,
    query: Entity<InputState>,
    filters: BTreeMap<Filter, FilterSelection>,
    scroll: ScrollHandle,
    error: Option<String>,
    _subscriptions: [Subscription; 2],
}

impl ComponentStock {
    pub fn new(
        data: Entity<Corporation>,
        endpoint: &str,
        member: Member,
        locations: Entity<LocationCatalog>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let queue = PendingQueue::open(endpoint, &member.id).map_err(|error| error.to_string());
        let mut pending = BTreeMap::new();
        let mut error = None;
        match queue
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|queue| queue.load().map_err(|error| error.to_string()))
        {
            Ok((deposits, unreadable)) => {
                pending.extend(deposits.into_iter().map(|deposit: ComponentDeposit| {
                    (
                        deposit.id.clone(),
                        (deposit, Some("Confirmation en attente.".into())),
                    )
                }));
                if unreadable > 0 {
                    error = Some(format!("Dépôts de composants illisibles ({unreadable})."));
                }
            }
            Err(reason) => {
                error = Some(format!(
                    "Impossible de lire les dépôts en attente. {reason}"
                ))
            }
        }
        let query =
            cx.new(|cx| InputState::new(window, cx).placeholder("Rechercher un composant…"));
        let query_subscription = cx.subscribe(&query, |this, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.scroll.set_offset(Point::default());
                cx.notify();
            }
        });
        let data_subscription = cx.observe(&data, |_, _, cx| cx.notify());
        Self {
            data,
            member,
            catalog: Catalog::Unloaded,
            locations,
            editor: None,
            queue,
            pending,
            query,
            filters: BTreeMap::new(),
            scroll: ScrollHandle::new(),
            error,
            _subscriptions: [query_subscription, data_subscription],
        }
    }

    fn busy(&self, cx: &App) -> bool {
        let data = self.data.read(cx);
        data.reading || data.saving
    }

    fn load_catalog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.catalog, Catalog::Loading | Catalog::Ready(_)) {
            return;
        }
        self.catalog = Catalog::Loading;
        let request = cx.background_spawn(async { component_stock_data::load_catalog() });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = cx.update(|window, cx| {
                let _ = view.update(cx, |this, cx| {
                    this.catalog = match result {
                        Ok(items) => Catalog::Ready(items),
                        Err(error) => Catalog::Failed(error),
                    };
                    if let Some(editor) = &this.editor {
                        let items = this.choices(editor.original.as_ref());
                        for row in &editor.rows {
                            row.component.update(cx, |select, cx| {
                                select.set_items(items.clone().into(), window, cx);
                            });
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
        cx.notify();
    }

    fn choices(&self, original: Option<&ComponentLot>) -> Vec<CatalogItem> {
        let mut items = match &self.catalog {
            Catalog::Ready(items) => items.clone(),
            _ => Vec::new(),
        };
        if let Some(original) = original
            && !items
                .iter()
                .any(|item| item.value() == &original.deposit.component.item_uuid)
        {
            let component = original.deposit.component.clone();
            items.push(CatalogItem {
                label: component.name.clone(),
                component,
            });
        }
        items
    }

    fn editor_row(
        &self,
        original: Option<&ComponentLot>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> EditorRow {
        let items = self.choices(original);
        let selection = original.and_then(|lot| {
            items
                .iter()
                .position(|item| item.value() == &lot.deposit.component.item_uuid)
                .map(IndexPath::new)
        });
        let component =
            cx.new(|cx| SelectState::new(items.into(), selection, window, cx).searchable(true));
        let location = LocationPicker::new(
            &self.locations,
            original.map_or(LocationSeed::Empty, |lot| {
                LocationSeed::Existing(lot.deposit.location.clone())
            }),
            window,
            cx,
        );
        let id = original.map_or_else(
            || format!("cmp_{}", uuid::Uuid::new_v4()),
            |lot| lot.deposit.id.clone(),
        );
        EditorRow {
            id,
            component,
            location,
            error: None,
        }
    }

    fn open_editor(
        &mut self,
        original: Option<ComponentLot>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy(cx) || self.editor.is_some() {
            return;
        }
        let row = self.editor_row(original.as_ref(), window, cx);
        self.editor = Some(Editor {
            rows: vec![row],
            original,
        });
        self.error = None;
        self.load_catalog(window, cx);
        cx.notify();
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.busy(cx) {
            return;
        }
        let Some(editor) = &self.editor else { return };
        let items = self.choices(editor.original.as_ref());
        let results: Vec<Result<ComponentDeposit, &'static str>> = editor
            .rows
            .iter()
            .map(|row| {
                let selected = row
                    .component
                    .read(cx)
                    .selected_value()
                    .ok_or("Choisis un composant du catalogue.")?;
                let component = items
                    .iter()
                    .find(|item| item.value() == selected)
                    .ok_or("Choisis un composant du catalogue.")?
                    .component
                    .clone();
                let location = row
                    .location
                    .value(cx)
                    .ok_or("Choisis un lieu de stockage.")?;
                Ok(ComponentDeposit {
                    id: row.id.clone(),
                    location: location.to_owned(),
                    component,
                })
            })
            .collect();
        let editor = self.editor.as_mut().unwrap();
        for (row, result) in editor.rows.iter_mut().zip(&results) {
            row.error = result.as_ref().err().map(|error| (*error).to_owned());
        }
        let Ok(mut deposits) = results.into_iter().collect::<Result<Vec<_>, _>>() else {
            cx.notify();
            return;
        };
        if let Some(revision) = editor.original.as_ref().map(|original| original.revision) {
            self.change(
                ComponentChange::Edit(deposits.remove(0), revision),
                true,
                cx,
            );
            return;
        }
        let Ok(queue) = &self.queue else {
            self.error =
                Some("Impossible d’enregistrer les dépôts en attente sur ce poste.".into());
            cx.notify();
            return;
        };
        let mut send = Vec::new();
        let mut unsaved = Vec::new();
        for (mut row, deposit) in editor.rows.drain(..).zip(deposits) {
            match queue.save(&deposit) {
                Ok(()) => {
                    self.pending
                        .insert(deposit.id.clone(), (deposit.clone(), None));
                    send.push(deposit);
                }
                Err(error) => {
                    row.error = Some(format!(
                        "Impossible de conserver le dépôt en attente. {error}"
                    ));
                    unsaved.push(row);
                }
            }
        }
        editor.rows = unsaved;
        if editor.rows.is_empty() {
            self.editor = None;
        }
        self.send(send, cx);
        cx.notify();
    }

    fn send(&mut self, deposits: Vec<ComponentDeposit>, cx: &mut Context<Self>) {
        if deposits.is_empty() || self.busy(cx) {
            return;
        }
        self.error = None;
        let ids: Vec<_> = deposits.iter().map(|deposit| deposit.id.clone()).collect();
        for id in &ids {
            if let Some((_, error)) = self.pending.get_mut(id) {
                *error = None;
            }
        }
        let view = cx.weak_entity();
        self.data.update(cx, |data, cx| {
            data.deposit_components(
                deposits,
                move |result, cx| {
                    cx.defer(move |cx| {
                        let _ = view.update(cx, |this, cx| this.finish_deposits(ids, result, cx));
                    });
                },
                cx,
            );
        });
        cx.notify();
    }

    fn finish_deposits(
        &mut self,
        ids: Vec<String>,
        result: Result<ComponentDepositStatuses, String>,
        cx: &mut Context<Self>,
    ) {
        let statuses = match result {
            Ok(statuses) => statuses,
            Err(error) => ids.into_iter().map(|id| (id, Err(error.clone()))).collect(),
        };
        for (id, status) in statuses {
            let status = status.and_then(|()| {
                self.queue
                    .as_ref()
                    .map_err(Clone::clone)?
                    .remove(&id)
                    .map_err(|error| {
                        format!("Dépôt confirmé. Impossible de nettoyer le brouillon. {error}")
                    })
            });
            if let Err(error) = status {
                if let Some((_, reason)) = self.pending.get_mut(&id) {
                    *reason = Some(error);
                }
            } else {
                self.pending.remove(&id);
            }
        }
        cx.notify();
    }

    fn change(&mut self, change: ComponentChange, editing: bool, cx: &mut Context<Self>) {
        if self.busy(cx) {
            return;
        }
        self.error = None;
        let view = cx.weak_entity();
        self.data.update(cx, |data, cx| {
            data.change_component_stock(
                change,
                move |result, cx| {
                    cx.defer(move |cx| {
                        let _ = view.update(cx, |this, cx| {
                            match result {
                                Ok(()) if editing => this.editor = None,
                                Ok(()) => {}
                                Err(error) => this.error = Some(error),
                            }
                            cx.notify();
                        });
                    });
                },
                cx,
            );
        });
    }

    fn delete(&self, lot: &ComponentLot, window: &mut Window, cx: &mut Context<Self>) {
        let answer = confirmation::confirm(
            window,
            cx,
            "Supprimer ce composant ?",
            Some(&lot.deposit.component.name),
            Action::Delete,
        );
        let change = ComponentChange::Delete(lot.deposit.id.clone(), lot.revision);
        cx.spawn(async move |view, cx| {
            if answer.recv().await.is_ok() {
                let _ = view.update(cx, |this, cx| this.change(change, false, cx));
            }
        })
        .detach();
    }

    fn filter_menu(
        &self,
        filter: Filter,
        rows: &[ComponentLot],
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let selected = self.filters.get(&filter);
        let values: BTreeMap<_, _> = rows
            .iter()
            .map(|row| {
                let value = filter.value(row);
                let label = if value.is_empty() {
                    "Non renseigné".into()
                } else {
                    value.into_owned()
                };
                (filter.key(row), label)
            })
            .collect();
        let label = selected.map_or_else(
            || filter.label().into(),
            |selection| selection.label.clone(),
        );
        let mut choices: Vec<_> = values
            .into_iter()
            .map(|(key, label)| (Some(key), label))
            .collect();
        let collator = french_collator();
        choices.sort_by(|a, b| {
            if filter == Filter::Size {
                a.1.parse::<u32>()
                    .unwrap_or(u32::MAX)
                    .cmp(&b.1.parse::<u32>().unwrap_or(u32::MAX))
            } else {
                collator.compare(&a.1, &b.1)
            }
        });
        choices.insert(0, (None, filter.label().into()));
        let selected = selected.map(|selection| selection.key.clone());
        let view = cx.weak_entity();
        Button::new(("component-filter", filter as usize))
            .ghost()
            .label(label)
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for (key, label) in &choices {
                    let view = view.clone();
                    let choice = key.clone();
                    let label = label.clone();
                    menu = menu.item(
                        PopupMenuItem::new(label.clone())
                            .checked(*key == selected)
                            .on_click(move |_, _, cx| {
                                let _ = view.update(cx, |this, cx| {
                                    if let Some(key) = &choice {
                                        this.filters.insert(
                                            filter,
                                            FilterSelection {
                                                key: key.clone(),
                                                label: label.clone(),
                                            },
                                        );
                                    } else {
                                        this.filters.remove(&filter);
                                    }
                                    this.scroll.set_offset(Point::default());
                                    cx.notify();
                                });
                            }),
                    );
                }
                menu
            })
    }

    fn render_editor(&self, editor: &Editor, busy: bool, cx: &Context<Self>) -> impl IntoElement {
        let editing = editor.original.is_some();
        let waiting = !matches!(self.catalog, Catalog::Ready(_));
        card()
            .child(heading(if editing {
                "Modifier le composant"
            } else {
                "Ajouter des lots"
            }))
            .when(matches!(self.catalog, Catalog::Loading), |view| {
                view.child(muted("Chargement du catalogue Wiki…"))
            })
            .when_some(
                match &self.catalog {
                    Catalog::Failed(error) => Some(error),
                    _ => None,
                },
                |view, error| {
                    view.child(data_error("component-catalog-error", error.clone()))
                        .child(
                            Button::new("component-catalog-retry")
                                .ghost()
                                .label("Réessayer")
                                .on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.load_catalog(window, cx)
                                    }),
                                ),
                        )
                },
            )
            .children(editor.rows.iter().map(|row| {
                let id = row.id.clone();
                div()
                    .id(format!("component-form-row-{id}"))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .gap_2()
                            .child(
                                div().flex_1().min_w_0().child(muted("Composant")).child(
                                    Select::new(&row.component)
                                        .w_full()
                                        .placeholder("Choisir un composant")
                                        .search_placeholder("Rechercher par nom…")
                                        .accessibility_label("Composant")
                                        .disabled(busy || waiting),
                                ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(muted("Lieu"))
                                    .child(row.location.render(busy)),
                            )
                            .when(editor.rows.len() > 1, |line| {
                                line.child(
                                    Button::new("component-remove-row")
                                        .ghost()
                                        .label("Retirer")
                                        .disabled(busy)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(editor) = &mut this.editor {
                                                editor.rows.retain(|row| row.id != id);
                                                cx.notify();
                                            }
                                        })),
                                )
                            }),
                    )
                    .when_some(row.error.as_ref(), |line, error| {
                        line.child(data_error("component-row-error", error.clone()))
                    })
            }))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .flex_wrap()
                    .when(!editing, |actions| {
                        actions.child(
                            Button::new("component-add-row")
                                .ghost()
                                .label("+ Ajouter une ligne")
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let row = this.editor_row(None, window, cx);
                                    if let Some(editor) = &mut this.editor {
                                        editor.rows.push(row);
                                        cx.notify();
                                    }
                                })),
                        )
                    })
                    .child(
                        Button::new("component-save")
                            .primary()
                            .label(if editing {
                                "Enregistrer"
                            } else {
                                "Déposer les lots"
                            })
                            .disabled(busy || (!editing && waiting))
                            .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
                    )
                    .child(
                        Button::new("component-cancel")
                            .ghost()
                            .label("Annuler")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.editor = None;
                                this.error = None;
                                cx.notify();
                            })),
                    ),
            )
    }
}

impl Render for ComponentStock {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let data = self.data.read(cx);
        let busy = data.reading || data.saving;
        let rows = data
            .component_stock
            .as_ref()
            .map_or(&[][..], |snapshot| snapshot.rows.as_slice());
        let needle = stock_key(&self.query.read(cx).value());
        let mut filtered: Vec<_> = rows
            .iter()
            .filter(|row| matches_filters(row, &self.filters, &needle))
            .collect();
        let collator = french_collator();
        filtered.sort_by(|a, b| {
            collator
                .compare(&a.owner, &b.owner)
                .then_with(|| {
                    collator.compare(&a.deposit.component.name, &b.deposit.component.name)
                })
                .then_with(|| a.deposit.id.cmp(&b.deposit.id))
        });
        table_sort::sort(cx, Table::ComponentStock, &mut filtered, |lot, column| {
            let component = &lot.deposit.component;
            match column {
                0 => Key::text(lot.owner.as_str()),
                1 => Key::text(component.name.as_str()),
                2 => Key::text(component.classification.as_deref().unwrap_or_default()),
                3 => component.size.map_or(Key::Missing, Key::integer),
                4 => Key::text(component.grade.as_deref().unwrap_or_default()),
                5 => Key::text(component.item_class.as_deref().unwrap_or_default()),
                6 => Key::text(lot.deposit.location.as_str()),
                _ => Key::Missing,
            }
        });
        let content = div()
            .id("component-stock-scroll")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_3()
            .overflow_y_scroll()
            .scrollbar_width(px(16.0))
            .track_scroll(&self.scroll)
            .children(
                self.error
                    .as_ref()
                    .or(data.error.as_ref())
                    .map(|error| data_error("component-stock-error", error.clone())),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("component-stock-add")
                            .primary()
                            .label("+ Ajouter des lots")
                            .disabled(
                                busy || self.editor.is_some()
                                    || self.queue.is_err()
                                    || data.component_stock.is_none(),
                            )
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_editor(None, window, cx)
                            })),
                    )
                    .child(
                        div().flex_1().min_w(px(215.0)).child(
                            Input::new(&self.query)
                                .w_full()
                                .accessibility_id("component-stock.search"),
                        ),
                    )
                    .child(
                        Button::new("component-stock-refresh")
                            .ghost()
                            .label("Actualiser")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.data.update(cx, |data, cx| data.load(true, cx))
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .children(Filter::ALL.map(|filter| self.filter_menu(filter, rows, cx))),
            )
            .when(!self.pending.is_empty(), |view| {
                view.child(
                    card()
                        .child(heading("Dépôts en attente"))
                        .children(self.pending.values().map(|(deposit, error)| {
                            muted(format!(
                                "{} · {} · {}",
                                deposit.component.name,
                                deposit.location,
                                error.as_deref().unwrap_or("Enregistrement…"),
                            ))
                        }))
                        .child(
                            Button::new("component-stock-retry")
                                .ghost()
                                .label("Réessayer")
                                .disabled(busy || data.component_stock.is_none())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let deposits = this
                                        .pending
                                        .values()
                                        .map(|(deposit, _)| deposit.clone())
                                        .collect();
                                    this.send(deposits, cx);
                                })),
                        ),
                )
            })
            .children(
                self.editor
                    .as_ref()
                    .map(|editor| self.render_editor(editor, busy, cx)),
            )
            .child(
                card()
                    .p_0()
                    .gap_0()
                    .child(
                        table_row()
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(HEADING))
                            .children(HEADERS.into_iter().enumerate().map(|(column, label)| {
                                table_cell(column).child(table_sort::header(
                                    cx,
                                    Table::ComponentStock,
                                    column,
                                    label,
                                ))
                            })),
                    )
                    .children(filtered.iter().map(|lot| {
                        let edit = (*lot).clone();
                        let delete = (*lot).clone();
                        let component = &lot.deposit.component;
                        table_row()
                            .children(
                                [
                                    lot.owner.clone(),
                                    component.name.clone(),
                                    Filter::Type.value(lot).into_owned(),
                                    Filter::Size.value(lot).into_owned(),
                                    Filter::Grade.value(lot).into_owned(),
                                    Filter::Class.value(lot).into_owned(),
                                    lot.deposit.location.clone(),
                                ]
                                .into_iter()
                                .enumerate()
                                .map(|(column, value)| {
                                    table_cell(column).child(div().truncate().child(
                                        if value.is_empty() {
                                            "—".into()
                                        } else {
                                            value
                                        },
                                    ))
                                }),
                            )
                            .child(table_cell(7).when(lot.owner_id == self.member.id, |cell| {
                                cell.child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .gap_1()
                                        .child(
                                            Button::new(format!(
                                                "component-edit-{}",
                                                edit.deposit.id
                                            ))
                                            .small()
                                            .ghost()
                                            .label("Modifier")
                                            .disabled(busy || self.editor.is_some())
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.open_editor(Some(edit.clone()), window, cx)
                                            })),
                                        )
                                        .child(
                                            Button::new(format!(
                                                "component-delete-{}",
                                                delete.deposit.id
                                            ))
                                            .small()
                                            .danger()
                                            .label("Suppr.")
                                            .accessibility_label("Supprimer le composant")
                                            .disabled(busy || self.editor.is_some())
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.delete(&delete, window, cx)
                                            })),
                                        ),
                                )
                            }))
                    }))
                    .when(filtered.is_empty(), |table| {
                        table.child(
                            muted(if data.reading {
                                "Chargement des composants…"
                            } else {
                                "Aucun composant."
                            })
                            .p_3(),
                        )
                    }),
            );
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(content)
            .child(Scrollbar::vertical(&self.scroll).mode(ScrollbarMode::Always))
    }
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

fn table_cell(column: usize) -> Div {
    div().min_w_0().map(|cell| match column {
        3 | 4 => cell.w(px(56.0)).flex_shrink_0(),
        7 => cell.w(px(140.0)).flex_shrink_0(),
        _ => cell.flex_1(),
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;

    use super::{ComponentLot, Filter, FilterSelection, matches_filters, stock_key};

    #[test]
    fn combines_component_search_and_exact_dropdown_filters() {
        let lot: ComponentLot = serde_json::from_value(json!({
            "id": "cmp_test", "item_uuid": "catalogue-1", "name": "AbsoluteZero",
            "location": "Orison", "classification": "Cooler", "size": 2,
            "grade": "B", "class": "Competition", "owner_id": "member-1", "owner": "Ada", "revision": 1,
        })).unwrap();
        let mut filters = BTreeMap::from([
            (
                Filter::Owner,
                FilterSelection {
                    key: "member-1".into(),
                    label: "Ada".into(),
                },
            ),
            (
                Filter::Location,
                FilterSelection {
                    key: "orison".into(),
                    label: "Orison".into(),
                },
            ),
        ]);
        assert!(matches_filters(&lot, &filters, &stock_key("ZERO")));
        assert!(matches_filters(&lot, &filters, "competition"));
        assert!(!matches_filters(&lot, &filters, "quantum"));
        filters.get_mut(&Filter::Owner).unwrap().key = "member-2".into();
        assert!(!matches_filters(&lot, &filters, "zero"));
    }
}
