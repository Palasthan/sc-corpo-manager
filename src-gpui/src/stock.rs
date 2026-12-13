mod import;
mod ocr;

use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

use gpui_kit::{
    base::Disableable,
    component::{
        IconName, IndexPath, Sizable,
        button::{Button, ButtonVariants},
        input::{Input, InputEvent, InputState},
        menu::{DropdownMenu, PopupMenuItem},
        select::{SearchableVec, Select, SelectEvent, SelectItem, SelectState},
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
    stock_data::{StockChange, StockLot, StockUnit, format_quantity, stock_key},
    stock_ocr::{OcrInbox, OcrRow},
    theme::{BORDER, HEADING, card, heading, panel_columns},
    wiki::wiki_client,
};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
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
}

struct Form {
    original: StockLot,
    commodity: Entity<InputState>,
    choice: Option<(String, String)>,
    location: Entity<InputState>,
    quality: Entity<InputState>,
    quantity: Entity<InputState>,
    quantity_unit: StockUnit,
    note: Entity<InputState>,
    suggest_commodity: bool,
    suggest_location: bool,
    _subscriptions: Vec<Subscription>,
}

struct DepositRow {
    id: String,
    commodity: Entity<SelectState<SearchableVec<CommodityId>>>,
    quantity: Entity<InputState>,
    quantity_unit: StockUnit,
    quality: Entity<InputState>,
    location: Entity<InputState>,
    ocr: Option<OcrRow>,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

#[derive(Default)]
struct DepositSeed {
    catalog_index: Option<usize>,
    quantity: String,
    quality: String,
    location: String,
    ocr: Option<OcrRow>,
}

impl SelectItem for CommodityId {
    type Value = String;

    fn title(&self) -> SharedString {
        material_name(&self.name).into()
    }

    fn value(&self) -> &String {
        &self.uuid
    }

    fn matches(&self, query: &str) -> bool {
        let query = stock_key(query);
        stock_key(&self.name).contains(&query)
            || stock_key(&self.title()).contains(&query)
            || self.aliases.iter().any(|alias| alias.contains(&query))
    }
}

impl CommodityId {
    fn stock_unit(&self) -> StockUnit {
        // These hand-mineable commodities have no mining method in the Wiki catalogue.
        if matches!(
            self.uuid.as_str(),
            "93feeedc-6d17-4b86-b8ae-8e0f4ba56cbf"
                | "d7d39082-ba27-470c-bc9a-d9e82ce838ae"
                | "5fdfdea8-3d75-4287-85c7-f29a722ee351"
                | "2c1e1693-4d19-446c-8224-ebad36feb618"
        ) {
            return StockUnit::Pieces;
        }
        StockUnit::from_methods(self.methods.as_deref().unwrap_or_default())
    }
}

fn commodity_index(catalog: &[CommodityId], key: &str) -> Option<usize> {
    catalog
        .iter()
        .position(|row| stock_key(&row.name) == key)
        .or_else(|| {
            catalog
                .iter()
                .position(|row| stock_key(&row.title()) == key)
        })
        .or_else(|| {
            catalog
                .iter()
                .position(|row| row.aliases.iter().any(|alias| alias == key))
        })
}

impl DepositRow {
    fn lot(
        &self,
        catalog: &[CommodityId],
        member: &Member,
        now: &str,
        location: &Entity<InputState>,
        cx: &App,
    ) -> Result<StockLot, &'static str> {
        let commodity = self
            .commodity
            .read(cx)
            .selected_value()
            .and_then(|id| catalog.iter().find(|row| row.uuid == *id))
            .ok_or("Choisis une marchandise du catalogue.")?;
        let unit = commodity.stock_unit();
        let (qty, quality, location) =
            stock_fields(unit, &self.quantity, &self.quality, location, cx)?;
        Ok(StockLot {
            id: self.id.clone(),
            owner: member.handle.clone(),
            owner_id: Some(member.id.clone()),
            commodity_uuid: commodity.uuid.clone(),
            name: commodity.name.clone(),
            location,
            quality,
            qty,
            unit: Some(unit),
            note: String::new(),
            deposited_at: now.to_owned(),
            created_at: now.to_owned(),
        })
    }
}

