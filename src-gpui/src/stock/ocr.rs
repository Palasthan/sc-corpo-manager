use std::time::Duration;

use super::*;
use crate::stock_ocr::{CaptureOutcome, OcrReview, capture_active};

pub(super) struct OcrState {
    inbox: Result<OcrInbox, String>,
    pub(super) active: bool,
    pub(super) message: Option<String>,
    pub(super) error: Option<String>,
    loaded: bool,
    pending_receipts: BTreeSet<String>,
    locations: BTreeMap<String, Entity<InputState>>,
}

impl OcrState {
    pub(super) fn new(inbox: Result<OcrInbox, String>) -> Self {
        Self {
            inbox,
            active: false,
            message: None,
            error: None,
            loaded: false,
            pending_receipts: BTreeSet::new(),
            locations: BTreeMap::new(),
        }
    }

    fn inbox(&self) -> Result<&OcrInbox, String> {
        self.inbox.as_ref().map_err(Clone::clone)
    }

    pub(super) fn release(&mut self, id: &str) -> Result<(), String> {
        match self.inbox().and_then(|inbox| inbox.remove(id)) {
            Ok(()) => {
                self.pending_receipts.remove(id);
                Ok(())
            }
            Err(error) => {
                self.pending_receipts.insert(id.to_owned());
                Err(format!(
                    "Le transfert local de ce lot OCR reste à terminer. {error}"
                ))
            }
        }
    }

    pub(super) fn release_pending(&mut self, id: &str) -> Result<(), String> {
        if !self.loaded || self.pending_receipts.contains(id) {
            return self.release(id);
        }
        Ok(())
    }
}

fn deposit_seed(row: OcrRow, catalog: &[CommodityId]) -> DepositSeed {
    let catalog_index = match &row.review {
        Some(review) => review
            .commodity_uuid
            .as_ref()
            .and_then(|id| catalog.iter().position(|item| &item.uuid == id)),
        None => import::imported_commodity(catalog, &row.cls),
    };
    let unit = catalog_index
        .map(|index| catalog[index].stock_unit())
        .unwrap_or(row.unit);
    let (quantity, quality, location) = match &row.review {
        Some(review) => (
            if review.unit.unwrap_or(row.unit) == unit {
                review.quantity.clone()
            } else {
                String::new()
            },
            review.quality.clone(),
            review.location.clone(),
        ),
        None => (
            if row.unit == unit {
                row.qty.to_string()
            } else {
                String::new()
            },
            row.q.to_string(),
            String::new(),
        ),
    };
    DepositSeed {
        catalog_index,
        quantity,
        quality,
        location,
        ocr: Some(row),
    }
}

