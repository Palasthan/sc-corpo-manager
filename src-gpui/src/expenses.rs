use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::backend::{ApiError, Authenticated, Member};

const MAX_AMOUNT: i64 = 9_007_199_254_740_991;

#[derive(Clone, Deserialize, Serialize)]
pub struct Expense {
    pub id: String,
    pub label: String,
    pub amount: f64,
    #[serde(rename = "type", default)]
    pub kind: ExpenseKind,
    pub payer_id: String,
    pub participant_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by: Option<String>,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub guest_names: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub enum ExpenseLedger {
    Shared {
        entries: Vec<Expense>,
        receipts: Vec<Receipt>,
        revision: String,
    },
    Legacy(Vec<Expense>),
}

#[derive(Deserialize)]
pub struct Receipt {
    pub id: String,
    pub from_id: String,
    pub to_id: String,
    pub amount: i64,
    pub created_at: String,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ExpenseKind {
    #[default]
    Depense,
    Gain,
}

impl ExpenseKind {
    pub const ALL: [Self; 2] = [Self::Gain, Self::Depense];

    pub fn label(self) -> &'static str {
        match self {
            Self::Depense => "Dépense",
            Self::Gain => "Gain",
        }
    }
}

impl Expense {
    // Entries saved before the aUEC change may still contain a decimal amount.
    pub fn units(&self) -> i64 {
        (self.amount.round() as i64).clamp(0, MAX_AMOUNT)
    }

    pub fn split(&self) -> (i64, i64) {
        let count = self.participant_ids.len() as i64;
        if count == 0 {
            return (0, 0);
        }
        let amount = self.units();
        (amount / count, amount % count)
    }
}

pub enum ExpenseChange {
    Create(Expense),
    Delete(String),
    Receive {
        from_id: String,
        to_id: String,
        amount: i64,
        revision: String,
    },
}

pub enum ExpenseUpdate {
    Created(Expense),
    Deleted(String),
    Received(Receipt),
}

impl ExpenseChange {
    pub fn send(self, api: &Authenticated) -> Result<ExpenseUpdate, ApiError> {
        match self {
            Self::Create(expense) => {
                let mut data = serde_json::to_value(&expense).expect("expense can be serialized");
                data.as_object_mut()
                    .expect("expense is an object")
                    .remove("id");
                let saved = api.save_item::<Expense>("expenses", &expense.id, data, true)?;
                Ok(ExpenseUpdate::Created(
                    saved
                        .filter(|saved| saved.id == expense.id)
                        .unwrap_or(expense),
                ))
            }
            Self::Delete(id) => {
                api.delete("expenses", &id)?;
                Ok(ExpenseUpdate::Deleted(id))
            }
            Self::Receive {
                from_id,
                to_id,
                amount,
                revision,
            } => api
                .receive_expense_settlement(&from_id, &to_id, amount, &revision)
                .map(ExpenseUpdate::Received),
        }
    }
}

pub struct Balance<'a> {
    pub member_id: &'a str,
    pub amount: i128,
}

impl Balance<'_> {
    pub fn is_settled_guest(&self) -> bool {
        self.amount == 0 && is_guest(self.member_id)
    }
}

pub struct Settlement<'a> {
    pub from: &'a str,
    pub to: &'a str,
    pub amount: i64,
}

impl Settlement<'_> {
    pub fn can_confirm(&self, member_id: &str) -> bool {
        if is_guest(self.to) {
            self.from == member_id || is_guest(self.from)
        } else {
            self.to == member_id
        }
    }
}

pub fn balances<'a>(expenses: &'a [Expense], receipts: &'a [Receipt]) -> Vec<Balance<'a>> {
    let mut net = BTreeMap::new();
    for expense in expenses {
        if expense.participant_ids.is_empty() {
            continue;
        }
        let sign = if expense.kind == ExpenseKind::Depense {
            1
        } else {
            -1
        };
        *net.entry(expense.payer_id.as_str()).or_insert(0) += sign * i128::from(expense.units());
        let (base, remainder) = expense.split();
        for (index, participant) in expense.participant_ids.iter().enumerate() {
            let share = base + i64::from((index as i64) < remainder);
            *net.entry(participant.as_str()).or_insert(0) -= sign * i128::from(share);
        }
    }
    for receipt in receipts {
        *net.entry(receipt.from_id.as_str()).or_insert(0) += i128::from(receipt.amount);
        *net.entry(receipt.to_id.as_str()).or_insert(0) -= i128::from(receipt.amount);
    }
    net.into_iter()
        .map(|(member_id, amount)| Balance { member_id, amount })
        .collect()
}

