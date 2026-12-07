use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use unicode_normalization::UnicodeNormalization;

use crate::{
    backend::{ApiError, Authenticated, Member},
    expense_queue::PendingEntry,
};

#[derive(Clone, Deserialize, Serialize)]
pub struct StockLot {
    pub id: String,
    pub owner: String,
    #[serde(default)]
    pub owner_id: Option<String>,
    pub commodity_uuid: String,
    pub name: String,
    #[serde(default)]
    pub location: String,
    #[serde(default)]
    pub quality: Option<f64>,
    #[serde(alias = "scu")]
    pub qty: f64,
    pub unit: Option<StockUnit>,
    #[serde(default)]
    pub deposited_at: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub created_at: String,
}

impl PendingEntry for StockLot {
    const DIRECTORY: &'static str = "pending-stock";
    const ID_PREFIX: &'static str = "st_";

    fn id(&self) -> &str {
        &self.id
    }
}

impl StockLot {
    pub fn volume_milli(&self) -> i128 {
        self.unit.unwrap_or_default().volume_milli(self.qty)
    }

    pub fn quantity_label(&self) -> String {
        self.unit.unwrap_or_default().display(self.qty)
    }

    pub fn classify_legacy_draft(&mut self, unit: StockUnit) -> Result<(), &'static str> {
        if self.unit.is_none() {
            unit.parse(&self.qty.to_string())?;
            self.unit = Some(unit);
        }
        Ok(())
    }

    pub fn owned_by(&self, member: &Member) -> bool {
        match self.owner_id.as_deref().filter(|id| !id.is_empty()) {
            Some(id) => id == member.id,
            None => stock_key(&self.owner) == stock_key(&member.handle),
        }
    }

    pub fn same_deposit(&self, draft: &Self, member: &Member) -> bool {
        self.owned_by(member)
            && self.commodity_uuid == draft.commodity_uuid
            && self.unit == draft.unit
            && stock_key(&self.location) == stock_key(&draft.location)
            && self.quality == draft.quality
    }

    fn deposit_data(&self) -> Value {
        json!({
            "commodity_uuid": self.commodity_uuid, "name": self.name, "location": self.location,
            "quality": self.quality, "qty": self.qty, "unit": self.unit, "note": self.note,
        })
    }
}

pub fn sort_stock(lots: &mut [StockLot]) {
    lots.sort_by(|a, b| {
        b.deposited_at
            .cmp(&a.deposited_at)
            .then_with(|| a.id.cmp(&b.id))
    });
}

pub fn stock_key(value: &str) -> String {
    value.trim().nfc().collect::<String>().to_lowercase()
}

pub fn parse_stock_quantity(value: &str) -> Option<f64> {
    let value = value.trim().replace(',', ".");
    let (whole, decimals) = value.split_once('.').unwrap_or((&value, ""));
    if value.is_empty()
        || value.ends_with('.')
        || decimals.len() > 3
        || !whole
            .bytes()
            .chain(decimals.bytes())
            .all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let parsed: f64 = value.parse().ok()?;
    let milli = (parsed * 1_000.0).round();
    (milli > 0.0 && milli <= 9_007_199_254_740_991.0 && milli / 1_000.0 == parsed).then_some(parsed)
}

pub fn thousandths(quantity: f64) -> i128 {
    (quantity * 1_000.0).round() as i128
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Deserialize, Serialize)]
pub enum StockUnit {
    #[default]
    #[serde(rename = "scu")]
    Scu,
    #[serde(rename = "u")]
    Pieces,
}

impl StockUnit {
    pub fn from_methods(methods: &[String]) -> Self {
        if !methods.iter().any(|method| method == "Ship")
            && methods
                .iter()
                .any(|method| matches!(method.as_str(), "FPS" | "Ground Vehicle"))
        {
            Self::Pieces
        } else {
            Self::Scu
        }
    }