pub struct Stock {
    data: Entity<Corporation>,
    member: Member,
    queue: Result<Rc<PendingQueue<StockLot>>, String>,
    drafts: Vec<Draft>,
    catalog: Option<Vec<CommodityId>>,
    catalog_loading: bool,
    catalog_error: Option<String>,
    tab: Tab,
    collapsed_groups: BTreeSet<(Tab, String)>,
    query: Entity<InputState>,
    owner: Option<String>,
    location: Option<String>,
    form: Option<Form>,
    batch: Vec<DepositRow>,
    batch_location: Option<EntityId>,
    ocr: ocr::OcrState,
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
        let ocr = ocr::OcrState::new(OcrInbox::open(endpoint, &member.id));
        let queue = PendingQueue::<StockLot>::open(endpoint, &member.id)
            .map(Rc::new)
            .map_err(|error| error.to_string());
        let (drafts, error) = match queue
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|queue| queue.load().map_err(|error| error.to_string()))
        {
            Ok((mut lots, unreadable)) => {
                lots.sort_by(|a, b| a.created_at.cmp(&b.created_at));
                (
                    lots.into_iter()
                        .map(|lot| Draft {
                            lot,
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
            collapsed_groups: BTreeSet::new(),
            query,
            owner: None,
            location: None,
            form: None,
            batch: Vec::new(),
            batch_location: None,
            ocr,
            relocate,
            relocation_open: false,
            error,
            _subscriptions: [query_subscription, relocate_subscription, data_subscription],
        }
    }

    pub fn load_catalog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.catalog_loading || self.catalog.is_some() {
            return;
        }
        self.catalog_loading = true;
        self.catalog_error = None;
        let request = cx.background_spawn(async {
            let mut rows = list_commodity_ids(&wiki_client()?)?;
            let names: Vec<_> = rows.iter().map(|row| row.name.as_str()).collect();
            let aliases = corpo_core::commodity_labels::commodity_aliases(&names);
            for (row, aliases) in rows.iter_mut().zip(aliases) {
                row.aliases = aliases;
            }
            Ok(rows)
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = cx.update(|window, cx| {
                let _ = view.update(cx, |this, cx| {
                    this.catalog_loading = false;
                    match result {
                        Ok(rows) => {
                            for row in &this.batch {
                                row.commodity.update(cx, |select, cx| {
                                    select.set_items(rows.clone().into(), window, cx);
                                });
                            }
                            this.catalog = Some(rows);
                            this.update_edit_unit(window, cx);
                            this.restore_ocr(window, cx);
                        }
                        Err(error) => this.catalog_error = Some(error),
                    }
                    cx.notify();
                });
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

    fn commodity_unit(&self, id: &str) -> StockUnit {
        self.catalog
            .iter()
            .flatten()
            .find(|row| row.uuid == id)
            .map_or(StockUnit::Scu, CommodityId::stock_unit)
    }

    fn open_form(&mut self, lot: StockLot, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy(cx) || !self.drafts.is_empty() || !self.batch.is_empty() {
            return;
        }
        let commodity = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(lot.name.clone())
                .placeholder("Ex. Gold (Ore)")
        });
        let location = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(lot.location.clone())
                .placeholder("Ex. Orison, Hangar perso")
        });
        let quality = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(
                    lot.quality
                        .map(|value| value.to_string())
                        .unwrap_or_default(),
                )
                .placeholder("Ex. 245")
        });
        let quantity_unit = lot.unit.unwrap_or_default();
        let quantity = cx.new(|cx| InputState::new(window, cx).default_value(lot.qty.to_string()));
        let note = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(lot.note.clone())
                .placeholder("Optionnel")
        });
        let subscriptions = [&commodity, &location, &quality, &quantity, &note]
            .into_iter()
            .enumerate()
            .map(|(index, field)| {
                cx.subscribe_in(
                    field,
                    window,
                    move |this, _, event, window, cx| match event {
                        InputEvent::PressEnter { .. } => this.submit(cx),
                        InputEvent::Focus | InputEvent::Change if index < 2 => {
                            if index == 0 && matches!(event, InputEvent::Change) {
                                this.update_edit_unit(window, cx);
                            }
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
                    },
                )
            })
            .collect();
        let choice = Some((lot.commodity_uuid.clone(), lot.name.clone()));
        self.form = Some(Form {
            original: lot,
            commodity: commodity.clone(),
            choice,
            location,
            quality,
            quantity,
            quantity_unit,
            note,
            suggest_commodity: false,
            suggest_location: false,
            _subscriptions: subscriptions,
        });
        self.error = None;
        commodity.read(cx).focus_handle(cx).focus(window, cx);
        self.load_catalog(window, cx);
        cx.notify();
    }

    fn edit_commodity(&self, form: &Form, cx: &App) -> Option<(String, String)> {
        let name = stock_key(&form.commodity.read(cx).value());
        form.choice
            .as_ref()
            .filter(|(_, picked)| stock_key(picked) == name)
            .cloned()
            .or_else(|| {
                let catalog = self.catalog.as_deref()?;
                let row = &catalog[commodity_index(catalog, &name)?];
                Some((row.uuid.clone(), row.name.clone()))
            })
    }

    fn update_edit_unit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &self.form else { return };
        let Some((id, _)) = self.edit_commodity(form, cx) else {
            return;
        };
        let unit = if id == form.original.commodity_uuid {
            form.original.unit.unwrap_or_default()
        } else {
            self.commodity_unit(&id)
        };
        let form = self.form.as_mut().unwrap();
        if unit == form.quantity_unit {
            return;
        }
        form.quantity_unit = unit;
        form.quantity
            .update(cx, |input, cx| input.set_value("", window, cx));
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.busy(cx) || !self.drafts.is_empty() {
            return;
        }
        let Some(form) = &self.form else { return };
        let Some((commodity_uuid, name)) = self.edit_commodity(form, cx) else {
            self.error = Some("Choisis une marchandise du catalogue.".into());
            cx.notify();
            return;
        };
        let (qty, quality, location) = match stock_fields(
            form.quantity_unit,
            &form.quantity,
            &form.quality,
            &form.location,
            cx,
        ) {
            Ok(fields) => fields,
            Err(error) => {
                self.error = Some(error.into());
                cx.notify();
                return;
            }
        };
        let lot = StockLot {
            owner: self.member.handle.clone(),
            owner_id: Some(self.member.id.clone()),
            commodity_uuid,
            name,
            location,
            quality,
            qty,
            unit: Some(form.quantity_unit),
            note: form.note.read(cx).value().trim().to_owned(),
            ..form.original.clone()
        };
        self.change(StockChange::Edit(lot), cx);
    }

    fn add_deposit_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy(cx) || !self.drafts.is_empty() {
            return;
        }
        self.form = None;
        self.error = None;
        self.batch_location = None;
        let row = self.make_deposit_row(DepositSeed::default(), window, cx);
        row.commodity.read(cx).focus_handle(cx).focus(window, cx);
        self.batch.push(row);
        self.load_catalog(window, cx);
        cx.notify();
    }

    fn make_deposit_row(
        &self,
        seed: DepositSeed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DepositRow {
        let catalog = self.catalog.clone().unwrap_or_default();
        let selected = seed.catalog_index.map(IndexPath::new);
        let quantity_unit = seed
            .catalog_index
            .map(|index| catalog[index].stock_unit())
            .or_else(|| seed.ocr.as_ref().map(|lot| lot.unit))
            .unwrap_or_default();
        let commodity =
            cx.new(|cx| SelectState::new(catalog.into(), selected, window, cx).searchable(true));
        let quantity = cx.new(|cx| InputState::new(window, cx).default_value(seed.quantity));
        let quality = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(seed.quality)
                .placeholder("Optionnel")
        });
        let location = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(seed.location)
                .placeholder("Ex. Orison")
        });
        let subscriptions = [
            cx.subscribe(&location, |this, input, event, cx| {
                if matches!(event, InputEvent::Change) {
                    this.save_ocr_input(&input, cx);
                }
                if matches!(event, InputEvent::Focus | InputEvent::Change) {
                    this.batch_location = Some(input.entity_id());
                    cx.notify();
                }
            }),
            cx.subscribe(&quantity, Self::close_batch_locations_on_focus),
            cx.subscribe(&quality, Self::close_batch_locations_on_focus),
            cx.subscribe_in(
                &commodity,
                window,
                |this,
                 select,
                 SelectEvent::Confirm(id): &SelectEvent<SearchableVec<CommodityId>>,
                 window,
                 cx| {
                    this.batch_location = None;
                    let unit = id
                        .as_deref()
                        .map_or(StockUnit::Scu, |id| this.commodity_unit(id));
                    if let Some(row) = this.batch.iter_mut().find(|row| &row.commodity == select)
                        && unit != row.quantity_unit
                    {
                        row.quantity_unit = unit;
                        row.quantity
                            .update(cx, |input, cx| input.set_value("", window, cx));
                    }
                    if let Some(row) = this.batch.iter().position(|row| &row.commodity == select) {
                        this.save_ocr_review(row, cx);
                    }
                    cx.notify();
                },
            ),
        ];
        DepositRow {
            id: seed
                .ocr
                .as_ref()
                .map(|row| row.id.clone())
                .unwrap_or_else(|| format!("st_{}", uuid::Uuid::new_v4())),
            commodity,
            quantity,
            quantity_unit,
            quality,
            location,
            ocr: seed.ocr,
            error: None,
            _subscriptions: subscriptions.into(),
        }
    }

    fn close_batch_locations_on_focus(
        &mut self,
        input: Entity<InputState>,
        event: &InputEvent,
        cx: &mut Context<Self>,
    ) {
        if matches!(event, InputEvent::Change) {
            self.save_ocr_input(&input, cx);
        }
        if matches!(event, InputEvent::Focus) {
            self.batch_location = None;
            cx.notify();
        }
    }

    fn submit_deposits(&mut self, cx: &mut Context<Self>) {
        if self.busy(cx) || !self.drafts.is_empty() || self.batch.is_empty() {
            return;
        }
        let Some(catalog) = &self.catalog else { return };
        let now = Timestamp::now().to_string();
        let mut lots = Vec::with_capacity(self.batch.len());
        for row in &mut self.batch {
            let location = self.ocr.deposit_location(row);
            let result = row.lot(catalog, &self.member, &now, location, cx);
            row.error = result.as_ref().err().map(|message| (*message).to_owned());
            lots.push(result);
        }
        let Ok(lots) = lots.into_iter().collect::<Result<Vec<_>, _>>() else {
            cx.notify();
            return;
        };
        self.batch_location = None;
        let mut pending = Vec::new();
        self.batch = std::mem::take(&mut self.batch)
            .into_iter()
            .zip(lots)
            .filter_map(|(mut row, lot)| {
                let saved = self
                    .queue
                    .as_ref()
                    .map_err(Clone::clone)
                    .and_then(|queue| queue.save(&lot).map_err(|error| error.to_string()));
                match saved {
                    Ok(()) => {
                        if row.ocr.is_some()
                            && let Err(error) = self.ocr.release(&row.id)
                        {
                            self.drafts.push(Draft {
                                lot,
                                error: Some(error),
                            });
                            return None;
                        }
                        pending.push(lot);
                        None
                    }
                    Err(error) => {
                        row.error = Some(format!(
                            "Impossible de conserver le dépôt en attente. {error}"
                        ));
                        Some(row)
                    }
                }
            })
            .collect();
        self.clean_ocr_locations();
        self.drafts.extend(
            pending
                .iter()
                .cloned()
                .map(|lot| Draft { lot, error: None }),
        );
        self.deposit(pending, cx);
        cx.notify();
    }

    fn deposit(&mut self, lots: Vec<StockLot>, cx: &mut Context<Self>) {
        if lots.is_empty() || self.busy(cx) {
            return;
        }
        self.error = None;
        let ids: BTreeSet<_> = lots.iter().map(|lot| lot.id.clone()).collect();
        for draft in &mut self.drafts {
            if ids.contains(&draft.lot.id) {
                draft.error = None;
            }
        }
        let queue = self.queue.as_ref().ok().cloned();
        let view = cx.weak_entity();
        self.data.update(cx, |data, cx| {
            data.deposit_stock(
                lots,
                move |result, cx| {
                    let mut cleanup_error = None;
                    if let (Ok(statuses), Some(queue)) = (&result, &queue) {
                        for (id, status) in statuses {
                            if status.is_ok()
                                && let Err(error) = queue.remove(id)
                            {
                                cleanup_error = Some(format!(
                                    "Dépôt confirmé. Impossible de nettoyer le brouillon. {error}"
                                ));
                            }
                        }
                    }
                    cx.defer(move |cx| {
                        let statuses: BTreeMap<_, _> = match result {
                            Ok(statuses) => statuses.into_iter().collect(),
                            Err(error) => {
                                ids.into_iter().map(|id| (id, Err(error.clone()))).collect()
                            }
                        };
                        let _ = view.update(cx, |this, cx| {
                            this.error = cleanup_error;
                            this.drafts
                                .retain_mut(|draft| match statuses.get(&draft.lot.id) {
                                    Some(Ok(())) => false,
                                    Some(Err(error)) => {
                                        draft.error = Some(error.clone());
                                        true
                                    }
                                    None => true,
                                });
                            cx.notify();
                        });
                    });
                },
                cx,
            )
        });
        cx.notify();
    }

    fn retry_deposit(&mut self, mut lot: StockLot, unit: StockUnit, cx: &mut Context<Self>) {
        if self.busy(cx) {
            return;
        }
        if let Err(error) = self.ocr.release_pending(&lot.id) {
            self.error = Some(error);
            cx.notify();
            return;
        }
        if lot.unit.is_none() {
            if self.catalog.is_none() {
                return;
            }
            if let Err(error) = lot.classify_legacy_draft(unit) {
                self.error = Some(error.into());
                cx.notify();
                return;
            }
            let saved = self
                .queue
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|queue| queue.save(&lot).map_err(|error| error.to_string()));
            if let Err(error) = saved {
                self.error = Some(format!("Impossible de reprendre le brouillon. {error}"));
                cx.notify();
                return;
            }
            if let Some(draft) = self.drafts.iter_mut().find(|draft| draft.lot.id == lot.id) {
                draft.lot = lot.clone();
            }
        }
        self.deposit(vec![lot], cx);
    }

    fn change(&mut self, change: StockChange, cx: &mut Context<Self>) {
        if self.busy(cx) {
            return;
        }
        let editing = matches!(&change, StockChange::Edit(_));
        let moving = matches!(&change, StockChange::Move { .. });
        self.error = None;
        let view = cx.weak_entity();
        self.data.update(cx, |data, cx| {
            data.change_stock(
                change,
                move |result, cx| {
                    cx.defer(move |cx| {
                        let _ = view.update(cx, |this, cx| {
                            match result {
                                Ok(()) => {
                                    if editing {
                                        this.form = None;
                                    }
                                    if moving {
                                        this.relocation_open = false;
                                        this.location = None;
                                    }
                                }
                                Err(error) => this.error = Some(error),
                            }
                            cx.notify();
                        });
                    });
                },
                cx,
            )
        });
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
                        .disabled(busy || !self.batch.is_empty())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_form(edit.clone(), window, cx)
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
        let query = form.commodity.read(cx).value();
        let matching: Vec<_> = self
            .catalog
            .iter()
            .flatten()
            .filter(|choice| choice.matches(&query))
            .take(8)
            .collect();
        let probe = stock_key(&form.location.read(cx).value());
        card()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(heading("Modifier le lot"))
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
                                    this.update_edit_unit(window, cx);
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
                    .child(field(
                        form.quantity_unit.field_label(),
                        &form.quantity,
                        busy,
                    ))
                    .child(field("Qualité (optionnel)", &form.quality, busy)),
            )
            .child(field("Note", &form.note, busy))
            .child(
                Button::new("stock-submit")
                    .primary()
                    .disabled(busy)
                    .label("Enregistrer la modification")
                    .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
            )
    }

    fn deposit_form(
        &self,
        locations: &BTreeMap<String, String>,
        locked: bool,
        cx: &Context<Self>,
    ) -> Div {
        let mut displayed_sessions = BTreeSet::new();
        card()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(heading("Ajouter des lots"))
                    .child(
                        Button::new("stock-close-batch")
                            .ghost()
                            .label("Fermer")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.close_batch(window, cx)),
                            ),
                    ),
            )
            .children(self.batch.iter().map(|row| {
                let id = row.id.clone();
                let location_id = row.location.entity_id();
                let location = row.location.clone();
                let query = stock_key(&location.read(cx).value());
                div()
                    .id(format!("stock-deposit-{id}"))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(row.ocr.as_ref().and_then(|source| {
                        displayed_sessions
                            .insert(source.session.clone())
                            .then(|| self.ocr_location(&source.session, locked))
                    }))
                    .children(row.ocr.as_ref().and_then(|source| {
                        let missing = row.commodity.read(cx).selected_value().is_none();
                        let mismatch = row.quantity_unit != source.unit;
                        (missing || mismatch).then(|| {
                            muted(format!(
                                "Lecture OCR : {} · {} · {} Q. {}",
                                source.cls,
                                source.unit.display(source.qty),
                                source.q,
                                if missing {
                                    "Choisis la marchandise correspondante."
                                } else {
                                    "Vérifie la quantité dans l’unité du catalogue."
                                }
                            ))
                        })
                    }))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .items_end()
                            .child(
                                div().flex_1().min_w_0().child(muted("Marchandise")).child(
                                    Select::new(&row.commodity)
                                        .w_full()
                                        .placeholder(if self.catalog_loading {
                                            "Chargement…"
                                        } else {
                                            "Choisir une marchandise"
                                        })
                                        .search_placeholder("Rechercher une marchandise…")
                                        .accessibility_label("Marchandise")
                                        .disabled(locked || self.catalog.is_none()),
                                ),
                            )
                            .child(div().w(px(110.)).child(field(
                                row.quantity_unit.field_label(),
                                &row.quantity,
                                locked,
                            )))
                            .child(
                                div()
                                    .w(px(90.))
                                    .child(field("Qualité", &row.quality, locked)),
                            )
                            .when(row.ocr.is_none(), |line| {
                                line.child(field("Lieu", &row.location, locked))
                            })
                            .child(
                                Button::new("stock-remove-deposit-row")
                                    .ghost()
                                    .label("Retirer")
                                    .accessibility_label("Retirer cette ligne")
                                    .disabled(
                                        locked || (self.batch.len() == 1 && row.ocr.is_none()),
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.remove_deposit_row(location_id, cx);
                                    })),
                            ),
                    )
                    .when(
                        row.ocr.is_none() && !locked && self.batch_location == Some(location_id),
                        |line| {
                            line.child(
                                div().flex().flex_wrap().justify_end().gap_1().children(
                                    locations
                                        .iter()
                                        .filter(|(key, _)| key.contains(&query))
                                        .take(8)
                                        .map(|(key, label)| {
                                            let value = label.clone();
                                            let input = location.clone();
                                            Button::new(format!("stock-deposit-location-{key}"))
                                                .small()
                                                .ghost()
                                                .label(value.clone())
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        input.update(cx, |input, cx| {
                                                            input.set_value(
                                                                value.clone(),
                                                                window,
                                                                cx,
                                                            )
                                                        });
                                                        this.save_ocr_input(&input, cx);
                                                        this.batch_location = None;
                                                        cx.notify();
                                                    },
                                                ))
                                        }),
                                ),
                            )
                        },
                    )
                    .children(
                        row.error
                            .as_ref()
                            .map(|error| data_error("stock-deposit-error", error.clone())),
                    )
            }))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        Button::new("stock-add-deposit-row")
                            .ghost()
                            .label("+ Ajouter une ligne")
                            .disabled(locked)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.add_deposit_row(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("stock-open-json")
                            .ghost()
                            .label("Importer un JSON")
                            .disabled(locked || self.catalog.is_none())
                            .on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.open_json_import(window, cx)
                                }),
                            ),
                    )
                    .child(
                        Button::new("stock-start-ocr")
                            .ghost()
                            .label("Capturer avec l’OCR")
                            .disabled(locked || self.ocr.active)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.start_ocr(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("stock-submit-deposits")
                            .primary()
                            .label("Enregistrer les lots")
                            .disabled(locked || self.catalog.is_none())
                            .on_click(cx.listener(|this, _, _, cx| this.submit_deposits(cx))),
                    ),
            )
    }

    fn group_card(
        &self,
        group: &StockGroup<'_>,
        pending_rows: &BTreeSet<String>,
        locked: bool,
        cx: &Context<Self>,
    ) -> Div {
        let group_key = (self.tab, stock_key(&group.label));
        let expanded = !self.collapsed_groups.contains(&group_key);
        let label = if group.label.trim().is_empty() {
            "Non renseigné"
        } else {
            &group.label
        };
        let button_id = format!("stock-group-{}", group_key.1);
        card()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().min_w_0().flex_1().child(heading(label.to_owned())))
                    .child(muted(format!("{} SCU", format_quantity(group.total))))
                    .child(
                        Button::new(button_id)
                            .ghost()
                            .small()
                            .icon(if expanded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .accessibility_label(if expanded {
                                format!("Replier {label}")
                            } else {
                                format!("Déployer {label}")
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.collapsed_groups.remove(&group_key) {
                                    this.collapsed_groups.insert(group_key.clone());
                                }
                                cx.notify();
                            })),
                    ),
            )
            .when(expanded, |panel| {
                panel.children(group.lots.iter().map(|lot| {
                    table_row()
                        .px_0()
                        .items_start()
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .child(row_title(lot, pending_rows))
                                .child(muted(format!(
                                    "{} · {} · {}",
                                    lot.quantity_label(),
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
            })
    }

    fn remove_deposit_row(&mut self, location_id: EntityId, cx: &mut Context<Self>) {
        if let Err(error) = self.discard_ocr_row(location_id) {
            self.ocr.error = Some(error);
            cx.notify();
            return;
        }
        self.batch
            .retain(|row| row.location.entity_id() != location_id);
        self.clean_ocr_locations();
        if self.batch_location == Some(location_id) {
            self.batch_location = None;
        }
        cx.notify();
    }
}

impl Render for Stock {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let data = self.data.read(cx);
        let busy = data.reading || data.saving;
        let locked = busy || !self.drafts.is_empty();
        let depositing = self.drafts.iter().any(|draft| draft.error.is_none());
        let failed_drafts = || {
            self.drafts
                .iter()
                .filter_map(|draft| Some((&draft.lot, draft.error.as_deref()?)))
        };
        let mut lots = self.rows(cx).to_vec();
        let mut pending_rows = BTreeSet::new();
        for (lot, _) in failed_drafts() {
            if let Some(row) = lots.iter().find(|row| row.same_deposit(lot, &self.member)) {
                pending_rows.insert(row.id.clone());
            } else {
                pending_rows.insert(lot.id.clone());
                lots.insert(0, lot.clone());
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
                    4 => Key::integer(lot.volume_milli()),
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
        let total: i128 = lots.iter().map(StockLot::volume_milli).sum();
        let groups = if self.tab == Tab::Table {
            Vec::new()
        } else {
            stock_groups(&filtered, self.tab)
        };
        let stock = div()
            .id("stock-scroll")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_3()
            .overflow_y_scroll()
            .child(muted(
                "Les dépôts de même membre, marchandise, lieu, qualité et unité fusionnent automatiquement.",
            ))
            .children(self.ocr.message.as_ref().map(|message| muted(message.clone())))
            .children(self.ocr.error.as_ref().map(|error| data_error("stock-ocr-error", error.clone())))
            .children(
                self.error
                    .as_ref()
                    .or(data.error.as_ref())
                    .map(|error| data_error("stock-error", error.clone())),
            )
            .children(failed_drafts().map(|(lot, error)| {
                let expected_unit = lot.unit.unwrap_or_else(|| self.commodity_unit(&lot.commodity_uuid));
                let fractional_legacy = lot.unit.is_none()
                    && expected_unit == StockUnit::Pieces && lot.qty.fract() != 0.0;
                let unit = if fractional_legacy { StockUnit::Scu } else { expected_unit };
                let prefix = format!(
                    "{} · {} · {}",
                    material_name(&lot.name),
                    unit.display(lot.qty),
                    lot.location
                );
                let lot = lot.clone();
                let waiting_for_catalog = lot.unit.is_none() && self.catalog.is_none();
                card()
                    .child(muted(format!("{prefix} à confirmer · {error}")))
                    .when(fractional_legacy, |card| {
                        card.child(muted("Ce brouillon contient une fraction d’unité. Vérifie le volume avant de le renvoyer en SCU."))
                    })
                    .child(
                        Button::new(format!("stock-retry-{}", lot.id))
                            .ghost()
                            .label(if fractional_legacy { "Réessayer en SCU" } else { "Réessayer" })
                            .disabled(busy || waiting_for_catalog)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.retry_deposit(lot.clone(), unit, cx)
                            })),
                    )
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
                            .label("+ Ajouter des lots")
                            .disabled(locked || !self.batch.is_empty())
                            .on_click(
                                cx.listener(|this, _, window, cx| this.add_deposit_row(window, cx)),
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
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.error = None;
                                this.data.update(cx, |data, cx| data.load(true, cx));
                                this.load_catalog(window, cx);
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
            .when(!self.batch.is_empty(), |view| {
                view.child(self.deposit_form(&locations, locked, cx))
            })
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
                                        "Quantité",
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
                                        lot.quantity_label(),
                                        deposit_date(lot, true),
                                    ]
                                    .map(|value| table_cell().child(value)),
                                )
                                .child(table_cell().child(self.actions(lot, locked, cx)))
                        })),
                )
            })
            .when(!groups.is_empty(), |view| {
                view.child(panel_columns(
                    window.viewport_size().width,
                    groups.iter().map(|group| self.group_card(group, &pending_rows, locked, cx)),
                ))
            })
            .when(filtered.is_empty() && !depositing, |view| {
                view.child(muted(if data.reading {
                    "Chargement des lots…"
                } else {
                    "Aucun lot."
                }))
            });
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_3()
            .when(depositing, |view| {
                view.child(card().child(muted("Enregistrement des lots…")))
            })
            .child(stock)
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
                label: label.clone(),
                total: 0,
                lots: Vec::new(),
            });
        group.total += row.volume_milli();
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
        .map_or_else(|| "—".into(), |value| format!("{value} Q"))
}

