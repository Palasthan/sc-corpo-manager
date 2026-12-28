//! Compare a contract's standing range with the corporation's estimated ranks.
use super::{Labels, Member, Profile, Rank, Score, position};
use crate::blueprint_wiki::{Conditions, Requirement, Standing};
use std::collections::HashMap;
#[cfg(test)]
mod tests;

#[derive(Default)]
pub(crate) struct Assessment {
    pub organization: String,
    pub requirement: String,
    pub eligible: Vec<Candidate>,
    pub outside: usize,
    pub unknown: usize,
}

pub(crate) struct Candidate {
    pub name: String,
    pub rank: String,
}

pub(crate) struct Directory<'a> {
    members: &'a [Member],
    profiles: HashMap<&'a str, &'a Profile>,
    labels: &'a Labels,
}

fn matches(rank: &Rank, standing: &Standing) -> bool {
    rank.min_reputation == standing.points && rank.name.eq_ignore_ascii_case(&standing.name)
}

// A wiki maximum names the last permitted *rank*, not a ceiling on REP.
// A member stays eligible until the next rank starts.
fn qualifies(
    score: &Score,
    rank: &Rank,
    min: Option<&Standing>,
    max: Option<&Standing>,
) -> Option<bool> {
    if max.is_some_and(|upper| rank.min_reputation > upper.points) {
        return Some(false);
    }
    let below = min.is_some_and(|lower| rank.min_reputation < lower.points);
    if score.minimum
        && (below
            || max.is_some_and(|upper| {
                score
                    .ranks
                    .last()
                    .is_some_and(|r| r.min_reputation > upper.points)
            }))
    {
        return None;
    }
    Some(!below)
}

impl<'a> Directory<'a> {
    pub fn new(members: &'a [Member], profiles: &'a [Profile], labels: &'a Labels) -> Self {
        Self {
            members,
            profiles: profiles.iter().map(|p| (p.member_id.as_str(), p)).collect(),
            labels,
        }
    }

    pub fn assess(&self, conditions: &Conditions) -> Assessment {
        let name = conditions.faction.as_deref().unwrap_or_default();
        let mut result = Assessment {
            organization: self.labels.display(name, "").to_owned(),
            ..Default::default()
        };
        let Requirement::Ranked { min, max } = &conditions.reputation else {
            result.requirement = match conditions.reputation {
                Requirement::Unspecified => "Aucun rang indiqué par le Wiki",
                _ => "Prérequis de réputation indisponibles",
            }
            .into();
            return result;
        };
        let (min, max) = (min.as_ref(), max.as_ref());
        // SCMDB can replace the Wiki UUID. Only bridge by an unambiguous original
        // organization name. The mission's reward_scope describes its activity.
        let id = conditions.faction_id.map(|uuid| uuid.to_string());
        let scores = || {
            self.members
                .iter()
                .filter_map(|m| self.profiles.get(m.id.as_str()))
                .flat_map(|p| p.scores.iter())
        };
        let exact = id
            .as_deref()
            .filter(|id| scores().any(|s| s.organization == *id));
        let organization = exact.or_else(|| {
            let mut ids = scores()
                .filter(|s| !name.is_empty() && s.name.eq_ignore_ascii_case(name))
                .map(|s| s.organization.as_str());
            let first = ids.next()?;
            ids.all(|id| id == first).then_some(first)
        });
        let fits = |s: &Score| {
            Some(s.organization.as_str()) == organization
                && conditions
                    .reputation_scope
                    .as_ref()
                    .is_none_or(|scope| scope == &s.scope)
                && min
                    .into_iter()
                    .chain(max)
                    .all(|bound| s.ranks.iter().any(|r| matches(r, bound)))
        };
        let mut candidates = scores().filter(|s| fits(s));
        let reference = candidates
            .next()
            .filter(|first| candidates.all(|s| s.scope == first.scope));
        if let Some(score) = reference {
            result.organization = self
                .labels
                .localized(&score.name, "", score.name_key.as_deref())
                .to_owned();
        }
        let label = |standing: &Standing| {
            let Some(score) = reference else {
                return standing.name.clone();
            };
            let key = score
                .ranks
                .iter()
                .find(|r| matches(r, standing))
                .and_then(|r| r.name_key.as_deref());
            self.labels
                .localized(&standing.name, &score.scope, key)
                .to_owned()
        };
        result.requirement = match min {
            Some(rank) => format!("Rang minimum · {}", label(rank)),
            None => "Aucun rang minimum indiqué".into(),
        };
        for member in self.members {
            let score = reference.and_then(|expected| {
                let profile = self.profiles.get(member.id.as_str())?;
                profile
                    .scores
                    .iter()
                    .find(|s| s.scope == expected.scope && fits(s))
            });
            match score.and_then(|score| {
                let rank = position(score.points?, &score.ranks).0?;
                Some((qualifies(score, rank, min, max)?, score, rank))
            }) {
                Some((true, score, rank)) => {
                    let name = if member.display_name.is_empty() {
                        &member.handle
                    } else {
                        &member.display_name
                    };
                    let title =
                        self.labels
                            .localized(&rank.name, &score.scope, rank.name_key.as_deref());
                    result.eligible.push(Candidate {
                        name: name.clone(),
                        rank: if score.minimum {
                            format!("≥ {title}")
                        } else {
                            title.to_owned()
                        },
                    });
                }
                Some((false, _, _)) => result.outside += 1,
                None => result.unknown += 1,
            }
        }
        result
            .eligible
            .sort_by_cached_key(|member| member.name.to_lowercase());
        result
    }
}
