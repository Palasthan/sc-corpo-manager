use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    backend::{ApiError, Authenticated, Member},
    corporation::{french_collator, parse_time},
    expense_queue::PendingEntry,
    wiki,
};

#[derive(Clone, Deserialize, Serialize)]
pub struct RefineryJob {
    pub id: String,
    pub ore_uuid: String,
    pub ore_name: String,
    pub refined_name: String,
    pub scu: f64,
    pub deposited_at: String,
    pub min_per_scu: f64,
    pub yield_pct: f64,
    #[serde(default)]
    pub location: String,
    pub status: RefineryStatus,
    #[serde(default)]
    pub owner: Option<String>,
    #[serde(default)]
    pub owner_id: Option<String>,
    pub created_at: String,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum RefineryStatus {
    Running,
    Done,
}

impl PendingEntry for RefineryJob {
    const DIRECTORY: &'static str = "pending-refinery";
    const ID_PREFIX: &'static str = "ref_";

    fn id(&self) -> &str {
        &self.id
    }
}

impl RefineryJob {
    pub fn confirmed_in(&self, jobs: &[Self], member_id: &str) -> bool {
        jobs.iter()
            .any(|job| job.id == self.id && job.owner_id.as_deref() == Some(member_id))
    }

    pub fn can_manage(&self, actor: &Member) -> bool {
        actor.role.can_moderate() || self.owner_id.as_deref() == Some(&actor.id)
    }

    pub fn deposit(&self) -> Option<Timestamp> {
        parse_time(&self.deposited_at)
    }

    pub fn end(&self) -> Option<Timestamp> {
        let duration_ms = (self.scu * self.min_per_scu * 60_000.0).trunc();
        if !duration_ms.is_finite() || duration_ms < 0.0 || duration_ms >= i64::MAX as f64 {
            return None;
        }
        self.deposit()?
            .checked_add(SignedDuration::from_millis(duration_ms as i64))
            .ok()
    }

    pub fn output(&self) -> f64 {
        (self.scu * self.yield_pct).round() / 100.0
    }
}

pub enum RefineryChange {
    Create(RefineryJob),
    Status(String, RefineryStatus),
    Delete(String),
}

impl RefineryChange {
    pub fn id(&self) -> &str {
        match self {
            Self::Create(job) => &job.id,
            Self::Status(id, _) | Self::Delete(id) => id,
        }
    }