fn stock_fields(
    unit: StockUnit,
    quantity: &Entity<InputState>,
    quality: &Entity<InputState>,
    location: &Entity<InputState>,
    cx: &App,
) -> Result<(f64, Option<f64>, String), &'static str> {
    let qty = unit.parse(&quantity.read(cx).value())?;
    let quality_input = quality.read(cx).value();
    let quality = if quality_input.trim().is_empty() {
        None
    } else {
        Some(
            quality_input
                .trim()
                .replace(',', ".")
                .parse::<f64>()
                .ok()
                .filter(|value| value.is_finite() && *value >= 0.0)
                .ok_or("Saisis une qualité positive ou laisse le champ vide.")?,
        )
    };
    let location = location.read(cx).value().trim().to_owned();
    if location.is_empty() {
        return Err("Saisis un lieu de stockage.");
    }
    Ok((qty, quality, location))
}

#[cfg(all(test, windows))]
mod tests {
    use std::{rc::Rc, time::Duration};

    use gpui_kit::{AppContext, Context, Window, WindowOptions, component::WindowExt};
    use serde_json::json;

    use super::{CommodityId, Corporation, SelectItem, Stock};
    use crate::{
        backend::tests::fixture, connection::Connection, corporation::View, stock_ocr::OcrInbox,
    };

