use gpui_kit::{
    component::{
        WindowExt,
        button::{Button, ButtonVariants},
        input::{Textarea, TextareaState},
    },
    *,
};
use serde::Deserialize;

use super::{
    CommodityId, DepositSeed, LocationCatalog, LocationPicker, LocationSeed, Stock,
    commodity_index, data_error, heading, muted, stock_key,
};

pub(super) struct ImportedLot {
    pub catalog_index: usize,
    pub quality: f64,
    pub quantity: f64,
}

#[derive(Deserialize)]
struct JsonLot {
    cls: String,
    q: f64,
    #[serde(default = "one")]
    qty: f64,
}

fn one() -> f64 {
    1.0
}

pub(super) fn imported_commodity(catalog: &[CommodityId], label: &str) -> Option<usize> {
    let key = stock_key(label);
    commodity_index(catalog, &key).or_else(|| {
        let name = match key.as_str() {
            "glacosyte" => "glacosite",
            "saldynium" => "saldynium (ore)",
            "jaclium" => "jaclium (ore)",
            _ => return None,
        };
        commodity_index(catalog, name)
    })
}

fn parse_lots(source: &str, catalog: &[CommodityId]) -> Result<Vec<ImportedLot>, String> {
    let rows: Vec<serde_json::Value> =
        serde_json::from_str(source).map_err(|error| format!("Tableau JSON invalide. {error}"))?;
    if rows.is_empty() {
        return Err("Le tableau JSON est vide.".into());
    }
    rows.into_iter()
        .enumerate()
        .map(|(index, value)| {
            let line = index + 1;
            let lot: JsonLot = serde_json::from_value(value).map_err(|error| {
                format!("Lot {line} — vérifie les champs cls, q et qty. {error}")
            })?;
            let catalog_index = imported_commodity(catalog, &lot.cls)
                .ok_or_else(|| format!("Lot {line} — marchandise inconnue « {} ».", lot.cls))?;
            if lot.q < 0.0 {
                return Err(format!(
                    "Lot {line} — la qualité doit être positive ou nulle."
                ));
            }
            catalog[catalog_index]
                .stock_unit()
                .parse(&lot.qty.to_string())
                .map_err(|error| format!("Lot {line} — {error}"))?;
            Ok(ImportedLot {
                catalog_index,
                quality: lot.q,
                quantity: lot.qty,
            })
        })
        .collect()
}

impl Stock {
    pub(super) fn open_json_import(&self, window: &mut Window, cx: &mut Context<Self>) {
        let stock = cx.weak_entity();
        let catalog = self.locations.clone();
        let dialog = cx.new(|cx| {
            cx.observe(&catalog, |_, _, cx| cx.notify()).detach();
            ImportDialog {
                stock,
                json: cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .rows(7)
                        .placeholder(r#"[{"cls":"glacosyte","q":724,"qty":99}]"#)
                }),
                location: LocationPicker::new(&catalog, LocationSeed::Empty, window, cx),
                catalog,
                error: None,
            }
        });
        window.open_dialog(cx, move |popup, _, _| {
            popup
                .title(heading("Importer des lots JSON"))
                .width(px(560.))
                .overlay_closable(false)
                .on_ok(|_, _, _| false)
                .child(dialog.clone())
        });
    }

    pub(super) fn import_json(
        &mut self,
        source: &str,
        location: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.batch.is_empty() || self.busy(cx) || !self.drafts.is_empty() {
            return Err("Le formulaire est indisponible. Réessaie dans un instant.".into());
        }
        let location = self
            .locations
            .read(cx)
            .resolve(location)
            .ok_or("Choisis un lieu de stockage du Wiki pour les lots.")?
            .to_owned();
        let catalog = self
            .catalog
            .as_deref()
            .ok_or("Le catalogue est indisponible.")?;
        let lots = parse_lots(source, catalog)?;
        self.remove_empty_placeholders(cx);
        for lot in lots {
            let row = self.make_deposit_row(
                DepositSeed {
                    catalog_index: Some(lot.catalog_index),
                    quantity: lot.quantity.to_string(),
                    quality: lot.quality.to_string(),
                    location: location.clone(),
                    ..Default::default()
                },
                window,
                cx,
            );
            self.batch.push(row);
        }
        cx.notify();
        Ok(())
    }

    pub(super) fn remove_empty_placeholders(&mut self, cx: &App) {
        self.batch.retain(|row| {
            row.ocr.is_some()
                || row.commodity.read(cx).selected_value().is_some()
                || row
                    .location
                    .as_ref()
                    .is_some_and(|location| location.value(cx).is_some())
                || [&row.quantity, &row.quality]
                    .iter()
                    .any(|field| !field.read(cx).value().trim().is_empty())
        });
    }
}