    pub fn send(self, api: &Authenticated) -> Result<Option<RefineryJob>, ApiError> {
        match self {
            Self::Create(job) => {
                let mut payload = json!(job);
                payload.as_object_mut().expect("job object").remove("id");
                let saved = api.create_refinery(&job.id, payload)?;
                Ok(Some(if saved.id == job.id { saved } else { job }))
            }
            Self::Status(id, status) => api.update_refinery_status(&id, status),
            Self::Delete(id) => {
                api.delete_refinery(&id)?;
                Ok(None)
            }
        }
    }
}

#[derive(Deserialize)]
struct Catalogue {
    data: Vec<Commodity>,
}

#[derive(Deserialize)]
struct Material {
    name: String,
    uuid: String,
}

#[derive(Deserialize)]
struct Commodity {
    uuid: String,
    name: String,
    tier: Option<String>,
    refined_version: Option<Material>,
}

pub struct Refinable {
    pub id: String,
    pub ore: String,
    pub refined: String,
    pub refined_id: String,
    pub tier: String,
}

pub fn refinables() -> Result<Vec<Refinable>, String> {
    let mut url = wiki::api_url("/api/commodities");
    url.query_pairs_mut()
        .append_pair("filter[kind]", "mineable")
        .append_pair("page[size]", "100");
    let catalogue: Catalogue = wiki::get(&wiki::wiki_client()?, url)?;
    let mut rows: Vec<_> = catalogue
        .data
        .into_iter()
        .filter_map(|ore| {
            let refined = ore.refined_version?;
            Some(Refinable {
                id: ore.uuid,
                ore: material_name(&ore.name),
                refined: material_name(&refined.name),
                refined_id: refined.uuid,
                tier: ore.tier.unwrap_or_else(|| "—".into()),
            })
        })
        .collect();
    let collator = french_collator();
    rows.sort_by(|a, b| collator.compare(&a.ore, &b.ore));
    Ok(rows)
}

pub fn material_name(name: &str) -> String {
    if name == "Raw Ore" {
        return "Minerai brut".into();
    }
    let suffixes = name
        .replace("(Ore)", "(Minerai)")
        .replace("(Raw)", "(Brut)")
        .replace("(Refined)", "(Raffiné)");
    let prefix_end = suffixes.find([' ', '(']).unwrap_or(suffixes.len());
    let (prefix, suffix) = suffixes.split_at(prefix_end);
    let prefix = match prefix {
        "Gold" => "Or",
        "Silver" => "Argent",
        "Copper" => "Cuivre",
        "Iron" => "Fer",
        "Titanium" => "Titane",
        "Aluminum" => "Aluminium",
        "Tungsten" => "Tungstène",
        "Tin" => "Étain",
        "Lead" => "Plomb",
        "Corundum" => "Corindon",
        "Beryllium" => "Béryllium",
        "Boron" => "Bore",
        raw if raw.eq_ignore_ascii_case("Raw") && suffix.starts_with(' ') => "Brut",
        _ => prefix,
    };
    format!("{prefix}{suffix}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::tests::{MockResponse, fixture};

    fn deposit_record() -> serde_json::Value {
        json!({
            "id": "ref_gold", "ore_uuid": "gold", "ore_name": "Gold (Ore)", "refined_name": "Gold",
            "scu": 12.5, "deposited_at": "2026-11-30T10:00:00Z", "min_per_scu": 5.0,
            "yield_pct": 80.0, "location": "ARC-L1", "status": "running",
            "created_at": "2026-11-30T10:00:00Z"
        })
    }

    #[test]
    fn refinery_moderation_does_not_confirm_a_draft_with_another_owner() {
        let draft: RefineryJob = serde_json::from_value(deposit_record()).unwrap();
        let mut job = draft.clone();
        let mut actor: Member = serde_json::from_value(json!({
            "id": "pilot", "handle": "Ada", "display_name": "Ada"
        }))
        .unwrap();
        assert!(!job.can_manage(&actor));
        job.owner_id = Some("other".into());
        assert!(!job.can_manage(&actor));
        actor.role = crate::backend::MemberRole::Moderator;
        assert!(job.can_manage(&actor));
        assert!(!draft.confirmed_in(std::slice::from_ref(&job), &actor.id));
        actor.role = crate::backend::MemberRole::Member;
        job.owner_id = Some(actor.id.clone());
        assert!(job.can_manage(&actor));
        assert!(draft.confirmed_in(&[job], &actor.id));
    }

    #[test]
    fn refinery_keeps_the_original_deposit_and_retries_creation_with_the_same_id() {
        let record = deposit_record();
        let job: RefineryJob = serde_json::from_value(record.clone()).unwrap();
        assert_eq!(job.end().unwrap().to_string(), "2026-11-30T11:02:30Z");
        assert_eq!(job.output(), 10.0);
        assert_eq!(material_name(&job.ore_name), "Or (Minerai)");
        let mut done = record.clone();
        done["status"] = json!("done");
        let (api, server) = fixture(vec![
            MockResponse::status(201, record.clone()),
            MockResponse::ok(record),
            MockResponse::ok(done),
            MockResponse::empty(204),
        ]);
        for _ in 0..2 {
            assert!(RefineryChange::Create(job.clone()).send(&api).is_ok());
        }
        let status = RefineryChange::Status(job.id.clone(), RefineryStatus::Done)
            .send(&api)
            .ok()
            .flatten()
            .unwrap();
        assert!(status.status == RefineryStatus::Done);
        assert!(RefineryChange::Delete(job.id).send(&api).is_ok());
        let requests = server.join().unwrap();
        assert_eq!(requests[0], requests[1]);
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[0].path, "/v1/refinery");
        assert_eq!(requests[2].method, "PATCH");
        assert_eq!(requests[2].path, "/v1/refinery/ref_gold/status");
        assert_eq!(requests[2].body["status"], "done");
        assert_eq!(requests[3].method, "DELETE");
        assert_eq!(requests[3].path, "/v1/refinery/ref_gold");
    }

    #[test]
    #[ignore = "requires access to the public Star Citizen Wiki"]
    fn live_refinery_catalogue_contains_a_refining_recipe() {
        let catalog = refinables().expect("live refinery catalogue");
        assert!(
            catalog
                .iter()
                .any(|ore| !ore.id.is_empty() && ore.ore != ore.refined)
        );
    }
}