    #[test]
    #[ignore = "requires the Windows desktop and a temporary LOCALAPPDATA directory"]
    fn stock_form_validates_the_batch_before_sending_and_preserves_edit_notes() {
        run_stock_form_case();
    }

    fn run_stock_form_case() {
        let profile = json!({"id": "pilot-1", "handle": "Ada", "display_name": "Ada"});
        let saved_lot = |id, location, note| {
            let (commodity, name, qty, unit) = if id == "lot-2" {
                ("feynmaline", "Feynmaline", 99.0, "u")
            } else {
                ("gold", "Gold", 1.125, "scu")
            };
            json!({"ok": true, "item": {
                "id": id, "owner": "Ada", "owner_id": "pilot-1", "commodity_uuid": commodity,
                "name": name, "qty": qty, "unit": unit, "location": location, "note": note
            }})
        };
        let historical = json!({
            "id": "legacy", "owner": "Ada", "owner_id": "pilot-1",
            "commodity_uuid": "feynmaline", "name": "Feynmaline",
            "qty": 99.0, "unit": "u", "location": "Everus", "deposited_at": "2026-01-01T10:00:00Z"
        });
        let mut corrected = historical.clone();
        corrected["qty"] = json!(100.0);
        let (api, server) = fixture(vec![
            json!({"ok": true, "member": profile}),
            json!({"ok": true, "items": [historical]}),
            json!({"ok": false, "error": "Action inconnue"}),
            saved_lot("lot-1", "Orison", "Note historique"),
            saved_lot("lot-2", "Area18", ""),
            json!({"ok": true, "items": [
                saved_lot("lot-1", "Orison", "Note historique")["item"],
                saved_lot("lot-2", "Area18", "")["item"],
                historical
            ]}),
            json!({"ok": true, "item": {"rows": [corrected], "removed": []}}),
            json!({"ok": true, "items": [
                saved_lot("lot-1", "Orison", "Note historique")["item"],
                saved_lot("lot-2", "Area18", "")["item"],
                corrected
            ]}),
        ]);
        let member = api.member().map_err(|error| error.message()).unwrap();
        let finished = Rc::new(std::cell::Cell::new(false));
        let completed = finished.clone();
        gpui_kit::application()
            .with_assets(gpui_kit::assets::Assets)
            .run(move |cx| {
                gpui_kit::init(cx);
                gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                    let handle = window.window_handle();
                    let account = cx.new(|cx| Connection::new(window, cx));
                    account.update(cx, |account, cx| {
                        account.install_test_session(api, member.clone(), cx)
                    });
                    let api = account.read(cx).api().unwrap().clone();
                    let data = cx.new(|_| Corporation::new(api, account.downgrade()));
                    let view = cx.new(|cx| {
                        let mut view =
                            Stock::new(data.clone(), "stock-form-fixture", member, window, cx);
                        view.catalog = Some(vec![
                            CommodityId {
                                uuid: "gold".into(),
                                name: "Gold".into(),
                                methods: Some(vec!["Ship".into()]),
                                aliases: vec![],
                            },
                            CommodityId {
                                uuid: "feynmaline".into(),
                                name: "Feynmaline".into(),
                                methods: Some(vec!["Ground Vehicle".into()]),
                                aliases: vec![],
                            },
                        ]);
                        view
                    });
                    data.update(cx, |data, cx| data.visit(Some(View::Stock), cx));
                    let executor = cx.background_executor().clone();
                    let stock = view.clone();
                    cx.spawn(async move |cx| {
                        let _account = account;
                        let mut step = 0;
                        for _ in 0..200 {
                            executor.timer(Duration::from_millis(25)).await;
                            if cx.update(|cx| stock.read(cx).busy(cx)) {
                                continue;
                            }
                            cx.update(|cx| {
                                cx.update_window(handle, |_, window, cx| {
                                    stock.update(cx, |stock, cx| {
                                        assert!(stock.drafts.is_empty());
                                        match step {
                                            0 => {
                                                for _ in 0..3 {
                                                    stock.add_deposit_row(window, cx);
                                                }
                                                stock.open_json_import(window, cx);
                                            }
                                            1 => {
                                                assert!(window.has_active_dialog(cx));
                                                window.close_dialog(cx);
                                                enter_incomplete_batch(stock, window, cx);
                                            }
                                            2 => {
                                                let removed = stock.batch[1].location.entity_id();
                                                stock.remove_deposit_row(removed, cx);
                                                stock.add_deposit_row(window, cx);
                                                let json =
                                                    r#"[{"cls":"feynmaline","q":0,"qty":99}]"#;
                                                assert!(
                                                    stock
                                                        .import_json(json, " ", window, cx)
                                                        .is_err()
                                                );
                                                stock
                                                    .import_json(json, " Area18 ", window, cx)
                                                    .unwrap();
                                                assert_eq!(stock.batch.len(), 2);
                                                // Use the companion's actual on-disk contract, then
                                                // exercise recovery, review and the grouped API.
                                                stock.remove_deposit_row(stock.batch[1].location.entity_id(), cx);
                                                let inbox = OcrInbox::open("stock-form-fixture", &stock.member.id).unwrap();
                                                let gem = json!({"cls":"feynmaline","qty":99,"unit":"u","q":0});
                                                inbox.publish_fixture(json!({"version":1,"lots":[gem,gem,
                                                    {"cls":"feynmaline","qty":0.001,"unit":"scu","q":500},
                                                    {"cls":"illisible","qty":0.675,"unit":"scu","q":377}
                                                ]}));
                                                stock.refresh_ocr(window, cx);
                                                assert_eq!(stock.batch.len(), 5);
                                                assert_ne!(stock.batch[1].id, stock.batch[2].id);
                                                assert_eq!(stock.batch[1].quantity.read(cx).value(), "99");
                                                assert!(stock.batch[3].quantity.read(cx).value().is_empty());
                                                assert!(stock.batch[4].commodity.read(cx).selected_value().is_none());
                                                stock.ocr.deposit_location(&stock.batch[1]).update(cx, |input,cx| {
                                                    input.set_value("Area18", window, cx);
                                                });
                                                assert_eq!(stock.batch[0].location.read(cx).value(), "Orison");
                                                assert!(stock.batch[1].location.read(cx).value().is_empty());
                                                for index in (2..5).rev() {
                                                    stock.remove_deposit_row(stock.batch[index].location.entity_id(), cx);
                                                }
                                                stock.submit_deposits(cx);
                                                assert!(inbox.load().unwrap().is_empty());
                                            }
                                            3 => correct_historical_lot(stock, window, cx),
                                            _ => completed.set(true),
                                        };
                                        step += 1;
                                    });
                                })
                                .unwrap()
                            });
                            if completed.get() {
                                cx.update(|cx| cx.quit());
                                return;
                            }
                        }
                        cx.update(|cx| cx.quit());
                    })
                    .detach();
                    view
                })
                .unwrap();
            });
        assert!(finished.get());
        let calls = server.join().unwrap();
        assert_eq!(calls[2]["action"], "stock_deposit_many");
        assert_eq!(calls[3]["data"]["location"], "Orison");
        assert_eq!(calls[3]["data"]["quality"], serde_json::Value::Null);
        assert_eq!(calls[4]["data"]["location"], "Area18");
        assert_eq!(calls[4]["data"]["quality"], 0.0);
        assert_eq!(calls[3]["data"]["qty"], 1.125);
        assert_eq!(calls[3]["data"]["unit"], "scu");
        assert_eq!(calls[4]["data"]["qty"], 99.0);
        assert_eq!(calls[4]["data"]["unit"], "u");
        assert_eq!(calls[6]["action"], "stock_edit");
        assert_eq!(calls[6]["id"], "legacy");
        assert_eq!(calls[6]["data"]["qty"], 100.0);
        assert_eq!(calls[6]["data"]["unit"], "u");
    }

    fn enter_incomplete_batch(stock: &mut Stock, window: &mut Window, cx: &mut Context<Stock>) {
        let removed = stock.batch[1].location.entity_id();
        stock.remove_deposit_row(removed, cx);
        for row in &stock.batch {
            row.commodity.update(cx, |select, cx| {
                select.set_selected_value(&"gold".into(), window, cx)
            });
            row.quantity
                .update(cx, |input, cx| input.set_value("1,125", window, cx));
        }
        stock.batch[0]
            .location
            .update(cx, |input, cx| input.set_value("Orison", window, cx));
        stock.submit_deposits(cx);
        assert_eq!(stock.batch.len(), 2);
        assert!(stock.batch[0].error.is_none());
        assert!(stock.batch[1].error.is_some());
        assert!(stock.drafts.is_empty());
    }

    fn correct_historical_lot(stock: &mut Stock, window: &mut Window, cx: &mut Context<Stock>) {
        assert!(stock.batch.is_empty());
        assert_eq!(stock.rows(cx).len(), 3);
        let row = stock
            .rows(cx)
            .iter()
            .find(|row| row.location == "Orison")
            .unwrap()
            .clone();
        stock.open_form(row, window, cx);
        assert_eq!(
            stock.form.as_ref().unwrap().note.read(cx).value(),
            "Note historique"
        );
        let historical = stock
            .rows(cx)
            .iter()
            .find(|row| row.id == "legacy")
            .unwrap()
            .clone();
        stock.open_form(historical, window, cx);
        let quantity = stock.form.as_ref().unwrap().quantity.clone();
        assert_eq!(quantity.read(cx).value(), "99");
        quantity.update(cx, |input, cx| input.set_value("100", window, cx));
        stock.submit(cx);
    }

    #[test]
    fn stock_commodity_search_matches_catalogue_names_and_display_labels() {
        let gold = CommodityId {
            uuid: "gold".into(),
            name: "Gold (Ore)".into(),
            methods: None,
            aliases: vec!["golderz".into()],
        };
        assert!(gold.matches(" ORE "));
        assert!(gold.matches("Minerai"));
        assert!(gold.matches("Golderz"));
        assert!(!gold.matches("Copper"));
    }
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
