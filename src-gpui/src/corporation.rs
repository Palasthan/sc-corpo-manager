use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui_kit::*;
use icu_collator::{Collator, options::CollatorOptions};
use icu_locale::locale;
use jiff::{Timestamp, tz::TimeZone};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{
    backend::{ApiError, Authenticated, Member, SavedPresence},
    component_stock_data::{
        self, ComponentChange, ComponentDeposit, ComponentLot, ComponentUpdate,
    },
    connection::Connection,
    expenses::{Expense, ExpenseChange, ExpenseLedger, ExpenseUpdate, Receipt},
    refinery_data::{RefineryChange, RefineryJob},
    salvage_data::{SalvageChange, SalvageSession},
    stock_data::{StockChange, StockLot, StockUpdate, send_stock_deposits, sort_stock},
};

const TTL: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum View {
    Reputations,
    Dashboard,
    Members,
    Planning,
    Fleet,
    Tricount,
    Refinery,
    Hangar,
    Blueprints,
    Salvage,
    Stock,
    ComponentStock,
}

pub struct Corporation {
    api: Arc<Authenticated>,
    account: WeakEntity<Connection>,
    target: Option<View>,
    pub members: Option<Snapshot<Member>>,
    pub reputations: Option<Snapshot<crate::reputations::Profile>>,
    pub reputation_labels: corpo_core::reputation::Labels,
    pub presence_link: crate::notifications::PresenceLink,
    pub presence_synced: bool,
    directory_revision: u64,
    pub ships: Option<Snapshot<Ship>>,
    pub operations: Option<Snapshot<Operation>>,
    pub participants: Option<Snapshot<Participant>>,
    pub tricount: Option<TricountSnapshot>,
    pub refinery: Option<Snapshot<RefineryJob>>,
    pub salvage: Option<Snapshot<SalvageSession>>,
    pub stock: Option<Snapshot<StockLot>>,
    pub component_stock: Option<Snapshot<ComponentLot>>,
    pub reading: bool,
    pub saving: bool,
    pending_invalidations: Vec<String>,
    pub error: Option<String>,
}

impl Corporation {
    pub fn new(api: Arc<Authenticated>, account: WeakEntity<Connection>) -> Self {
        Self {
            api,
            account,
            target: None,
            members: None,
            reputations: None,
            reputation_labels: Default::default(),
            presence_link: Default::default(),
            presence_synced: false,
            directory_revision: 0,
            ships: None,
            operations: None,
            participants: None,
            tricount: None,
            refinery: None,
            salvage: None,
            stock: None,
            component_stock: None,
            reading: false,
            saving: false,
            pending_invalidations: Vec::new(),
            error: None,
        }
    }

    pub fn belongs_to(&self, api: &Arc<Authenticated>) -> bool {
        Arc::ptr_eq(api, &self.api)
    }

    pub fn apply_member_role(&mut self, updated: Member, cx: &mut Context<Self>) {
        if let Some(snapshot) = &mut self.members {
            if let Some(existing) = snapshot.rows.iter_mut().find(|m| m.id == updated.id) {
                existing.role = updated.role;
            } else {
                snapshot.rows.push(updated);
            }
            cx.notify();
        }
    }

    pub fn visit(&mut self, target: Option<View>, cx: &mut Context<Self>) {
        if self.target != target {
            self.target = target;
            self.error = None;
            self.load(false, cx);
            cx.notify();
        }
    }

