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
    pub scu: f64,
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
    pub fn owned_by(&self, member: &Member) -> bool {
        match self.owner_id.as_deref().filter(|id| !id.is_empty()) {
            Some(id) => id == member.id,
            None => stock_key(&self.owner) == stock_key(&member.handle),
        }
    }

    pub fn same_deposit(&self, draft: &Self, member: &Member) -> bool {
        self.owned_by(member)
            && self.commodity_uuid == draft.commodity_uuid
            && stock_key(&self.location) == stock_key(&draft.location)
            && self.quality == draft.quality
    }

    fn deposit_data(&self) -> Value {
        json!({
            "commodity_uuid": self.commodity_uuid, "name": self.name, "location": self.location,
            "quality": self.quality, "scu": self.scu, "note": self.note,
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

pub fn format_quantity(milli: i128) -> String {
    let absolute = milli.unsigned_abs();
    let digits = (absolute / 1_000).to_string();
    let mut text = String::new();
    if milli < 0 {
        text.push('-');
    }
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push('\u{202f}');
        }
        text.push(digit);
    }
    if absolute % 1_000 > 0 {
        let fraction = format!("{:03}", absolute % 1_000);
        text.push(',');
        text.push_str(fraction.trim_end_matches('0'));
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

pub fn send_stock_deposits(
    lots: Vec<StockLot>,
    mut send: impl FnMut(StockLot) -> Result<StockUpdate, ApiError>,
) -> Vec<(String, Result<StockUpdate, ApiError>)> {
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
                if row.is_none() && response.removed_id.is_none() {
                    return Err(ApiError::Backend("Confirmation du dépôt absente.".into()));
                }
                Ok(StockUpdate {
                    rows: row.into_iter().collect(),
                    removed: response.removed_id.into_iter().collect(),
                })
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
                    "action": "stock_move", "ids": ids, "location": location,
                }),
            ),
            Self::Delete(id) => {
                api.delete("stock", &id)?;
                Ok(StockUpdate {
                    rows: Vec::new(),
                    removed: vec![id],
                })
            }
        }
    }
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

    #[test]
    fn stock_batch_keeps_each_request_and_stops_sending_after_token_rejection() {
        let lot = |index: usize| StockLot {
            id: format!("st_00000000-0000-4000-8000-{index:012}"),
            owner: "Ada".into(),
            owner_id: Some("pilot-1".into()),
            commodity_uuid: "gold".into(),
            name: "Gold".into(),
            location: format!("Lieu {index}"),
            quality: None,
            scu: 1.125,
            note: String::new(),
            deposited_at: String::new(),
            created_at: String::new(),
        };
        let confirmed = |index| json!({"ok": true, "item": lot(index)});
        let (api, server) = fixture(vec![
            confirmed(1),
            json!({"ok": true}),
            confirmed(3),
            json!({"ok": false, "code": "invalid_token"}),
            confirmed(2),
        ]);
        let send = |lot| StockChange::Deposit(lot).send(&api);
        let results = send_stock_deposits((1..=5).map(lot).collect(), send);
        assert!(results[0].1.is_ok());
        assert!(matches!(results[1].1, Err(ApiError::Backend(_))));
        assert!(results[2].1.is_ok());
        assert!(matches!(results[3].1, Err(ApiError::InvalidToken)));
        assert!(matches!(results[4].1, Err(ApiError::InvalidToken)));
        let retry = send_stock_deposits(vec![lot(2)], send);
        assert!(retry[0].1.is_ok());

        let calls = server.join().unwrap();
        for (request, index) in calls.iter().zip([1, 2, 3, 4, 2]) {
            assert_eq!(request["action"], "stock_deposit");
            assert_eq!(request["requestId"], lot(index).id);
            assert_eq!(request["data"]["location"], lot(index).location);
        }
        assert_eq!(calls[1], calls[4]);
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
}
