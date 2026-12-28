use super::*;
use serde_json::{Value, json};
use uuid::Uuid;

fn score(points: Option<i64>) -> Value {
    json!({
        "name":"Shubin Interstellar", "organization":"scmdb-id", "scope":"FactionReputation",
        "guild":false, "points":points, "minimum":false, "uncertain":true, "at":"2026-01-03T00:00:00.000Z",
        "ranks":[
            {"name":"Applicant","min_reputation":0},
            {"name":"Contractor","min_reputation":750},
            {"name":"Sr. Contractor","min_reputation":1650},
            {"name":"Veteran Contractor","min_reputation":4800}
        ]
    })
}

fn conditions() -> Conditions {
    Conditions {
        faction: Some("Shubin Interstellar".into()),
        faction_id: Some(Uuid::nil()),
        reputation_scope: None,
        reputation: Requirement::Ranked {
            min: Some(Standing {
                name: "Contractor".into(),
                points: 750,
            }),
            max: Some(Standing {
                name: "Sr. Contractor".into(),
                points: 1650,
            }),
        },
        prerequisites: true,
        once: false,
        illegal: false,
        unshareable: false,
        unreleased: false,
    }
}

fn assess(rows: &[(&str, Vec<Value>)], conditions: &Conditions) -> Assessment {
    let members: Vec<Member> = rows
        .iter()
        .map(|(name, _)| {
            serde_json::from_value(json!({
                "id":name,"handle":name,"display_name":name
            }))
            .unwrap()
        })
        .collect();
    let profiles: Vec<Profile> = rows
        .iter()
        .rev()
        .filter(|(_, scores)| !scores.is_empty())
        .map(|(name, scores)| {
            serde_json::from_value(json!({"member_id":name,"scores":scores})).unwrap()
        })
        .collect();
    Directory::new(&members, &profiles, &Labels::default()).assess(conditions)
}

#[test]
fn respects_both_inclusive_ranks_and_never_treats_an_absent_profile_as_zero() {
    let result = assess(
        &[
            ("Lin", vec![score(Some(4799))]),
            ("Ada", vec![score(Some(750))]),
            ("Below", vec![score(Some(749))]),
            ("Above", vec![score(Some(4800))]),
            ("Missing", vec![]),
            ("Unknown", vec![score(None)]),
        ],
        &conditions(),
    );
    assert_eq!(
        result
            .eligible
            .iter()
            .map(|m| (m.name.as_str(), m.rank.as_str()))
            .collect::<Vec<_>>(),
        [("Ada", "Contractor"), ("Lin", "Sr. Contractor")]
    );
    assert_eq!((result.outside, result.unknown), (2, 2));
    assert_eq!(result.requirement, "Rang minimum · Contractor");
    let mut entry = conditions();
    let applicant = Standing {
        name: "Applicant".into(),
        points: 0,
    };
    entry.reputation = Requirement::Ranked {
        min: Some(applicant.clone()),
        max: Some(applicant),
    };
    let result = assess(
        &[
            ("Ada", vec![score(Some(0))]),
            ("Lin", vec![score(Some(750))]),
            ("No profile", vec![]),
        ],
        &entry,
    );
    assert_eq!(
        (result.eligible.len(), result.outside, result.unknown),
        (1, 1, 1)
    );
}

#[test]
fn a_known_minimum_only_proves_access_if_no_upper_bound_can_exclude_it() {
    let mut floor = score(Some(750));
    floor["minimum"] = json!(true);
    let rows = [("Ada", vec![floor])];
    let mut contract = conditions();
    assert_eq!(assess(&rows, &contract).unknown, 1);
    if let Requirement::Ranked { max, .. } = &mut contract.reputation {
        *max = None;
    }
    let result = assess(&rows, &contract);
    assert_eq!(result.eligible[0].rank, "≥ Contractor");
}

#[test]
fn does_not_use_another_faction_another_ladder_or_an_ambiguous_minimum() {
    let mut wrong = score(Some(1000));
    wrong["name"] = json!("Another corporation");
    wrong["organization"] = json!("other");
    let mut hauling = score(Some(2000));
    hauling["scope"] = json!("Hauling");
    hauling["ranks"] = json!([{"name":"Member","min_reputation":950}]);
    let mut floor = score(Some(1000));
    floor["minimum"] = json!(true);
    let result = assess(
        &[
            ("Ada", vec![hauling.clone(), score(Some(1000))]),
            ("Lin", vec![wrong]),
            ("No standing", vec![hauling]),
            ("Uncertain upper bound", vec![floor]),
        ],
        &conditions(),
    );
    assert_eq!(result.eligible.len(), 1);
    assert_eq!(result.eligible[0].name, "Ada");
    assert_eq!(result.unknown, 3);

    let mut duplicate = score(Some(800));
    duplicate["organization"] = json!("unrelated");
    let cases = [("Lin", vec![score(Some(800)), duplicate])];
    assert!(assess(&cases, &conditions()).eligible.is_empty());
    let mut ambiguous = score(Some(800));
    ambiguous["scope"] = json!("Guild");
    let cases = [("Lin", vec![score(Some(800)), ambiguous])];
    assert_eq!(assess(&cases, &conditions()).unknown, 1);
    let mut scoped = conditions();
    scoped.reputation_scope = Some("FactionReputation".into());
    assert_eq!(assess(&cases, &scoped).eligible.len(), 1);
    let mut exact = score(Some(800));
    exact["organization"] = json!(Uuid::nil());
    assert_eq!(
        assess(&[("Lin", vec![score(Some(9000)), exact])], &conditions())
            .eligible
            .len(),
        1
    );
}