pub fn settlements<'a>(balances: &[Balance<'a>]) -> Vec<Settlement<'a>> {
    let mut debtors: Vec<_> = balances
        .iter()
        .filter(|balance| balance.amount < 0)
        .map(|balance| (balance.member_id, -balance.amount))
        .collect();
    let mut creditors: Vec<_> = balances
        .iter()
        .filter(|balance| balance.amount > 0)
        .map(|balance| (balance.member_id, balance.amount))
        .collect();
    let by_amount = |a: &(&str, i128), b: &(&str, i128)| {
        b.1.cmp(&a.1)
            .then_with(|| a.0.encode_utf16().cmp(b.0.encode_utf16()))
    };
    debtors.sort_by(by_amount);
    creditors.sort_by(by_amount);
    let (mut debtor, mut creditor) = (0, 0);
    let mut entries = Vec::new();
    while let (Some(from), Some(to)) = (debtors.get_mut(debtor), creditors.get_mut(creditor)) {
        let share = from.1.min(to.1);
        entries.push(Settlement {
            from: from.0,
            to: to.0,
            amount: share.min(i128::from(MAX_AMOUNT)) as i64,
        });
        from.1 -= share;
        to.1 -= share;
        if from.1 == 0 {
            debtor += 1;
        }
        if to.1 == 0 {
            creditor += 1;
        }
    }
    entries
}

pub fn parse_amount(text: &str) -> Option<i64> {
    let digits: String = text
        .trim()
        .chars()
        .filter(|c| !matches!(c, ' ' | '\u{a0}' | '\u{202f}'))
        .collect();
    if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let amount = digits.parse().ok()?;
    (1..=MAX_AMOUNT).contains(&amount).then_some(amount)
}

pub fn auec(amount: impl Into<i128>) -> String {
    format!("{}\u{a0}aUEC", auec_number(amount.into()))
}

pub(crate) fn auec_number(amount: i128) -> String {
    let units = amount.unsigned_abs().to_string();
    let mut text = if amount < 0 {
        String::from("-")
    } else {
        String::new()
    };
    for (index, digit) in units.chars().enumerate() {
        if index > 0 && (units.len() - index).is_multiple_of(3) {
            text.push('\u{202f}');
        }
        text.push(digit);
    }
    text
}

pub fn name<'a>(id: &'a str, members: &'a [Member], guest: Option<&'a str>) -> &'a str {
    members
        .iter()
        .find(|member| member.id == id)
        .map(|member| member.display_name.as_str())
        .or(guest)
        .unwrap_or_else(|| {
            id.strip_prefix("guest:")
                .or_else(|| id.strip_prefix("h_"))
                .unwrap_or(id)
        })
}

pub fn is_guest(id: &str) -> bool {
    id.starts_with("guest:")
}

