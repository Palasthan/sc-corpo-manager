use std::collections::BTreeMap;

use jiff::civil::Date;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    backend::{ApiError, Authenticated, Member},
    expense_queue::PendingEntry,
    market::get_market,
    wiki,
};

#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
pub enum SalvageStatus {
    #[default]
    #[serde(rename = "En vol", alias = "En cours")]
    InFlight,
    #[serde(rename = "En cours de raffinage")]
    Refining,
    #[serde(rename = "Prêt pour vente")]
    Ready,
    #[serde(rename = "Vente incomplète")]
    PartialSale,
    #[serde(rename = "Clôturé")]
    Closed,
}

impl SalvageStatus {
    pub const OPEN: [Self; 4] = [
        Self::InFlight,
        Self::Refining,
        Self::Ready,
        Self::PartialSale,
    ];
    pub const ALL: [Self; 5] = [
        Self::InFlight,
        Self::Refining,
        Self::Ready,
        Self::PartialSale,
        Self::Closed,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::InFlight => "En vol",
            Self::Refining => "En cours de raffinage",
            Self::Ready => "Prêt pour vente",
            Self::PartialSale => "Vente incomplète",
            Self::Closed => "Clôturé",
        }
    }

    pub fn color(self) -> u32 {
        match self {
            Self::InFlight => 0x35c8ff,
            Self::Refining => 0xa78bfa,
            Self::Ready => 0x3ddc97,
            Self::PartialSale => 0xf0b35c,
            Self::Closed => crate::theme::MUTED,
        }
    }
}

#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
pub enum CmType {
    #[default]
    #[serde(rename = "Construction Rubble")]
    Rubble,
    #[serde(rename = "Construction Pieces")]
    Pieces,
    #[serde(rename = "Construction Salvage")]
    Salvage,
}

impl CmType {
    pub const ALL: [Self; 3] = [Self::Rubble, Self::Pieces, Self::Salvage];

    pub fn label(self) -> &'static str {
        match self {
            Self::Rubble => "Débris de construction (Salvation, Vulture, Fortune)",
            Self::Pieces => "Morceaux de construction (MOTH, Hyun)",
            Self::Salvage => "Récup. de construction (Reclaimer)",
        }
    }

    pub fn yield_pct(self) -> u8 {
        match self {
            Self::Rubble => 30,
            Self::Pieces => 20,
            Self::Salvage => 15,
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub struct SalvageSession {
    pub id: String,
    pub date: String,
    pub crew: Vec<String>,
    /// Participant IDs keyed by the handles stored in `crew`. Older sessions only have handles.
    #[serde(default)]
    pub crew_ids: BTreeMap<String, String>,
    pub rmc_scu: f64,
    pub cm_scu: f64,
    #[serde(default)]
    pub cm_type: CmType,
    pub price_rmc: f64,
    pub price_cm: f64,
    pub costs: f64,
    pub status: SalvageStatus,
    #[serde(default)]
    pub refinery_location: String,
    #[serde(default)]
    pub seller: String,
    pub created_at: String,
    #[serde(default, skip_serializing)]
    pub revision: Option<String>,
}

pub fn crew_handle<'a>(
    crew: &'a [String],
    ids: &BTreeMap<String, String>,
    member: &Member,
) -> Option<&'a str> {
    crew.iter().find_map(|handle| {
        let selected = match ids.get(handle) {
            Some(id) => id == &member.id,
            None => handle.trim().eq_ignore_ascii_case(&member.handle),
        };
        selected.then_some(handle.as_str())
    })
}

impl PendingEntry for SalvageSession {
    const DIRECTORY: &'static str = "pending-salvage";
    const ID_PREFIX: &'static str = "sv_";
    fn id(&self) -> &str {
        &self.id
    }
}

impl SalvageSession {
    pub fn day(&self) -> Option<Date> {
        self.date.get(..10)?.parse().ok()
    }

    pub fn refined(&self) -> f64 {
        (self.cm_scu * f64::from(self.cm_type.yield_pct())).round() / 100.0
    }

    pub fn gross(&self) -> f64 {
        self.rmc_scu * self.price_rmc + self.refined() * self.price_cm
    }

    pub fn net(&self) -> f64 {
        self.gross() - self.costs
    }

    pub fn share(&self) -> f64 {
        if self.crew.is_empty() {
            return 0.0;
        }
        self.net() / self.crew.len() as f64
    }

    fn payload(&self) -> Value {
        let mut data = json!(self);
        data.as_object_mut().expect("session object").remove("id");
        data
    }
}

pub enum SalvageChange {
    Create(SalvageSession),
    Edit(SalvageSession),
    Status(String, SalvageStatus),
    Close {
        id: String,
        revision: String,
        seller_id: String,
    },
    Delete(String),
}

impl SalvageChange {
    pub fn id(&self) -> &str {
        match self {
            Self::Create(session) | Self::Edit(session) => &session.id,
            Self::Status(id, _) | Self::Close { id, .. } | Self::Delete(id) => id,
        }
    }

