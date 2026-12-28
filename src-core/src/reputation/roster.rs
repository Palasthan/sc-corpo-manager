use super::field;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashSet};

// Keep only local comparison keys. Never serialize the roster into a sync event.
fn player(value: &str) -> Option<u64> {
    let n = value.parse::<u64>().ok().filter(|n| *n != 0)?;
    Some(n.to_le_bytes().iter().fold(0xcbf29ce484222325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x100000001b3)
    }))
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Roster {
    scanner: Option<u64>,
    owner: Option<u64>,
    ended: Option<String>,
    // Archive order need not match gameplay order. A leave wins ties.
    changes: BTreeSet<(String, bool, u64)>,
}

impl Roster {
    pub fn identify(&mut self, line: &str) {
        self.scanner = self
            .scanner
            .or_else(|| field(line, "PlayerId[").and_then(player));
    }

    pub fn share(&mut self, line: &str) {
        self.owner = self
            .owner
            .or_else(|| field(line, "ownerId[").and_then(player));
    }

    pub fn observe(&mut self, line: &str) {
        let Some((at, _)) = line.strip_prefix('<').and_then(|s| s.split_once('>')) else {
            return;
        };
        if at.len() != 24 || !at.ends_with('Z') {
            return;
        }
        if line.contains("<MissionEnded>") {
            if self.ended.as_deref().is_none_or(|t| at < t) {
                self.ended = Some(at.to_owned());
            }
        } else if let Some(id) = line
            .split_once("player_id ")
            .and_then(|(_, tail)| tail.split_whitespace().next())
            .and_then(player)
        {
            self.changes
                .insert((at.to_owned(), line.contains("<PlayerLeft>"), id));
        }
    }

    pub fn count(&self, at: &str, shared: bool) -> Option<u32> {
        let scanner = self.scanner?;
        let mut active = HashSet::new();
        if shared {
            active.insert(self.owner?);
        }
        let cutoff = self.ended.as_deref().unwrap_or(at);
        for (time, left, id) in &self.changes {
            if time.as_str() > cutoff {
                break;
            }
            if *left {
                active.remove(id);
            } else {
                active.insert(*id);
            }
        }
        active.insert(scanner);
        u32::try_from(active.len()).ok()
    }
}