pub fn manual_player(handle: &str, members: &[Member]) -> Option<String> {
    let handle = handle.trim();
    if handle.is_empty()
        || handle.len() > 64
        || !handle
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
    {
        return None;
    }
    if let Some(member) = members
        .iter()
        .find(|member| member.handle.eq_ignore_ascii_case(handle))
    {
        return Some(member.id.clone());
    }
    Some(format!("guest:{}", handle.to_ascii_lowercase()))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        Balance, Expense, ExpenseChange, ExpenseUpdate, Receipt, Settlement, auec, balances,
        manual_player, name, parse_amount, settlements,
    };
    use crate::backend::tests::fixture;

    #[test]
    fn legacy_expenses_and_gains_net_out_with_the_same_share_rules() {
        let entries: Vec<Expense> = serde_json::from_value(json!([
            {"id":"one", "label":"Achat", "amount":60, "payer_id":"pilot1", "participant_ids":["pilot1","pilot2","pilot3"], "created_at":""},
            {"id":"two", "label":"Vente", "amount":30, "type":"gain", "payer_id":"pilot2", "participant_ids":["pilot1","pilot2","pilot3"], "created_at":""}
        ])).unwrap();
        let balances = balances(&entries, &[]);
        assert_eq!(
            balances
                .iter()
                .map(|row| (row.member_id, row.amount))
                .collect::<Vec<_>>(),
            [("pilot1", 50), ("pilot2", -40), ("pilot3", -10)]
        );
        let transfers = settlements(&balances);
        assert_eq!(
            (transfers[0].from, transfers[0].to, transfers[0].amount),
            ("pilot2", "pilot1", 40)
        );
        assert_eq!(
            (transfers[1].from, transfers[1].to, transfers[1].amount),
            ("pilot3", "pilot1", 10)
        );
    }

    #[test]
    fn amounts_accept_whole_auec_with_grouping_spaces() {
        assert_eq!(parse_amount(" 12\u{202f}500 "), Some(12_500));
        for value in ["0", "1.0", "12,50", "1e8", "-12", "9007199254740992"] {
            assert!(parse_amount(value).is_none());
        }
        assert_eq!(auec(-12345), "-12\u{202f}345\u{a0}aUEC");
    }

    #[test]
    fn a_received_settlement_updates_the_integer_split_and_keeps_other_debts() {
        let mut entries: Vec<Expense> = serde_json::from_value(json!([
            {"id":"fuel", "label":"Achat", "amount":10.5, "payer_id":"pilot",
             "participant_ids":["pilot", "guest:comet", "guest:orbit"], "created_at":""}
        ]))
        .unwrap();
        let before = balances(&entries, &[]);
        assert!(!before.iter().any(Balance::is_settled_guest));
        let proposed = settlements(&before);
        assert_eq!(
            (proposed[0].from, proposed[0].to, proposed[0].amount),
            ("guest:comet", "pilot", 4)
        );
        let receipts = [Receipt {
            id: "receipt".into(),
            from_id: proposed[0].from.into(),
            to_id: proposed[0].to.into(),
            amount: proposed[0].amount,
            created_at: String::new(),
        }];
        let after = balances(&entries, &receipts);
        assert_eq!(
            after
                .iter()
                .map(|balance| (balance.member_id, balance.amount))
                .collect::<Vec<_>>(),
            [("guest:comet", 0), ("guest:orbit", -3), ("pilot", 3)]
        );
        let remaining = settlements(&after);
        assert_eq!(remaining.len(), 1);
        assert_eq!((remaining[0].from, remaining[0].amount), ("guest:orbit", 3));
        let settled_guests: Vec<_> = after
            .iter()
            .filter(|balance| balance.is_settled_guest())
            .map(|balance| balance.member_id)
            .collect();
        assert_eq!(settled_guests, ["guest:comet"]);
        assert!(
            !Balance {
                member_id: "pilot",
                amount: 0
            }
            .is_settled_guest()
        );

        entries.push(
            serde_json::from_value(json!({
                "id":"fuel2", "label":"Achat", "amount":1, "payer_id":"pilot",
                "participant_ids":["guest:comet"], "created_at":""
            }))
            .unwrap(),
        );
        let reopened = balances(&entries, &receipts);
        let comet = reopened
            .iter()
            .find(|balance| balance.member_id == "guest:comet")
            .unwrap();
        assert_eq!(comet.amount, -1);
        assert!(!comet.is_settled_guest());
        assert_eq!(receipts[0].from_id, "guest:comet");
    }

    #[test]
    fn typing_an_external_player_again_reuses_the_accounting_identity() {
        let id = manual_player("  Comet-X ", &[]).unwrap();
        assert_eq!(manual_player("comet-x", &[]).as_ref(), Some(&id));
        assert_eq!(name(&id, &[], Some("Comet-X")), "Comet-X");
        assert!(manual_player("Comet X", &[]).is_none());
        assert!(manual_player("Comet,Orbit", &[]).is_none());
        let member = serde_json::from_value(
            json!({"id": "pilot", "handle": "Pilot", "display_name": "Pilot"}),
        )
        .unwrap();
        assert_eq!(manual_player("pilot", &[member]).as_deref(), Some("pilot"));
    }

    #[test]
    fn settlement_confirmation_depends_on_the_participants() {
        for (from, to, aurore, boreal) in [
            ("aurore", "boreal", false, true),
            ("guest:comet", "aurore", true, false),
            ("aurore", "guest:orbit", true, false),
            ("guest:comet", "guest:orbit", true, true),
        ] {
            let transfer = Settlement {
                from,
                to,
                amount: 100,
            };
            assert_eq!(transfer.can_confirm("aurore"), aurore);
            assert_eq!(transfer.can_confirm("boreal"), boreal);
        }
    }

    #[test]
    fn retry_preserves_the_expense_id_and_create_only_contract() {
        let record = json!({
            "id":"exp_test", "label":"Carburant", "amount":12.50, "type":"depense",
            "payer_id":"one", "participant_ids":["one","guest:comet-x"], "created_at":"2026-11-30T14:05:00Z",
            "guest_names": {"guest:comet-x":"Comet-X"},
        });
        let expense: Expense = serde_json::from_value(record.clone()).unwrap();
        assert!(expense.created_by.is_none());
        let mut saved_record = record;
        saved_record["created_by"] = json!("declarant");
        let (api, server) = fixture(vec![
            json!({"ok":true,"item":saved_record.clone()}),
            json!({"ok":true,"item":saved_record}),
        ]);
        for _ in 0..2 {
            let Ok(ExpenseUpdate::Created(saved)) =
                ExpenseChange::Create(expense.clone()).send(&api)
            else {
                panic!("Expected an expense");
            };
            assert_eq!(saved.id, "exp_test");
            assert_eq!(saved.created_by.as_deref(), Some("declarant"));
        }
        let requests = server.join().unwrap();
        assert_eq!(requests[0], requests[1]);
        assert_eq!(requests[0]["id"], "exp_test");
        assert_eq!(requests[0]["table"], "expenses");
        assert_eq!(requests[0]["createOnly"], true);
        assert!(requests[0]["data"].get("id").is_none());
        assert!(requests[0]["data"].get("created_by").is_none());
        assert_eq!(
            requests[0]["data"]["guest_names"]["guest:comet-x"],
            "Comet-X"
        );
    }
}