impl Stock {
    pub fn refresh_ocr(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.restore_ocr(window, cx);
        if self.ocr.active || !capture_active() {
            return;
        }
        // An overlay can outlive the window that launched it.
        self.ocr.active = true;
        self.ocr.message = Some("Une collecte OCR est en cours.".into());
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |view, cx| {
            while capture_active() {
                executor.timer(Duration::from_millis(500)).await;
                if view.upgrade().is_none() {
                    return;
                }
            }
            let _ = cx.update(|window, cx| {
                let _ = view.update(cx, |this, cx| {
                    this.ocr.active = false;
                    this.ocr.message = None;
                    this.restore_ocr(window, cx);
                });
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn start_ocr(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ocr.active || self.busy(cx) || !self.drafts.is_empty() {
            return;
        }
        let inbox = match self.ocr.inbox() {
            Ok(inbox) => inbox.clone(),
            Err(error) => {
                self.ocr.error = Some(error);
                cx.notify();
                return;
            }
        };
        self.ocr.active = true;
        self.ocr.error = None;
        self.ocr.message = Some("Collecte OCR en cours. Termine la capture dans l’overlay.".into());
        let process = cx.background_spawn(async move { inbox.capture() });
        cx.spawn_in(window, async move |view, cx| {
            let result = process.await;
            let _ = cx.update(|window, cx| {
                let _ = view.update(cx, |this, cx| {
                    this.ocr.active = false;
                    match result {
                        Ok(CaptureOutcome::Ready) => {
                            this.ocr.message = None;
                            this.restore_ocr(window, cx);
                            this.load_catalog(window, cx);
                        }
                        Ok(CaptureOutcome::Empty) => {
                            this.ocr.message = Some("Collecte terminée sans lot.".into());
                        }
                        Ok(CaptureOutcome::Cancelled) => {
                            this.ocr.message = Some("Collecte annulée.".into());
                        }
                        Err(error) => {
                            this.ocr.message = None;
                            this.ocr.error = Some(error);
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn restore_ocr(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = match self.ocr.inbox().and_then(|inbox| inbox.load()) {
            Ok(rows) => rows,
            Err(error) => {
                self.ocr.loaded = false;
                self.ocr.error = Some(error);
                cx.notify();
                return;
            }
        };
        self.ocr.loaded = true;
        let mut added = false;
        for row in rows {
            if self.drafts.iter().any(|draft| draft.lot.id == row.id) {
                if let Err(error) = self.ocr.release(&row.id) {
                    self.ocr.error = Some(error);
                }
                continue;
            }
            if self.batch.iter().any(|existing| existing.id == row.id) {
                continue;
            }
            let Some(catalog) = self.catalog.as_deref() else {
                self.ocr.message = Some(
                    "Collecte reçue. Le catalogue est nécessaire pour préparer les lots.".into(),
                );
                continue;
            };
            let session = row.session.clone();
            let seed = deposit_seed(row, catalog);
            self.remove_empty_placeholders(cx);
            self.ocr.locations.entry(session).or_insert_with(|| {
                cx.new(|cx| InputState::new(window, cx).placeholder("Ex. Orison"))
            });
            let row = self.make_deposit_row(seed, window, cx);
            self.batch.push(row);
            added = true;
        }
        if added {
            self.ocr.message = None;
            self.batch_location = None;
        }
        cx.notify();
    }

    pub(super) fn save_ocr_input(&mut self, input: &Entity<InputState>, cx: &mut Context<Self>) {
        if let Some(position) = self.batch.iter().position(|row| {
            row.ocr.is_some() && [&row.location, &row.quality, &row.quantity].contains(&input)
        }) {
            self.save_ocr_review(position, cx);
        }
    }

    pub(super) fn save_ocr_review(&mut self, index: usize, cx: &mut Context<Self>) {
        let row = &mut self.batch[index];
        let Some(source) = row.ocr.as_mut() else {
            return;
        };
        let review = OcrReview {
            commodity_uuid: row.commodity.read(cx).selected_value().cloned(),
            unit: Some(row.quantity_unit),
            quantity: row.quantity.read(cx).value().to_string(),
            quality: row.quality.read(cx).value().to_string(),
            location: row.location.read(cx).value().to_string(),
        };
        if let Err(error) = self
            .ocr
            .inbox()
            .and_then(|inbox| inbox.review(&row.id, review.clone()))
        {
            self.ocr.error = Some(format!("Correction OCR non sauvegardée. {error}"));
            cx.notify();
        } else {
            source.review = Some(review);
        }
    }

    pub(super) fn ocr_location(&self, session: &str, locked: bool, cx: &Context<Self>) -> Div {
        let input = &self.ocr.locations[session];
        let session = session.to_owned();
        let count = self
            .batch
            .iter()
            .filter(|row| row.ocr.as_ref().is_some_and(|ocr| ocr.session == session))
            .count();
        div()
            .flex()
            .gap_2()
            .items_end()
            .child(
                div()
                    .flex_1()
                    .child(muted(format!(
                        "Lieu commun aux {count} lot(s) de la collecte"
                    )))
                    .child(Input::new(input).w_full().disabled(locked)),
            )
            .child(
                Button::new(format!("stock-ocr-location-{session}"))
                    .ghost()
                    .label("Appliquer le lieu")
                    .disabled(locked)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let value = this.ocr.locations[&session]
                            .read(cx)
                            .value()
                            .trim()
                            .to_owned();
                        this.apply_ocr_location(&session, &value, window, cx);
                    })),
            )
    }

    pub(super) fn apply_ocr_location(
        &mut self,
        session: &str,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if value.is_empty() {
            self.ocr.error = Some("Indique un lieu à appliquer aux lots de la collecte.".into());
        } else {
            self.ocr.error = None;
            for index in 0..self.batch.len() {
                let row = &self.batch[index];
                if row.ocr.as_ref().is_some_and(|ocr| ocr.session == session) {
                    row.location.update(cx, |input, cx| {
                        input.set_value(value.to_owned(), window, cx)
                    });
                    self.save_ocr_review(index, cx);
                }
            }
            self.batch_location = None;
        }
        cx.notify();
    }

    pub(super) fn close_batch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.batch.iter().any(|row| row.ocr.is_some()) {
            self.batch.clear();
            self.batch_location = None;
            cx.notify();
            return;
        }
        let ids: BTreeSet<_> = self.batch.iter().map(|row| row.id.clone()).collect();
        let answer = crate::confirmation::confirm(
            window,
            cx,
            "Abandonner les lots du formulaire ?",
            Some("Les captures OCR de ce formulaire seront supprimées."),
            crate::confirmation::Action::Delete,
        );
        cx.spawn(async move |view, cx| {
            if answer.recv().await.is_ok() {
                let _ = view.update(cx, |this, cx| {
                    let targets: Vec<_> = this
                        .batch
                        .iter()
                        .filter(|row| ids.contains(&row.id))
                        .map(|row| row.location.entity_id())
                        .collect();
                    for target in targets {
                        this.remove_deposit_row(target, cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn discard_ocr_row(&mut self, location: EntityId) -> Result<(), String> {
        if let Some(row) = self
            .batch
            .iter()
            .find(|row| row.location.entity_id() == location)
            && row.ocr.is_some()
        {
            self.ocr.inbox()?.remove(&row.id)?;
        }
        Ok(())
    }

    pub(super) fn clean_ocr_locations(&mut self) {
        self.ocr.locations.retain(|session, _| {
            self.batch
                .iter()
                .any(|row| row.ocr.as_ref().is_some_and(|ocr| &ocr.session == session))
        });
    }
}