    pub fn load(&mut self, force: bool, cx: &mut Context<Self>) {
        let Some(target) = self.target else { return };
        if self.reading || self.saving {
            return;
        }
        let tables: Vec<_> = target
            .tables()
            .iter()
            .copied()
            .filter(|table| force || !self.fresh(*table))
            .collect();
        if tables.is_empty() {
            return;
        }
        self.reading = true;
        self.error = None;
        let api = self.api.clone();
        let revision = self.directory_revision;
        let request = cx.background_spawn(async move { read_tables(&api, &tables) });
        cx.spawn(async move |data, cx| {
            let result = request.await;
            let _ = data.update(cx, |this, cx| {
                this.reading = false;
                match result {
                    Ok(tables) => {
                        for table in tables {
                            if matches!(table, Rows::Members(_))
                                && revision != this.directory_revision
                            {
                                continue;
                            }
                            this.store(table);
                        }
                    }
                    Err(ApiError::InvalidToken) => {
                        this.reject_token(cx);
                        return;
                    }
                    Err(error) if this.target == Some(target) => this.error = Some(error.message()),
                    Err(_) => {}
                }
                if !this.pending_invalidations.is_empty() {
                    let queued = std::mem::take(&mut this.pending_invalidations);
                    this.invalidate(&queued, cx);
                } else if this.target != Some(target) {
                    this.load(false, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn invalidate(&mut self, resources: &[String], cx: &mut Context<Self>) {
        if resources.is_empty() {
            return;
        }
        let now = Instant::now();
        let mut touched = false;
        for name in resources {
            match name.as_str() {
                "ships" => {
                    if let Some(snapshot) = &mut self.ships {
                        snapshot.expires = now;
                    }
                    touched = true;
                }
                "operations" => {
                    if let Some(snapshot) = &mut self.operations {
                        snapshot.expires = now;
                    }
                    touched = true;
                }
                "participants" => {
                    if let Some(snapshot) = &mut self.participants {
                        snapshot.expires = now;
                    }
                    touched = true;
                }
                "expenses" => {
                    if let Some(snapshot) = &mut self.tricount {
                        snapshot.entries.expires = now;
                    }
                    touched = true;
                }
                "refinery" => {
                    if let Some(snapshot) = &mut self.refinery {
                        snapshot.expires = now;
                    }
                    touched = true;
                }
                "reputations" => {
                    if let Some(snapshot) = &mut self.reputations {
                        snapshot.expires = now;
                    }
                    touched = true;
                }
                "salvage" => {
                    if let Some(snapshot) = &mut self.salvage {
                        snapshot.expires = now;
                    }
                    touched = true;
                }
                "stock" => {
                    if let Some(snapshot) = &mut self.stock {
                        snapshot.expires = now;
                    }
                    touched = true;
                }
                "component_stock" => {
                    if let Some(snapshot) = &mut self.component_stock {
                        snapshot.expires = now;
                    }
                    touched = true;
                }
                _ => {}
            }
        }
        if !touched {
            return;
        }
        if self.reading || self.saving {
            for name in resources {
                if !self.pending_invalidations.iter().any(|item| item == name) {
                    self.pending_invalidations.push(name.clone());
                }
            }
            return;
        }
        if let Some(target) = self.target
            && target.tables().iter().any(|table| !self.fresh(*table))
        {
            self.load(false, cx);
        }
    }

    pub fn refresh_directory(&mut self, cx: &mut Context<Self>) {
        match self.target {
            // PresenceSync only contains the directory. A missed reputation
            // invalidation cannot be recovered from a presence update.
            Some(View::Blueprints | View::Reputations) => {
                self.invalidate(&["reputations".into()], cx);
            }
            Some(View::Members) if !self.presence_synced => self.load(true, cx),
            _ => {}
        }
    }

    pub fn presence_push(
        &mut self,
        push: crate::notifications::ServerPush,
        cx: &mut Context<Self>,
    ) {
        use crate::notifications::ServerPush;
        match push {
            ServerPush::PresenceSync { mut members } => {
                let collator = french_collator();
                members.sort_by(|a, b| collator.compare(&a.display_name, &b.display_name));
                self.directory_revision += 1;
                self.store(Rows::Members(members));
                self.presence_synced = true;
                if self.target == Some(View::Members) {
                    self.error = None;
                }
            }
            ServerPush::Disconnected => {
                self.presence_synced = false;
                if let Some(snapshot) = &mut self.reputations {
                    snapshot.expires = Instant::now();
                }
            }
            ServerPush::PresenceUpdate { position } => return self.apply_presence(position, cx),
            _ => return,
        }
        cx.notify();
    }

    pub fn apply_presence(&mut self, saved: SavedPresence, cx: &mut Context<Self>) {
        if let Some(snapshot) = &mut self.members
            && let Some(row) = snapshot.rows.iter_mut().find(|m| m.id == saved.id)
            && parse_time(&row.presence_at) <= parse_time(&saved.presence_at)
        {
            if !saved.shard.is_empty() {
                row.shard = saved.shard;
            }
            if !saved.position.is_empty() {
                row.location = saved.position.label();
                row.position = saved.position;
            } else if !saved.location.is_empty() {
                row.location = saved.location;
                row.position = Default::default();
            }
            row.telemetry = saved.telemetry;
            row.presence_at = saved.presence_at;
            cx.notify();
        }
    }

    pub fn change_operation(
        &mut self,
        change: OperationChange,
        on_saved: impl FnOnce(&mut App) + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.reading || self.saving {
            return;
        }
        let Some(account) = self.account.upgrade() else {
            return;
        };
        let account = account.read(cx);
        let Some(member) = account.member() else {
            return;
        };
        if !account.api().is_some_and(|api| Arc::ptr_eq(api, &self.api)) {
            return;
        }
        if let Some((id, needs_owner)) = change.operation(&member.id) {
            let operations = self
                .operations
                .as_ref()
                .map(|snapshot| snapshot.rows.as_slice())
                .unwrap_or_default();
            let allowed = operations.iter().any(|operation| {
                operation.id == id
                    && (!needs_owner || operation.created_by.as_deref() == Some(member.id.as_str()))
            });
            if !allowed {
                self.error =
                    Some("Cette action n’est plus disponible pour cette opération.".into());
                cx.notify();
                return;
            }
        }
        let member_id = member.id.clone();
        let api = self.api.clone();
        let refresh_operations = !matches!(change, OperationChange::Participation { .. });
        let created = matches!(change, OperationChange::Create { .. });
        let deleted = match &change {
            OperationChange::Delete { id } => Some(id.clone()),
            _ => None,
        };
        self.saving = true;
        self.error = None;
        #[cfg(windows)]
        let pending_write = crate::updates::PendingWrite::new();
        let request = cx.background_spawn(async move { change.send(&api, &member_id) });
        cx.spawn(async move |data, cx| {
            #[cfg(windows)]
            let _pending_write = pending_write;
            let result = request.await;
            let _ = data.update(cx, |this, cx| {
                this.saving = false;
                match result {
                    Ok(update) => {
                        if refresh_operations {
                            if let Some(operations) = &mut this.operations {
                                if let Some(id) = &deleted {
                                    operations.rows.retain(|operation| &operation.id != id);
                                }
                                operations.expires = Instant::now();
                            }
                        }
                        if created && let Some(participants) = &mut this.participants {
                            participants.expires = Instant::now();
                        }
                        if let Some(update) = update {
                            if let Some(snapshot) = &mut this.participants {
                                snapshot.rows.retain(|p| {
                                    p.operation_id != update.operation
                                        || p.member_id != update.member
                                });
                                snapshot.rows.extend(update.item);
                                snapshot.expires = Instant::now();
                            }
                            if update.conflict {
                                this.error = Some(
                                    "La participation a changé. La réponse actuelle a été chargée."
                                        .into(),
                                );
                                cx.notify();
                                return;
                            }
                        }
                        on_saved(cx);
                        this.load(false, cx);
                    }
                    Err(ApiError::InvalidToken) => {
                        this.reject_token(cx);
                        return;
                    }
                    Err(error) => {
                        this.error = Some(error.message());
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn reject_token(&self, cx: &mut Context<Self>) {
        let _ = self
            .account
            .update(cx, |account, cx| account.reject_token(&self.api, cx));
    }

    pub fn change_ship(
        &mut self,
        change: ShipChange,
        on_finished: impl FnOnce(Result<(), String>, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(account) = self.account.upgrade() else {
            return;
        };
        let account = account.read(cx);
        let Some(member) = account.member() else {
            return;
        };
        if !account.api().is_some_and(|api| Arc::ptr_eq(api, &self.api)) {
            return;
        }
        if self.saving || self.reading {
            on_finished(
                Err("Une autre opération est en cours. Réessaie dans un instant.".into()),
                cx,
            );
            return;
        }
        let id = change.id().to_owned();
        let previous = self
            .ships
            .as_ref()
            .and_then(|table| table.rows.iter().find(|ship| ship.id == id));
        let permitted = match &change {
            ShipChange::Create(ship) => ship.owner_id.as_deref() == Some(member.id.as_str()),
            _ => previous.is_some_and(|ship| ship.owner_id.as_deref() == Some(member.id.as_str())),
        };
        if !permitted {
            on_finished(
                Err("Seul le propriétaire peut modifier ce vaisseau.".into()),
                cx,
            );
            return;
        }
        let previous = previous.cloned();
        let api = self.api.clone();
        self.saving = true;
        self.error = None;
        #[cfg(windows)]
        let pending_write = crate::updates::PendingWrite::new();
        let request = cx.background_spawn(async move { change.send(&api, previous) });
        cx.spawn(async move |data, cx| {
            #[cfg(windows)]
            let _pending_write = pending_write;
            let result = request.await;
            let _ = data.update(cx, |this, cx| {
                this.saving = false;
                match result {
                    Ok(saved) => {
                        if let Some(snapshot) = &mut this.ships {
                            snapshot.rows.retain(|ship| ship.id != id);
                            if let Some(ship) = saved {
                                snapshot.rows.push(ship);
                                let collator = french_collator();
                                snapshot
                                    .rows
                                    .sort_by(|a, b| collator.compare(&a.model, &b.model));
                            }
                        }
                        on_finished(Ok(()), cx);
                        this.load(false, cx);
                    }
                    Err(ApiError::InvalidToken) => {
                        this.reject_token(cx);
                        return;
                    }
                    Err(error) => {
                        on_finished(Err(error.message()), cx);
                        if this.target != Some(View::Fleet) {
                            this.load(false, cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn change_expense(
        &mut self,
        change: ExpenseChange,
        on_finished: impl FnOnce(Result<(), String>, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) {
        let active = self.account.upgrade().is_some_and(|account| {
            account
                .read(cx)
                .api()
                .is_some_and(|api| Arc::ptr_eq(api, &self.api))
        });
        if !active {
            return;
        }
        if self.reading || self.saving {
            on_finished(
                Err("Une autre opération est en cours. Réessaie dans un instant.".into()),
                cx,
            );
            return;
        }
        let receiving = matches!(&change, ExpenseChange::Receive { .. });
        let api = self.api.clone();
        self.saving = true;
        self.error = None;
        #[cfg(windows)]
        let pending_write = crate::updates::PendingWrite::new();
        let request = cx.background_spawn(async move { change.send(&api) });
        cx.spawn(async move |data, cx| {
            #[cfg(windows)]
            let _pending_write = pending_write;
            let result = request.await;
            let _ = data.update(cx, |this, cx| {
                this.saving = false;
                match result {
                    Ok(update) => {
                        if let Some(snapshot) = &mut this.tricount {
                            let entries = &mut snapshot.entries;
                            match update {
                                ExpenseUpdate::Created(expense) => {
                                    entries.rows.retain(|entry| entry.id != expense.id);
                                    entries.rows.push(expense);
                                    sort_expenses(&mut entries.rows);
                                }
                                ExpenseUpdate::Deleted(id) => {
                                    entries.rows.retain(|entry| entry.id != id)
                                }
                                ExpenseUpdate::Received(receipt) => {
                                    if !snapshot
                                        .receipts
                                        .iter()
                                        .any(|previous| previous.id == receipt.id)
                                    {
                                        snapshot.receipts.insert(0, receipt);
                                    }
                                }
                            }
                            snapshot.revision = None;
                            entries.expires = Instant::now();
                        }
                        on_finished(Ok(()), cx);
                        this.load(false, cx);
                    }
                    Err(ApiError::InvalidToken) => {
                        this.reject_token(cx);
                        return;
                    }
                    Err(error) => {
                        on_finished(Err(error.message()), cx);
                        if receiving {
                            if let Some(snapshot) = &mut this.tricount {
                                snapshot.entries.expires = Instant::now();
                                snapshot.revision = None;
                            }
                        }
                        if receiving || this.target != Some(View::Tricount) {
                            this.load(false, cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn change_refinery(
        &mut self,
        change: RefineryChange,
        on_finished: impl FnOnce(Result<(), String>, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) {
        let id = change.id().to_owned();
        self.change_rows(
            View::Refinery,
            move |api| change.send(api),
            move |this, saved| {
                if let Some(snapshot) = &mut this.refinery {
                    snapshot.rows.retain(|job| job.id != id);
                    snapshot.rows.extend(saved);
                    sort_refinery(&mut snapshot.rows);
                    snapshot.expires = Instant::now();
                }
            },
            on_finished,
            cx,
        );
    }

    pub fn change_salvage(
        &mut self,
        change: SalvageChange,
        on_finished: impl FnOnce(Result<(), String>, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) {
        let id = change.id().to_owned();
        if matches!(&change, SalvageChange::Close { .. })
            && let Some(snapshot) = &mut self.tricount
        {
            snapshot.entries.expires = Instant::now();
        }
        self.change_rows(
            View::Salvage,
            move |api| change.send(api),
            move |this, saved| {
                if let Some(snapshot) = &mut this.salvage {
                    snapshot.rows.retain(|session| session.id != id);
                    snapshot.rows.extend(saved);
                    sort_salvage(&mut snapshot.rows);
                    snapshot.expires = Instant::now();
                }
            },
            on_finished,
            cx,
        );
    }

    pub fn change_stock(
        &mut self,
        change: StockChange,
        on_finished: impl FnOnce(Result<(), String>, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.change_rows(
            View::Stock,
            move |api| change.send(api),
            |this, update| this.apply_stock_updates([update]),
            on_finished,
            cx,
        );
    }

    pub fn deposit_stock(
        &mut self,
        lots: Vec<StockLot>,
        on_finished: impl FnOnce(Result<Vec<(String, Result<(), String>)>, String>, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.run_change(
            move |api| send_stock_deposits(api, lots),
            move |this, result, cx| {
                let results = match result {
                    Ok(results) => results,
                    Err(error) => {
                        let invalid_token = matches!(error, ApiError::InvalidToken);
                        on_finished(Err(error.message()), cx);
                        if invalid_token {
                            this.reject_token(cx);
                        }
                        return;
                    }
                };
                let mut updates = Vec::new();
                let mut invalid_token = false;
                let statuses = results
                    .into_iter()
                    .map(|(id, result)| {
                        let status = match result {
                            Ok(update) => {
                                updates.push(update);
                                Ok(())
                            }
                            Err(error) => {
                                invalid_token |= matches!(error, ApiError::InvalidToken);
                                Err(error.message())
                            }
                        };
                        (id, status)
                    })
                    .collect();
                if !updates.is_empty() {
                    this.apply_stock_updates(updates);
                }
                on_finished(Ok(statuses), cx);
                if invalid_token {
                    this.reject_token(cx);
                } else {
                    this.load(false, cx);
                }
            },
            cx,
        );
    }

    fn apply_stock_updates(&mut self, updates: impl IntoIterator<Item = StockUpdate>) {
        if let Some(snapshot) = &mut self.stock {
            for update in updates {
                snapshot.rows.retain(|lot| {
                    !update.removed.contains(&lot.id)
                        && !update.rows.iter().any(|updated| updated.id == lot.id)
                });
                snapshot.rows.extend(update.rows);
            }
            sort_stock(&mut snapshot.rows);
            snapshot.expires = Instant::now();
        }
    }

    pub fn change_component_stock(
        &mut self,
        change: ComponentChange,
        on_finished: impl FnOnce(Result<(), String>, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.change_rows(
            View::ComponentStock,
            move |api| change.send(api),
            |this, update| this.apply_component_update(update),
            on_finished,
            cx,
        );
    }

    pub fn deposit_components(
        &mut self,
        deposits: Vec<ComponentDeposit>,
        on_finished: impl FnOnce(Result<ComponentDepositStatuses, String>, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.run_change(
            move |api| component_stock_data::send_deposits(api, deposits),
            move |this, result, cx| match result {
                Ok(results) => {
                    let statuses = results
                        .into_iter()
                        .map(|(id, result)| {
                            let status = result
                                .map(|update| this.apply_component_update(update))
                                .map_err(ApiError::message);
                            (id, status)
                        })
                        .collect();
                    on_finished(Ok(statuses), cx);
                    this.load(false, cx);
                }
                Err(error) => {
                    let invalid_token = matches!(error, ApiError::InvalidToken);
                    on_finished(Err(error.message()), cx);
                    if invalid_token {
                        this.reject_token(cx);
                    } else if this.target != Some(View::ComponentStock) {
                        this.load(false, cx);
                    }
                }
            },
            cx,
        );
    }

    fn apply_component_update(&mut self, update: ComponentUpdate) {
        if let Some(snapshot) = &mut self.component_stock {
            match update {
                ComponentUpdate::Saved(lot) => {
                    snapshot.rows.retain(|row| row.deposit.id != lot.deposit.id);
                    snapshot.rows.push(lot);
                }
                ComponentUpdate::Removed(id) => snapshot.rows.retain(|row| row.deposit.id != id),
            }
        }
    }

    fn change_rows<T: Send + 'static>(
        &mut self,
        view: View,
        send: impl FnOnce(&Authenticated) -> Result<T, ApiError> + Send + 'static,
        apply: impl FnOnce(&mut Self, T) + 'static,
        on_finished: impl FnOnce(Result<(), String>, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.run_change(
            send,
            move |this, result, cx| match result {
                Ok(saved) => {
                    apply(this, saved);
                    on_finished(Ok(()), cx);
                    this.load(false, cx);
                }
                Err(ApiError::InvalidToken) => {
                    this.reject_token(cx);
                    on_finished(Err(ApiError::InvalidToken.message()), cx);
                }
                Err(error) => {
                    on_finished(Err(error.message()), cx);
                    if this.target != Some(view) {
                        this.load(false, cx);
                    }
                }
            },
            cx,
        );
    }

    fn run_change<T: Send + 'static>(
        &mut self,
        send: impl FnOnce(&Authenticated) -> Result<T, ApiError> + Send + 'static,
        on_finished: impl FnOnce(&mut Self, Result<T, ApiError>, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        if !self.account.upgrade().is_some_and(|account| {
            account
                .read(cx)
                .api()
                .is_some_and(|api| Arc::ptr_eq(api, &self.api))
        }) {
            on_finished(
                self,
                Err(ApiError::Backend(
                    "La session membre n’est plus disponible.".into(),
                )),
                cx,
            );
            return;
        }
        if self.reading || self.saving {
            on_finished(
                self,
                Err(ApiError::Backend(
                    "Une autre opération est en cours.".into(),
                )),
                cx,
            );
            return;
        }
        let api = self.api.clone();
        self.saving = true;
        self.error = None;
        #[cfg(windows)]
        let pending_write = crate::updates::PendingWrite::new();
        let request = cx.background_spawn(async move { send(&api) });
        cx.spawn(async move |data, cx| {
            #[cfg(windows)]
            let _pending_write = pending_write;
            let result = request.await;
            let _ = data.update(cx, |this, cx| {
                this.saving = false;
                on_finished(this, result, cx);
                if !this.pending_invalidations.is_empty() {
                    let queued = std::mem::take(&mut this.pending_invalidations);
                    this.invalidate(&queued, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn fresh(&self, table: Table) -> bool {
        match table {
            Table::Members => {
                self.presence_synced || self.members.as_ref().is_some_and(Snapshot::fresh)
            }
            Table::Ships => self.ships.as_ref().is_some_and(Snapshot::fresh),
            Table::Operations => self.operations.as_ref().is_some_and(Snapshot::fresh),
            Table::Participants => self.participants.as_ref().is_some_and(Snapshot::fresh),
            Table::Expenses => self
                .tricount
                .as_ref()
                .is_some_and(|snapshot| snapshot.entries.fresh()),
            Table::Refinery => self.refinery.as_ref().is_some_and(Snapshot::fresh),
            Table::Salvage => self.salvage.as_ref().is_some_and(Snapshot::fresh),
            Table::Reputations => self.reputations.as_ref().is_some_and(Snapshot::fresh),
            Table::Stock => self.stock.as_ref().is_some_and(Snapshot::fresh),
            Table::ComponentStock => self.component_stock.as_ref().is_some_and(Snapshot::fresh),
        }
    }

    fn store(&mut self, rows: Rows) {
        match rows {
            Rows::Members(mut rows) => {
                if let Some(previous) = &self.members {
                    preserve_newer_presence(&mut rows, &previous.rows);
                }
                for row in &mut rows {
                    if !row.position.is_empty() {
                        row.location = row.position.label();
                    }
                }
                self.members = Some(Snapshot::new(rows));
            }
            Rows::Ships(rows) => self.ships = Some(Snapshot::new(rows)),
            Rows::Operations(rows) => self.operations = Some(Snapshot::new(rows)),
            Rows::Participants(rows) => self.participants = Some(Snapshot::new(rows)),
            Rows::Expenses(snapshot) => self.tricount = Some(snapshot),
            Rows::Refinery(rows) => self.refinery = Some(Snapshot::new(rows)),
            Rows::Salvage(rows) => self.salvage = Some(Snapshot::new(rows)),
            Rows::Reputations(rows) => self.reputations = Some(Snapshot::new(rows)),
            Rows::Stock(rows) => self.stock = Some(Snapshot::new(rows)),
            Rows::ComponentStock(rows) => self.component_stock = Some(Snapshot::new(rows)),
        }
    }
}

pub struct Snapshot<T> {
    pub rows: Vec<T>,
    expires: Instant,
}

pub type ComponentDepositStatuses = Vec<(String, Result<(), String>)>;

pub struct TricountSnapshot {
    pub entries: Snapshot<Expense>,
    pub receipts: Vec<Receipt>,
    pub revision: Option<String>,
}

impl<T> Snapshot<T> {
    fn new(rows: Vec<T>) -> Self {
        Self {
            rows,
            expires: Instant::now() + TTL,
        }
    }

    fn fresh(&self) -> bool {
        Instant::now() < self.expires
    }
}

#[derive(Clone, Copy)]
enum Table {
    Reputations,
    Members,
    Ships,
    Operations,
    Participants,
    Expenses,
    Refinery,
    Salvage,
    Stock,
    ComponentStock,
}

impl Table {
    fn name(self) -> &'static str {
        match self {
            Self::Members => "members",
            Self::Ships => "ships",
            Self::Operations => "operations",
            Self::Participants => "participants",
            Self::Expenses => "expenses",
            Self::Refinery => "refinery",
            Self::Salvage => "salvage",
            Self::Reputations => "reputations",
            Self::Stock => "stock",
            Self::ComponentStock => component_stock_data::TABLE,
        }
    }

    fn decode(self, value: Value) -> Result<Rows, ApiError> {
        fn rows<T: DeserializeOwned>(table: Table, value: Value) -> Result<Vec<T>, ApiError> {
            serde_json::from_value(value).map_err(|_| {
                ApiError::Backend(format!(
                    "Réponse incomplète pour la table {}.",
                    table.name()
                ))
            })
        }
        match self {
            Self::Members => {
                let mut members: Vec<Member> = rows(self, value)?;
                let collator = french_collator();
                members.sort_by(|a, b| collator.compare(&a.display_name, &b.display_name));
                Ok(Rows::Members(members))
            }
            Self::Ships => {
                let mut ships: Vec<Ship> = rows(self, value)?;
                let collator = french_collator();
                ships.sort_by(|a, b| collator.compare(&a.model, &b.model));
                Ok(Rows::Ships(ships))
            }
            Self::Operations => {
                let mut operations: Vec<Operation> = rows(self, value)?;
                operations.sort_by_cached_key(|operation| operation.start_time());
                Ok(Rows::Operations(operations))
            }
            Self::Participants => Ok(Rows::Participants(rows(self, value)?)),
            Self::Reputations => Ok(Rows::Reputations(rows(self, value)?)),
            Self::Refinery => {
                let mut jobs: Vec<RefineryJob> = rows(self, value)?;
                sort_refinery(&mut jobs);
                Ok(Rows::Refinery(jobs))
            }
            Self::Salvage => {
                let mut sessions: Vec<SalvageSession> = rows(self, value)?;
                sort_salvage(&mut sessions);
                Ok(Rows::Salvage(sessions))
            }
            Self::Stock => {
                let mut lots: Vec<StockLot> = rows(self, value)?;
                sort_stock(&mut lots);
                Ok(Rows::Stock(lots))
            }
            Self::ComponentStock => Ok(Rows::ComponentStock(rows(self, value)?)),
            Self::Expenses => {
                let (mut expenses, mut receipts, revision) = match serde_json::from_value(value) {
                    Ok(ExpenseLedger::Shared {
                        entries,
                        receipts,
                        revision,
                    }) => (entries, receipts, Some(revision)),
                    Ok(ExpenseLedger::Legacy(entries)) => (entries, Vec::new(), None),
                    Err(_) => {
                        return Err(ApiError::Backend(
                            "Réponse incomplète pour le Tricount partagé.".into(),
                        ));
                    }
                };
                sort_expenses(&mut expenses);
                receipts.sort_by(|a, b| b.created_at.cmp(&a.created_at));
                Ok(Rows::Expenses(TricountSnapshot {
                    entries: Snapshot::new(expenses),
                    receipts,
                    revision,
                }))
            }
        }
    }
}

impl View {
    fn tables(self) -> &'static [Table] {
        match self {
            Self::Members => &[Table::Members],
            Self::Blueprints | Self::Reputations => &[Table::Reputations, Table::Members],
            Self::Fleet => &[Table::Ships, Table::Members],
            Self::Tricount => &[Table::Expenses, Table::Members],
            Self::Refinery => &[Table::Refinery],
            Self::Salvage => &[Table::Salvage, Table::Members],
            Self::Stock => &[Table::Stock],
            Self::ComponentStock => &[Table::ComponentStock],
            Self::Hangar => &[
                Table::Members,
                Table::Ships,
                Table::Expenses,
                Table::Operations,
                Table::Participants,
                Table::Refinery,
            ],
            Self::Planning => &[Table::Members, Table::Operations, Table::Participants],
            Self::Dashboard => &[
                Table::Members,
                Table::Ships,
                Table::Operations,
                Table::Participants,
            ],
        }
    }
}

enum Rows {
    Reputations(Vec<crate::reputations::Profile>),
    Members(Vec<Member>),
    Ships(Vec<Ship>),
    Operations(Vec<Operation>),
    Participants(Vec<Participant>),
    Expenses(TricountSnapshot),
    Refinery(Vec<RefineryJob>),
    Salvage(Vec<SalvageSession>),
    Stock(Vec<StockLot>),
    ComponentStock(Vec<ComponentLot>),
}

fn sort_refinery(jobs: &mut [RefineryJob]) {
    jobs.sort_by_cached_key(RefineryJob::deposit);
}

fn sort_salvage(sessions: &mut [SalvageSession]) {
    sessions.sort_by(|a, b| b.date.cmp(&a.date));
}

fn sort_expenses(expenses: &mut [Expense]) {
    expenses.sort_by(|a, b| b.created_at.cmp(&a.created_at));
}

fn read_tables(api: &Authenticated, tables: &[Table]) -> Result<Vec<Rows>, ApiError> {
    let names: Vec<_> = tables.iter().map(|table| table.name()).collect();
    let mut response = if names.len() > 1 {
        match api.list_many(&names) {
            Ok(values) => Some(values),
            Err(ApiError::UnknownAction) => None,
            Err(error) => return Err(error),
        }
    } else {
        None
    };
    tables
        .iter()
        .map(|&table| {
            let value = match &mut response {
                Some(values) => values.remove(table.name()).unwrap_or(Value::Null),
                None => api.list(table.name())?,
            };
            table.decode(value)
        })
        .collect()
}

pub fn french_collator() -> icu_collator::CollatorBorrowed<'static> {
    Collator::try_new(locale!("fr").into(), CollatorOptions::default())
        .expect("French collation is included in the application")
}

#[derive(Clone, Deserialize)]
pub struct Ship {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub model: String,
    #[serde(default)]
    pub manufacturer: String,
    pub owner_id: Option<String>,
    pub category: Option<String>,
    pub capacity_scu: Option<f64>,
    #[serde(default)]
    pub pledge: bool,
    #[serde(default)]
    pub created_at: String,
}

pub enum ShipChange {
    Create(Ship),
    SetPledge { id: String, pledge: bool },
    Delete(String),
}

impl ShipChange {
    fn id(&self) -> &str {
        match self {
            Self::Create(ship) => &ship.id,
            Self::SetPledge { id, .. } | Self::Delete(id) => id,
        }
    }

    fn send(
        self,
        api: &Authenticated,
        mut previous: Option<Ship>,
    ) -> Result<Option<Ship>, ApiError> {
        match self {
            Self::Create(ship) => {
                let saved = api.create_ship(
                    &ship.id,
                    json!({
                        "name": ship.name, "model": ship.model, "manufacturer": ship.manufacturer,
                        "owner_id": ship.owner_id,
                        "category": ship.category, "capacity_scu": ship.capacity_scu,
                        "pledge": ship.pledge, "created_at": ship.created_at,
                    }),
                )?;
                Ok(Some(if saved.id == ship.id { saved } else { ship }))
            }
            Self::SetPledge { id, pledge } => {
                if let Some(ship) = &mut previous {
                    ship.pledge = pledge;
                }
                let saved = api.patch_ship(&id, json!({ "pledge": pledge }))?;
                Ok(Some(if saved.id == id {
                    saved
                } else {
                    previous.unwrap_or(saved)
                }))
            }
            Self::Delete(id) => {
                api.delete_ship(&id)?;
                Ok(None)
            }
        }
    }
}

#[derive(Deserialize)]
pub struct Operation {
    pub id: String,
    pub title: String,
    pub location: Option<String>,
    pub description: Option<String>,
    pub created_by: Option<String>,
    start_time: Option<String>,
    pub status: OperationStatus,
}

impl Operation {
    pub fn start_time(&self) -> Option<Timestamp> {
        parse_time(self.start_time.as_deref()?)
    }

    pub fn upcoming(&self, now: Timestamp) -> bool {
        self.status != OperationStatus::Cancelled
            && self.start_time().is_some_and(|start| start >= now)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum OperationStatus {
    Planned,
    Ongoing,
    Done,
    Cancelled,
}

impl OperationStatus {
    pub const ALL: [Self; 4] = [Self::Planned, Self::Ongoing, Self::Done, Self::Cancelled];

    pub fn label(self) -> &'static str {
        match self {
            Self::Planned => "Planifiée",
            Self::Ongoing => "En cours",
            Self::Done => "Terminée",
            Self::Cancelled => "Annulée",
        }
    }
}

#[derive(Deserialize)]
pub struct Participant {
    pub operation_id: String,
    #[serde(default)]
    pub member_id: String,

    #[serde(default)]
    pub status: ParticipationStatus,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ParticipationStatus {
    #[default]
    #[serde(rename = "registered")]
    Invited,
    Confirmed,
    #[serde(rename = "bench")]
    Maybe,
}

impl ParticipationStatus {
    pub const RESPONSES: [Self; 2] = [Self::Confirmed, Self::Maybe];

    pub fn label(self) -> &'static str {
        match self {
            Self::Invited => "Invité",
            Self::Confirmed => "Confirmé",
            Self::Maybe => "Peut-être",
        }
    }
}

#[derive(Serialize)]
pub struct OperationEdit {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

pub enum OperationChange {
    Create {
        id: String,
        invitees: Vec<String>,
        title: String,
        location: String,
        description: String,
        start: Timestamp,
    },
    Edit {
        id: String,
        fields: OperationEdit,
    },
    SetStatus {
        id: String,
        status: OperationStatus,
    },
    Delete {
        id: String,
    },
    Participation {
        id: String,
        member: Option<String>,
        expected: Option<ParticipationStatus>,
        status: Option<ParticipationStatus>,
    },
}

struct ParticipationUpdate {
    operation: String,
    member: String,
    item: Option<Participant>,
    conflict: bool,
}

impl OperationChange {
    fn operation(&self, actor: &str) -> Option<(&str, bool)> {
        match self {
            Self::Create { .. } => None,
            Self::Edit { id, .. } | Self::SetStatus { id, .. } | Self::Delete { id } => {
                Some((id, true))
            }
            Self::Participation { id, member, .. } => {
                Some((id, member.as_deref().is_some_and(|target| target != actor)))
            }
        }
    }

    fn send(
        self,
        api: &Authenticated,
        member_id: &str,
    ) -> Result<Option<ParticipationUpdate>, ApiError> {
        match self {
            Self::Create {
                id,
                invitees,
                title,
                location,
                description,
                start,
            } => {
                api.create_operation(
                    &id,
                    &invitees,
                    json!({
                        "title": title, "location": location, "description": description,
                        "start_time": start.to_string(),
                    }),
                )?;
            }
            Self::Edit { id, fields } => {
                api.patch_operation(&id, json!(fields))?;
            }
            Self::SetStatus { id, status } => {
                api.patch_operation(&id, json!({ "status": status }))?;
            }
            Self::Delete { id } => api.delete_operation(&id)?,
            Self::Participation {
                id,
                member,
                expected,
                status,
            } => {
                let member = member.unwrap_or_else(|| member_id.to_owned());
                let response = api.change_participation(&id, &member, expected, status)?;
                return Ok(Some(ParticipationUpdate {
                    operation: id,
                    member,
                    item: response.item,
                    conflict: response.conflict,
                }));
            }
        }
        Ok(None)
    }
}

pub fn participation_summary<'a>(people: impl Iterator<Item = &'a Participant>) -> String {
    let (mut confirmed, mut tentative, mut invited) = (0, 0, 0);
    for person in people {
        match person.status {
            ParticipationStatus::Invited => invited += 1,
            ParticipationStatus::Confirmed => confirmed += 1,
            ParticipationStatus::Maybe => tentative += 1,
        }
    }
    let plural = |n| if n > 1 { "s" } else { "" };
    format!(
        "{confirmed} confirmé{} · {tentative} peut-être · {invited} invité{}",
        plural(confirmed),
        plural(invited)
    )
}

pub fn owner_names(members: &[Member]) -> HashMap<&str, &str> {
    members
        .iter()
        .map(|member| (member.id.as_str(), member.display_name.as_str()))
        .collect()
}

// A list request may finish after a more recent member_presence write.
fn preserve_newer_presence(incoming: &mut [Member], current: &[Member]) {
    let known: HashMap<_, _> = current
        .iter()
        .filter(|m| !m.presence_at.is_empty())
        .map(|m| (m.id.as_str(), m))
        .collect();
    for row in incoming {
        if let Some(saved) = known.get(row.id.as_str())
            && saved.presence_at != row.presence_at
            && parse_time(&saved.presence_at) > parse_time(&row.presence_at)
        {
            row.shard.clone_from(&saved.shard);
            row.location.clone_from(&saved.location);
            row.position.clone_from(&saved.position);
            row.telemetry = saved.telemetry;
            row.presence_at.clone_from(&saved.presence_at);
        }
    }
}

pub fn parse_time(input: &str) -> Option<Timestamp> {
    input
        .parse()
        .ok()
        .or_else(|| {
            input
                .parse::<jiff::civil::Date>()
                .ok()
                .and_then(|date| TimeZone::UTC.to_timestamp(date.at(0, 0, 0, 0)).ok())
        })
        .or_else(|| {
            input
                .parse::<jiff::civil::DateTime>()
                .ok()
                .and_then(|date| TimeZone::system().to_timestamp(date).ok())
        })
}

pub fn local_date(timestamp: Timestamp, with_time: bool) -> String {
    timestamp
        .to_zoned_datetime(TimeZone::system())
        .strftime(if with_time {
            "%d/%m/%Y %H:%M:%S"
        } else {
            "%d/%m/%Y"
        })
        .to_string()
}

#[cfg(test)]
mod tests {
    use jiff::tz::TimeZone;
    use serde_json::json;

    use super::{
        Operation, OperationChange, OperationStatus, ParticipationStatus, Rows, Ship, ShipChange,
        Table, View, owner_names, parse_time, participation_summary, read_tables,
    };
    use crate::backend::tests::{MockResponse, fixture};
    use crate::expenses::{ExpenseChange, ExpenseUpdate};

    #[test]
    fn delayed_member_read_updates_profile_without_reverting_presence() {
        let member = |name, place, time| -> super::Member {
            serde_json::from_value(json!({
                "id": "m", "handle": "Ada", "display_name": name,
                "location": place, "presence_at": time
            }))
            .unwrap()
        };
        let mut current = [member("Ada", "Orison", "2026-01-01T10:00:00Z")];
        current[0].position.location_name = "Orison".into();
        current[0].position.system_name = "Stanton".into();
        let mut rows = [member("Pilot", "Daymar", "2026-01-01T09:00:00Z")];
        super::preserve_newer_presence(&mut rows, &current);
        assert_eq!(rows[0].display_name, "Pilot");
        assert_eq!(rows[0].location, "Orison");
        assert_eq!(rows[0].position.location_name, "Orison");
        assert_eq!(rows[0].position.system_name, "Stanton");
        assert_eq!(rows[0].presence_at, current[0].presence_at);
        rows[0] = member("Pilot", "Levski", "2026-01-01T11:00:00Z");
        super::preserve_newer_presence(&mut rows, &current);
        assert_eq!(rows[0].location, "Levski");
        assert!(rows[0].position.is_empty());
    }

    #[test]
    fn dashboard_reads_in_one_batch_and_matches_the_next_operation() {
        let (api, server) = fixture(vec![json!({
            "members": [
                {"id":"two","handle":"Z","display_name":"Zoé","status":"away"},
                {"id":"one","handle":"E","display_name":"Élodie","status":"active"},
            ],
            "ships": [{"id":"sh-1","model":"Aurora","owner_id":"one","status":"flyable"}],
            "operations": [
                {"id":"past","title":"Past","start_time":"2025-12-31T21:00:00Z","status":"done"},
                {"id":"later","title":"Later","start_time":"2026-01-01T23:30:00-02:00","status":"planned"},
                {"id":"cancelled","title":"Cancelled","start_time":"2026-01-01T09:00:00Z","status":"cancelled"},
                {"id":"next","title":"Next","start_time":"2026-01-02T00:30:00+02:00","status":"planned"},
            ],
            "participants": [{"operation_id":"next"}, {"operation_id":"past"}],
        })]);
        let rows = read_tables(&api, View::Dashboard.tables()).ok().unwrap();
        let [
            Rows::Members(members),
            Rows::Ships(ships),
            Rows::Operations(ops),
            Rows::Participants(participants),
        ] = rows.as_slice()
        else {
            panic!("Expected every dashboard table");
        };
        assert_eq!(members[0].display_name, "Élodie");
        assert_eq!(
            owner_names(members)[ships[0].owner_id.as_deref().unwrap()],
            "Élodie"
        );
        let now = parse_time("2026-01-01T00:00:00Z").unwrap();
        let upcoming: Vec<_> = ops.iter().filter(|op| op.upcoming(now)).collect();
        assert_eq!(
            upcoming.iter().map(|op| op.id.as_str()).collect::<Vec<_>>(),
            ["next", "later"]
        );
        assert_eq!(
            participation_summary(
                participants
                    .iter()
                    .filter(|p| p.operation_id == upcoming[0].id)
            ),
            "0 confirmé · 0 peut-être · 1 invité"
        );
        let requests = server.join().unwrap();
        assert_eq!(requests[0].method, "GET");
        assert_eq!(
            requests[0].path,
            "/v1/bootstrap?resources=members,ships,operations,participants&presence=v2"
        );
    }

    #[test]
    fn missing_batch_action_falls_back_to_individual_reads() {
        let (api, server) = fixture(vec![
            MockResponse::status(
                404,
                json!({"error":{"code":"not_found","message":"Route introuvable."}}),
            ),
            MockResponse::ok(json!([])),
            MockResponse::ok(json!([])),
        ]);
        assert!(read_tables(&api, &[Table::Members, Table::Ships]).is_ok());
        let requests = server.join().unwrap();
        assert_eq!(
            requests[0].path,
            "/v1/bootstrap?resources=members,ships&presence=v2"
        );
        assert_eq!(requests[1].method, "GET");
        assert_eq!(requests[1].path, "/v1/members?presence=v2");
        assert_eq!(requests[2].path, "/v1/ships");
    }

    #[test]
    fn tricount_opts_into_receipts_while_accepting_legacy_deployments() {
        let expense = json!({
            "id": "fuel", "label": "Carburant", "amount": 1200, "payer_id": "pilot",
            "participant_ids": ["pilot", "guest:comet"], "created_at": "",
        });
        let receipt = json!({
            "id": "receipt", "from_id": "guest:comet", "to_id": "pilot", "amount": 600, "created_at": "",
        });
        let (api, server) = fixture(vec![
            MockResponse::ok(json!({"members":[],"expenses":[expense.clone()]})),
            MockResponse::ok(json!({"members":[],"expenses":{
                "entries":[expense],"receipts":[receipt.clone()],"revision":"current"
            }})),
            MockResponse::status(201, receipt),
        ]);
        let read = |revision| {
            let rows = read_tables(&api, View::Tricount.tables()).ok().unwrap();
            let [Rows::Expenses(snapshot), Rows::Members(_)] = rows.as_slice() else {
                panic!("Expected a Tricount snapshot and members");
            };
            assert_eq!(snapshot.entries.rows[0].units(), 1200);
            assert_eq!(snapshot.revision.as_deref(), revision);
            assert_eq!(snapshot.receipts.len(), usize::from(revision.is_some()));
        };
        read(None);
        read(Some("current"));
        let change = ExpenseChange::Receive {
            from_id: "guest:comet".into(),
            to_id: "pilot".into(),
            amount: 600,
            revision: "previous".into(),
        };
        let Ok(ExpenseUpdate::Received(saved)) = change.send(&api) else {
            panic!("Expected a saved receipt");
        };
        assert_eq!(saved.id, "receipt");
        let requests = server.join().unwrap();
        assert_eq!(
            requests[0].path,
            "/v1/bootstrap?resources=expenses,members&presence=v2"
        );
        assert_eq!(requests[2].method, "POST");
        assert_eq!(requests[2].path, "/v1/expenses/receipts");
        assert_eq!(requests[2].body["from_id"], "guest:comet");
        assert_eq!(requests[2].body["to_id"], "pilot");
        assert_eq!(requests[2].body["amount"], 600);
        assert_eq!(requests[2].body["revision"], "previous");
    }

    #[test]
    fn fleet_creation_retry_keeps_the_id_and_the_confirmed_server_row() {
        let created = json!({
            "id": "sh-existing", "name": "Nomade", "model": "Nomad", "owner_id": "pilot-1",
            "manufacturer": "Consolidated Outland", "pledge": true,
            "category": "Transporteur", "capacity_scu": 24.0,
        });
        let mut saved = created.clone();
        saved["name"] = json!("Nomade de la corporation");
        let mut unpledged = saved.clone();
        unpledged["pledge"] = json!(false);
        let (api, server) = fixture(vec![
            MockResponse::status(201, created.clone()),
            MockResponse::ok(saved),
            MockResponse::ok(unpledged),
            MockResponse::empty(204),
        ]);
        let ship: Ship = serde_json::from_value(created).unwrap();
        assert!(matches!(
            ShipChange::Create(ship.clone()).send(&api, None),
            Ok(Some(_))
        ));
        let confirmed = ShipChange::Create(ship)
            .send(&api, None)
            .ok()
            .flatten()
            .unwrap();
        assert_eq!(confirmed.name, "Nomade de la corporation");
        assert_eq!(confirmed.category.as_deref(), Some("Transporteur"));
        assert_eq!(confirmed.capacity_scu, Some(24.0));
        let updated = ShipChange::SetPledge {
            id: confirmed.id.clone(),
            pledge: false,
        }
        .send(&api, Some(confirmed))
        .ok()
        .flatten()
        .unwrap();
        assert!(!updated.pledge);
        assert_eq!(updated.capacity_scu, Some(24.0));
        assert!(ShipChange::Delete(updated.id).send(&api, None).is_ok());
        let requests = server.join().unwrap();
        assert_eq!(requests[0], requests[1]);
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[0].path, "/v1/ships");
        assert_eq!(requests[0].body["id"], "sh-existing");
        assert_eq!(requests[0].body["category"], "Transporteur");
        assert_eq!(requests[0].body["capacity_scu"], 24.0);
        assert_eq!(requests[2].method, "PATCH");
        assert_eq!(requests[2].path, "/v1/ships/sh-existing");
        assert_eq!(requests[2].body, json!({"pledge":false}));
        assert_eq!(requests[3].method, "DELETE");
        assert_eq!(requests[3].path, "/v1/ships/sh-existing");
    }

    #[test]
    fn operation_writes_use_rest_routes_and_participation_cas() {
        let (api, server) = fixture(vec![
            MockResponse::status(201, json!({"id":"op_1"})),
            MockResponse::ok(json!({"id":"op-1"})),
            MockResponse::ok(
                json!({"conflict":false,"item":{"operation_id":"op-1","member_id":"pilot-1","status":"bench"}}),
            ),
            MockResponse::ok(json!({"conflict":false,"item":null})),
            MockResponse::empty(204),
        ]);
        let start = parse_time("2026-08-01T20:30:00+02:00").unwrap();
        let changes = [
            OperationChange::Create {
                id: "op_1".into(),
                invitees: vec!["crew-2".into()],
                title: "Sortie salvage".into(),
                location: "Orison".into(),
                description: "Prévoir un équipage".into(),
                start,
            },
            OperationChange::SetStatus {
                id: "op-1".into(),
                status: OperationStatus::Ongoing,
            },
            OperationChange::Participation {
                id: "op-1".into(),
                member: None,
                expected: None,
                status: Some(ParticipationStatus::Maybe),
            },
            OperationChange::Participation {
                expected: Some(ParticipationStatus::Invited),
                status: None,
                id: "op-1".into(),
                member: None,
            },
            OperationChange::Delete { id: "op-1".into() },
        ];
        for change in changes {
            assert!(change.send(&api, "pilot-1").is_ok());
        }
        let requests = server.join().unwrap();
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[0].path, "/v1/operations");
        assert_eq!(requests[0].body["id"], "op_1");
        assert_eq!(requests[0].body["invitees"], json!(["crew-2"]));
        assert_eq!(
            requests[0].body["data"]["start_time"],
            "2026-08-01T18:30:00Z"
        );
        assert_eq!(requests[1].method, "PATCH");
        assert_eq!(requests[1].path, "/v1/operations/op-1");
        assert_eq!(requests[1].body, json!({ "status": "ongoing" }));
        assert_eq!(requests[2].method, "PUT");
        assert_eq!(requests[2].path, "/v1/operations/op-1/participants/pilot-1");
        assert_eq!(requests[2].body["status"], "bench");
        assert_eq!(requests[3].method, "DELETE");
        assert_eq!(
            requests[3].path,
            "/v1/operations/op-1/participants/pilot-1?expected=registered"
        );
        assert_eq!(requests[4].method, "DELETE");
        assert_eq!(requests[4].path, "/v1/operations/op-1");
    }

    #[test]
    fn dashboard_excludes_started_and_cancelled_operations() {
        let now = parse_time("2026-08-01T20:00:00Z").unwrap();
        let ongoing: Operation = serde_json::from_value(json!({
            "id": "op-1", "title": "En cours", "start_time": "2026-08-01T18:30:00Z", "status": "ongoing",
        })).unwrap();
        let cancelled: Operation = serde_json::from_value(json!({
            "id": "op-2", "title": "Annulée", "start_time": "2026-08-01T21:30:00Z", "status": "cancelled",
        })).unwrap();
        for operation in [ongoing, cancelled] {
            assert!(!operation.upcoming(now));
        }
    }

    #[test]
    fn delegated_participation_requires_the_creator_and_targets_the_selected_member() {
        let (api, server) = fixture(vec![
            json!({"conflict":false,"item":{"operation_id":"op-1","member_id":"crew-2","status":"registered"}}),
            json!({"conflict":false,"item":null}),
        ]);
        let register = OperationChange::Participation {
            id: "op-1".into(),
            member: Some("crew-2".into()),
            expected: None,
            status: Some(ParticipationStatus::Invited),
        };
        assert_eq!(register.operation("creator-1"), Some(("op-1", true)));
        assert_eq!(register.operation("crew-2"), Some(("op-1", false)));
        assert!(register.send(&api, "creator-1").is_ok());
        let remove = OperationChange::Participation {
            expected: Some(ParticipationStatus::Invited),
            status: None,
            id: "op-1".into(),
            member: Some("crew-2".into()),
        };
        assert_eq!(remove.operation("creator-1"), Some(("op-1", true)));
        assert!(remove.send(&api, "creator-1").is_ok());
        let requests = server.join().unwrap();
        assert_eq!(requests[0].method, "PUT");
        assert_eq!(requests[0].path, "/v1/operations/op-1/participants/crew-2");
        assert_eq!(requests[0].body["status"], "registered");
        assert_eq!(requests[1].method, "DELETE");
        assert_eq!(
            requests[1].path,
            "/v1/operations/op-1/participants/crew-2?expected=registered"
        );
    }

    #[test]
    fn local_operation_times_keep_browser_semantics_at_daylight_saving_transitions() {
        let paris = TimeZone::get("Europe/Paris").unwrap();
        let cases = [
            ("2026-03-29T02:30", "2026-03-29T01:30:00Z"),
            ("2026-10-25T02:30", "2026-10-25T00:30:00Z"),
        ];
        for (local, utc) in cases {
            assert_eq!(
                paris.to_timestamp(local.parse().unwrap()).unwrap(),
                parse_time(utc).unwrap()
            );
        }
    }
}