    pub fn field_label(self) -> &'static str {
        match self {
            Self::Scu => "Quantité (SCU)",
            Self::Pieces => "Quantité (u)",
        }
    }

    pub fn parse(self, input: &str) -> Result<f64, &'static str> {
        match self {
            Self::Scu => parse_stock_quantity(input)
                .ok_or("Saisis une quantité positive avec au plus trois décimales (SCU)."),
            Self::Pieces => {
                let input = input.trim();
                let units = input
                    .bytes()
                    .all(|byte| byte.is_ascii_digit())
                    .then(|| input.parse::<u64>().ok())
                    .flatten()
                    .filter(|&units| (1..=9_007_199_254_740_991).contains(&units))
                    .ok_or("Saisis un nombre entier positif d’unités (u).")?;
                Ok(units as f64)
            }
        }
    }

    pub fn volume_milli(self, qty: f64) -> i128 {
        match self {
            Self::Scu => thousandths(qty),
            Self::Pieces => qty as i128,
        }
    }

    pub fn display(self, qty: f64) -> String {
        let milli = self.volume_milli(qty);
        match self {
            Self::Scu => format!("{} SCU", format_quantity(milli)),
            Self::Pieces => format!(
                "{} u",
                format_grouped_integer(milli.unsigned_abs(), milli < 0)
            ),
        }
    }
}

pub fn format_quantity(milli: i128) -> String {
    let absolute = milli.unsigned_abs();
    let mut text = format_grouped_integer(absolute / 1_000, milli < 0);
    if absolute % 1_000 > 0 {
        let fraction = format!("{:03}", absolute % 1_000);
        text.push(',');
        text.push_str(fraction.trim_end_matches('0'));
    }
    text
}

fn format_grouped_integer(value: u128, negative: bool) -> String {
    let digits = value.to_string();
    let mut text = String::new();
    if negative {
        text.push('-');
    }
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push('\u{202f}');
        }
        text.push(digit);
    }
    text
}

pub enum StockChange {
    Deposit(StockLot),
    Edit(StockLot),
    Move { ids: Vec<String>, location: String },
    Delete(String),
}

#[derive(Deserialize)]
pub struct StockUpdate {
    pub rows: Vec<StockLot>,
    pub removed: Vec<String>,
}

type DepositResults = Vec<(String, Result<StockUpdate, ApiError>)>;