struct ImportDialog {
    stock: WeakEntity<Stock>,
    json: Entity<TextareaState>,
    location: LocationPicker,
    catalog: Entity<LocationCatalog>,
    error: Option<String>,
}

impl Render for ImportDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(muted("JSON des lots"))
            .child(Textarea::new(&self.json).h(px(155.)))
            .child(muted("Lieu de stockage pour tous les lots"))
            .child(self.location.render(false))
            .children(LocationCatalog::status(&self.catalog, cx))
            .children(
                self.error
                    .as_ref()
                    .map(|error| data_error("stock-json-error", error.clone())),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("stock-json-cancel")
                            .ghost()
                            .label("Annuler")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("stock-json-apply")
                            .primary()
                            .label("Ajouter au formulaire")
                            .on_click(cx.listener(|this, _, window, cx| {
                                let source = this.json.read(cx).value();
                                let Some(location) = this.location.value(cx).map(str::to_owned)
                                else {
                                    this.error = Some(
                                        "Choisis un lieu de stockage du Wiki pour les lots.".into(),
                                    );
                                    cx.notify();
                                    return;
                                };
                                let result = this.stock.update(cx, |stock, cx| {
                                    stock.import_json(&source, &location, window, cx)
                                });
                                match result {
                                    Ok(Err(error)) => {
                                        this.error = Some(error);
                                        cx.notify();
                                    }
                                    _ => window.close_dialog(cx),
                                }
                            })),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{CommodityId, parse_lots};

    #[test]
    fn hand_mined_commodities_import_in_whole_units_without_wiki_methods() {
        for (name, uuid, label) in [
            ("Sadaryx", "93feeedc-6d17-4b86-b8ae-8e0f4ba56cbf", "sadaryx"),
            (
                "Carinite",
                "d7d39082-ba27-470c-bc9a-d9e82ce838ae",
                "carinite",
            ),
            (
                "Saldynium (Ore)",
                "5fdfdea8-3d75-4287-85c7-f29a722ee351",
                "saldynium",
            ),
            (
                "Jaclium (Ore)",
                "2c1e1693-4d19-446c-8224-ebad36feb618",
                "jaclium",
            ),
        ] {
            let catalog = [CommodityId {
                uuid: uuid.into(),
                name: name.into(),
                methods: Some(vec![]),
                aliases: vec![],
            }];
            let import = |quantity| {
                let source = serde_json::json!([
                    {"cls": label, "q": 377, "qty": quantity}
                ]);
                parse_lots(&source.to_string(), &catalog)
            };
            assert_eq!(import(12.0).unwrap()[0].quantity, 12.0);
            assert!(import(0.012).is_err());
        }
    }

    #[test]
    fn imports_duplicates_aliases_and_missing_quantities_in_order() {
        let catalog = vec![
            CommodityId {
                uuid: "corundum".into(),
                name: "Corundum".into(),
                methods: None,
                aliases: vec!["korund".into()],
            },
            CommodityId {
                uuid: "ice".into(),
                name: "Glacosite".into(),
                methods: Some(vec!["Ground Vehicle".into()]),
                aliases: vec![],
            },
        ];
        let lots = parse_lots(r#"[{"cls":"glacosyte","q":360,"qty":99},{"cls":"glacosyte","q":360,"qty":99},{"cls":"Korund","q":0,"qty":1.125},{"cls":"glacosyte","q":200}]"#, &catalog).unwrap();
        let values: Vec<_> = lots
            .iter()
            .map(|lot| (lot.catalog_index, lot.quality, lot.quantity))
            .collect();
        assert_eq!(
            values,
            [
                (1, 360., 99.),
                (1, 360., 99.),
                (0, 0., 1.125),
                (1, 200., 1.)
            ]
        );
        for row in [
            r#"{"cls":"unknown","q":1}"#,
            r#"{"cls":"corundum","q":-1}"#,
            r#"{"cls":"corundum","q":1,"qty":null}"#,
            r#"{"cls":"corundum","q":1,"qty":1.1234}"#,
            r#"{"cls":"glacosyte","q":1,"qty":1.5}"#,
        ] {
            assert!(
                parse_lots(&format!(r#"[{{"cls":"corundum","q":1}},{row}]"#), &catalog)
                    .err()
                    .unwrap()
                    .contains("Lot 2")
            );
        }
    }
}
