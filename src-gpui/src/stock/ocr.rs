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
    locations: BTreeMap<String, LocationPicker>,
}

impl OcrState {
    pub(super) fn deposit_location(&self, session: &str) -> &LocationPicker {
        &self.locations[session]
    }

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
    let (quantity, quality) = match &row.review {
        Some(review) => (
            if review.unit.unwrap_or(row.unit) == unit {
                review.quantity.clone()
            } else {
                String::new()
            },
            review.quality.clone(),
        ),
        None => (
            if row.unit == unit {
                row.qty.to_string()
            } else {
                String::new()
            },
            row.q.to_string(),
        ),
    };
    DepositSeed {
        catalog_index,
        quantity,
        quality,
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
            let saved_location = row
                .review
                .as_ref()
                .map(|review| review.location.clone())
                .unwrap_or_default();
            let seed = deposit_seed(row, catalog);
            if self
                .batch_location
                .as_ref()
                .is_none_or(|picker| picker.value(cx).is_none())
            {
                self.remove_empty_placeholders(cx);
            }
            if !self.ocr.locations.contains_key(&session) {
                let location = LocationPicker::new(
                    &self.locations,
                    LocationSeed::Draft(saved_location),
                    window,
                    cx,
                );
                let capture = session.clone();
                cx.subscribe(
                    &location.select,
                    move |this, _, _: &SelectEvent<SearchableVec<LocationChoice>>, cx| {
                        this.save_ocr_location(&capture, cx);
                    },
                )
                .detach();
                self.ocr.locations.insert(session, location);
            }
            let row = self.make_deposit_row(seed, window, cx);
            self.batch.push(row);
            added = true;
        }
        if added {
            self.clean_batch_locations();
            self.ocr.message = None;
        }
        cx.notify();
    }

    pub(super) fn save_ocr_input(
        &mut self,
        input: Entity<InputState>,
        event: &InputEvent,
        cx: &mut Context<Self>,
    ) {
        if matches!(event, InputEvent::Change)
            && let Some(position) = self.batch.iter().position(|row| {
                row.ocr.is_some() && (row.quality == input || row.quantity == input)
            })
        {
            self.save_ocr_review(position, cx);
        }
    }

    pub(super) fn save_ocr_location(&mut self, session: &str, cx: &mut Context<Self>) {
        for index in 0..self.batch.len() {
            if self.batch[index]
                .ocr
                .as_ref()
                .is_some_and(|row| row.session == session)
            {
                self.save_ocr_review(index, cx);
            }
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
            location: self.ocr.locations[&source.session]
                .value(cx)
                .or_else(|| {
                    source
                        .review
                        .as_ref()
                        .map(|review| review.location.as_str())
                })
                .unwrap_or_default()
                .to_owned(),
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

    pub(super) fn ocr_location(&self, session: &str, locked: bool, cx: &App) -> Div {
        let location = &self.ocr.locations[session];
        let rows: Vec<_> = self
            .batch
            .iter()
            .filter_map(|row| row.ocr.as_ref().filter(|ocr| ocr.session == session))
            .collect();
        let previous = location
            .value(cx)
            .is_none()
            .then(|| {
                rows.iter()
                    .filter_map(|row| row.review.as_ref())
                    .find(|review| !review.location.trim().is_empty())
            })
            .flatten();
        div()
            .child(muted(format!(
                "Lieu commun aux {} lot(s) de la collecte",
                rows.len()
            )))
            .child(location.render(locked))
            .children(
                previous.map(|review| muted(format!("Lieu à vérifier · {}", review.location))),
            )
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
                        .map(|row| row.id.clone())
                        .collect();
                    for target in targets {
                        this.remove_deposit_row(&target, cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn discard_ocr_row(&mut self, id: &str) -> Result<(), String> {
        if let Some(row) = self.batch.iter().find(|row| row.id == id)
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