    pub fn send(self, api: &Authenticated) -> Result<Option<SalvageSession>, ApiError> {
        match self {
            Self::Create(session) => Ok(Some(
                api.save_item::<SalvageSession>("salvage", &session.id, session.payload(), true)?
                    .filter(|saved| saved.id == session.id)
                    .unwrap_or(session),
            )),
            Self::Edit(session) => {
                let mut data = session.payload();
                data.as_object_mut()
                    .expect("session object")
                    .remove("status");
                update(
                    api,
                    json!({"action": "salvage_update", "id": session.id, "data": data}),
                )
            }
            Self::Status(id, status) => update(
                api,
                json!({"action": "salvage_update", "id": id, "data": {"status": status}}),
            ),
            Self::Close {
                id,
                revision,
                seller_id,
            } => {
                let saved = update(
                    api,
                    json!({"action": "salvage_close", "id": id, "revision": revision, "sellerId": seller_id}),
                )?;
                if !saved.as_ref().is_some_and(|session| {
                    session.id == id && session.status == SalvageStatus::Closed
                }) {
                    return Err(ApiError::Backend(
                        "La clôture n’a pas été confirmée.".into(),
                    ));
                }
                Ok(saved)
            }
            Self::Delete(id) => {
                api.delete("salvage", &id)?;
                Ok(None)
            }
        }
    }
}

fn update(api: &Authenticated, request: Value) -> Result<Option<SalvageSession>, ApiError> {
    let response = api.call(request).map_err(|error| match error {
        ApiError::UnknownAction => {
            ApiError::Backend("Publie Code.gs à jour pour modifier une session de salvage.".into())
        }
        other => other,
    })?;
    serde_json::from_value(response.item)
        .map_err(|_| ApiError::Backend("Réponse de salvage incomplète.".into()))
}

pub fn sale_prices() -> Result<(Option<f64>, Option<f64>), String> {
    let client = wiki::wiki_client()?;
    let (rmc, cm) = std::thread::scope(|scope| {
        let rmc = scope.spawn(|| get_market(&client, "recycled-material-composite"));
        let cm = scope.spawn(|| get_market(&client, "construction-materials"));
        let recover = |result: std::thread::Result<_>| {
            result.unwrap_or_else(|_| Err("Chargement des prix interrompu.".into()))
        };
        (recover(rmc.join()), recover(cm.join()))
    });
    let best = |market: &crate::market::Market| {
        market
            .best_sell()
            .map(|terminal| terminal.price_buy.round())
    };
    let rmc_price = rmc.as_ref().ok().and_then(best);
    let cm_price = cm.as_ref().ok().and_then(best);
    if rmc_price.is_none() && cm_price.is_none() {
        return Err(rmc
            .err()
            .or_else(|| cm.err())
            .unwrap_or_else(|| "Aucun terminal ne rachète actuellement le RMC ou le CM.".into()));
    }
    Ok((rmc_price, cm_price))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persisted_session_values_use_the_legacy_cargo_and_price_units() {
        let row = json!({
            "id": "sv_monday", "date": "2026-11-30T00:00:00.000Z", "crew": ["Aurore", "Boreal"],
            "rmc_scu": 12.5, "cm_scu": 20, "cm_type": "Construction Pieces",
            "price_rmc": 100, "price_cm": 150, "costs": 50, "status": "Prêt pour vente",
            "created_at": "2026-11-30T00:00:00Z"
        });
        let session: SalvageSession = serde_json::from_value(row).unwrap();
        assert!(session.crew_ids.is_empty());
        assert_eq!(session.day().unwrap().to_string(), "2026-11-30");
        assert_eq!(session.refined(), 4.0);
        assert_eq!(session.gross(), 1850.0);
        assert_eq!(session.net(), 1800.0);
        assert_eq!(session.share(), 900.0);
        assert_eq!(session.payload()["status"], "Prêt pour vente");
    }

    #[test]
    fn persisted_external_crew_keeps_the_handle_and_tricount_identity() {
        let row = json!({
            "id": "sv_guests", "date": "2026-11-30", "crew": ["Aurore", "Comet-X"],
            "crew_ids": {"Aurore": "pilot-1", "Comet-X": "guest:comet-x"},
            "rmc_scu": 10, "cm_scu": 0, "price_rmc": 100, "price_cm": 0,
            "costs": 0, "status": "Clôturé", "created_at": "2026-11-30T00:00:00Z"
        });
        let session: SalvageSession = serde_json::from_value(row.clone()).unwrap();
        assert_eq!(session.share(), 500.0);
        assert_eq!(session.payload()["crew"], row["crew"]);
        assert_eq!(session.payload()["crew_ids"], row["crew_ids"]);
    }

    #[test]
    fn closing_salvage_sends_the_reviewed_revision_and_seller_identity() {
        let row = json!({
            "id": "sv_test", "date": "2026-11-30", "crew": ["Aurore"],
            "rmc_scu": 10, "cm_scu": 0, "price_rmc": 100, "price_cm": 0,
            "costs": 0, "status": "En cours", "created_at": "2026-11-30T00:00:00Z",
            "revision": "reviewed"
        });
        let open: SalvageSession = serde_json::from_value(row.clone()).unwrap();
        assert!(open.status == SalvageStatus::InFlight);
        assert_eq!(open.payload()["status"], "En vol");
        assert!(open.payload().get("revision").is_none());
        let mut closed = row;
        closed["status"] = json!("Clôturé");
        closed["seller"] = json!("Aurore");
        let (api, server) =
            crate::backend::tests::fixture(vec![json!({"ok": true, "item": closed})]);
        let saved = SalvageChange::Close {
            id: open.id,
            revision: open.revision.unwrap(),
            seller_id: "pilot-1".into(),
        }
        .send(&api)
        .ok()
        .flatten()
        .unwrap();
        assert!(saved.status == SalvageStatus::Closed);
        let calls = server.join().unwrap();
        assert_eq!(calls[0]["action"], "salvage_close");
        assert_eq!(calls[0]["id"], "sv_test");
        assert_eq!(calls[0]["revision"], "reviewed");
        assert_eq!(calls[0]["sellerId"], "pilot-1");
    }
}