pub fn send_stock_deposits(
    api: &Authenticated,
    lots: Vec<StockLot>,
) -> Result<DepositResults, ApiError> {
    if lots.len() > 1 {
        let deposits: Vec<_> = lots
            .iter()
            .map(|lot| json!({ "requestId": lot.id, "data": lot.deposit_data() }))
            .collect();
        match api.call(json!({ "action": "stock_deposit_many", "deposits": deposits })) {
            Ok(response) => return decode_deposit_results(response.results, &lots),
            Err(ApiError::UnknownAction) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(send_individual_deposits(lots, |lot| {
        StockChange::Deposit(lot).send(api)
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DepositResult {
    request_id: String,
    ok: bool,
    item: Option<StockLot>,
    removed_id: Option<String>,
    error: Option<String>,
}

fn decode_deposit_results(value: Value, lots: &[StockLot]) -> Result<DepositResults, ApiError> {
    let results: Vec<DepositResult> = serde_json::from_value(value).map_err(incomplete_stock)?;
    if results.len() != lots.len() {
        return Err(missing_deposit_confirmation());
    }
    results
        .into_iter()
        .zip(lots)
        .map(|(result, lot)| {
            if result.request_id != lot.id {
                return Err(missing_deposit_confirmation());
            }
            let update = if result.ok {
                Ok(deposit_update(result.item, result.removed_id)?)
            } else {
                Err(ApiError::Backend(
                    result.error.ok_or_else(missing_deposit_confirmation)?,
                ))
            };
            Ok((result.request_id, update))
        })
        .collect()
}

fn send_individual_deposits(
    lots: Vec<StockLot>,
    mut send: impl FnMut(StockLot) -> Result<StockUpdate, ApiError>,
) -> DepositResults {
    let mut invalid_token = false;
    lots.into_iter()
        .map(|lot| {
            let id = lot.id.clone();
            let result = if invalid_token {
                Err(ApiError::InvalidToken)
            } else {
                send(lot)
            };
            invalid_token = matches!(result, Err(ApiError::InvalidToken));
            (id, result)
        })
        .collect()
}

impl StockChange {
    pub fn send(self, api: &Authenticated) -> Result<StockUpdate, ApiError> {
        match self {
            Self::Deposit(lot) => {
                let response = api.call(json!({
                    "action": "stock_deposit", "requestId": lot.id, "data": lot.deposit_data(),
                }))?;
                let row: Option<StockLot> =
                    serde_json::from_value(response.item).map_err(incomplete_stock)?;
                deposit_update(row, response.removed_id)
            }
            Self::Edit(lot) => stock_change(
                api,
                json!({
                    "action": "stock_edit", "id": lot.id, "expectedDeposit": lot.deposited_at,
                    "data": lot.deposit_data(),
                }),
            ),
            Self::Move { ids, location } => stock_change(
                api,
                json!({
                    "action": "stock_move", "ids": ids, "location": location, "stockQuantityVersion": 1,
                }),
            ),
            Self::Delete(id) => {
                api.call(json!({
                    "action": "del", "table": "stock", "id": id, "stockQuantityVersion": 1,
                }))?;
                Ok(StockUpdate {
                    rows: Vec::new(),
                    removed: vec![id],
                })
            }
        }
    }
}

fn missing_deposit_confirmation() -> ApiError {
    ApiError::Backend("Confirmation du dépôt absente ou incomplète.".into())
}

fn deposit_update(row: Option<StockLot>, removed: Option<String>) -> Result<StockUpdate, ApiError> {
    if row.is_none() && removed.is_none() {
        return Err(missing_deposit_confirmation());
    }
    Ok(StockUpdate {
        rows: row.into_iter().collect(),
        removed: removed.into_iter().collect(),
    })
}

fn stock_change(api: &Authenticated, payload: Value) -> Result<StockUpdate, ApiError> {
    let response = api.call(payload).map_err(|error| match error {
        ApiError::UnknownAction => ApiError::Backend(
            "Publie le Code.gs à jour pour modifier ou relocaliser les lots de stockage.".into(),
        ),
        other => other,
    })?;
    serde_json::from_value(response.item).map_err(incomplete_stock)
}

fn incomplete_stock(_: serde_json::Error) -> ApiError {
    ApiError::Backend("Réponse de stockage incomplète.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::tests::fixture;

    fn lot(index: usize) -> StockLot {
        StockLot {
            id: format!("st_00000000-0000-4000-8000-{index:012}"),
            owner: "Ada".into(),
            owner_id: Some("pilot-1".into()),
            commodity_uuid: "gold".into(),
            name: "Gold".into(),
            location: format!("Lieu {index}"),
            quality: None,
            qty: 1.125,
            unit: Some(StockUnit::Scu),
            note: String::new(),
            deposited_at: String::new(),
            created_at: String::new(),
        }
    }

    #[test]
    fn stock_batch_keeps_each_request_and_stops_sending_after_token_rejection() {
        let confirmed = |index| json!({"ok": true, "item": lot(index)});
        let (api, server) = fixture(vec![
            json!({"ok":false, "error":"Action inconnue"}),
            confirmed(1),
            json!({"ok": true}),
            confirmed(3),
            json!({"ok": false, "code": "invalid_token"}),
            confirmed(2),
        ]);
        let results = send_stock_deposits(&api, (1..=5).map(lot).collect())
            .ok()
            .unwrap();
        assert!(results[0].1.is_ok());
        assert!(matches!(results[1].1, Err(ApiError::Backend(_))));
        assert!(results[2].1.is_ok());
        assert!(matches!(results[3].1, Err(ApiError::InvalidToken)));
        assert!(matches!(results[4].1, Err(ApiError::InvalidToken)));
        let retry = send_stock_deposits(&api, vec![lot(2)]).ok().unwrap();
        assert!(retry[0].1.is_ok());

        let calls = server.join().unwrap();
        assert_eq!(calls[0]["action"], "stock_deposit_many");
        assert_eq!(calls[0]["deposits"].as_array().unwrap().len(), 5);
        for (request, index) in calls[1..].iter().zip([1, 2, 3, 4, 2]) {
            assert_eq!(request["action"], "stock_deposit");
            assert_eq!(request["requestId"], lot(index).id);
            assert_eq!(request["data"]["location"], lot(index).location);
            assert_eq!(
                request["requestId"],
                calls[0]["deposits"][index - 1]["requestId"]
            );
        }
        assert_eq!(calls[2], calls[5]);
    }

    #[test]
    fn grouped_deposits_return_ordered_results_in_one_post() {
        let (api, server) = fixture(vec![json!({"ok":true, "results":[
            {"requestId":lot(1).id, "ok":true, "item":lot(1)},
            {"requestId":lot(2).id, "ok":false, "error":"Dépôt invalide."},
            {"requestId":lot(3).id, "ok":true, "item":null, "removedId":"old-lot"}
        ]})]);
        let results = send_stock_deposits(&api, (1..=3).map(lot).collect())
            .ok()
            .unwrap();
        assert_eq!(results[0].1.as_ref().ok().unwrap().rows[0].id, lot(1).id);
        assert!(
            matches!(&results[1].1, Err(ApiError::Backend(message)) if message == "Dépôt invalide.")
        );
        assert_eq!(results[2].1.as_ref().ok().unwrap().removed, ["old-lot"]);
        let calls = server.join().unwrap();
        assert_eq!(calls[0]["action"], "stock_deposit_many");
        assert_eq!(calls[0]["deposits"][2]["requestId"], lot(3).id);
    }

    #[test]
    fn grouped_deposits_reject_uncorrelated_or_global_responses_without_fallback() {
        let responses = [
            json!({"ok":true, "results":[
                {"requestId":lot(1).id, "ok":true, "item":lot(1)},
                {"requestId":lot(1).id, "ok":true, "item":lot(1)}
            ]}),
            json!({"ok":false, "error":"Le classeur est occupé."}),
            json!({"ok":false, "code":"invalid_token"}),
        ];
        for (index, response) in responses.into_iter().enumerate() {
            let (api, server) = fixture(vec![response]);
            let result = send_stock_deposits(&api, vec![lot(1), lot(2)]);
            assert_eq!(matches!(result, Err(ApiError::InvalidToken)), index == 2);
            assert!(result.is_err());
            assert_eq!(server.join().unwrap()[0]["action"], "stock_deposit_many");
        }
    }

    #[test]
    fn stock_quantities_keep_three_decimal_places() {
        for (text, expected) in [("1,125", 1.125), (".025", 0.025), ("12", 12.0)] {
            assert_eq!(parse_stock_quantity(text), Some(expected));
        }
        for text in [
            "1.0001",
            "1e3",
            "1.",
            "0",
            "-1,5",
            "1,2.3",
            "  ",
            "9007199254741",
        ] {
            assert!(parse_stock_quantity(text).is_none(), "{text}");
        }
        assert_eq!(format_quantity(1234567), "1\u{202f}234,567");
        assert_eq!(format_quantity(10000), "10");
        assert_eq!(format_quantity(1020), "1,02");
    }
    #[test]
    fn stock_units_preserve_volume_and_require_whole_pieces() {
        let pieces = StockUnit::from_methods(&["Ground Vehicle".into()]);
        let ship = StockUnit::from_methods(&["Ship".into(), "FPS".into()]);
        let fps = StockUnit::from_methods(&["FPS".into()]);
        assert_eq!(pieces.parse("99"), Ok(99.0));
        assert_eq!(fps.parse("1"), Ok(1.0));
        for invalid in ["0", "-1", "1,5", "1.5"] {
            assert!(pieces.parse(invalid).is_err());
        }
        assert_eq!(ship.parse("1,125"), Ok(1.125));
        assert_eq!(StockUnit::from_methods(&[]).parse("1,125"), Ok(1.125));
        assert_eq!(pieces.display(99.0), "99 u");
        assert_eq!(pieces.display(99000.0), "99\u{202f}000 u");
        assert_eq!(ship.display(1.125), "1,125 SCU");
        let total = pieces.volume_milli(pieces.parse("99").unwrap())
            + ship.volume_milli(ship.parse("1,125").unwrap());
        assert_eq!(format_quantity(total), "1,224");
    }

    #[test]
    fn legacy_stock_draft_keeps_its_quantity_and_request_id_on_retry() {
        let original = lot(1);
        let mut old = serde_json::to_value(&original).unwrap();
        let fields = old.as_object_mut().unwrap();
        fields.remove("unit");
        fields.remove("qty");
        fields.insert("scu".into(), json!(99));
        let mut draft: StockLot = serde_json::from_value(old).unwrap();
        assert!(draft.unit.is_none());
        draft.classify_legacy_draft(StockUnit::Pieces).unwrap();
        let mut restored: StockLot =
            serde_json::from_value(serde_json::to_value(draft).unwrap()).unwrap();
        restored.classify_legacy_draft(StockUnit::Scu).unwrap();
        assert_eq!(restored.id, original.id);
        assert_eq!(restored.deposit_data()["qty"], 99.0);
        assert_eq!(restored.deposit_data()["unit"], "u");
        assert_eq!(restored.volume_milli(), 99);
    }
}
