use super::{Ingredient, Uuid, recipe_name_matches};
use crate::stock_data::{StockLot, StockUnit, format_quantity};

pub(super) struct Plan {
    pub values: Vec<u16>,
    pub lines: Vec<String>,
    pub issues: Vec<String>,
}

impl Plan {
    pub fn new(
        materials: &[Ingredient],
        selected: &[bool],
        values: Vec<u16>,
        lots: &[StockLot],
    ) -> Self {
        let mut plan = Self {
            values,
            lines: vec![],
            issues: vec![],
        };
        let mut available: Vec<_> = lots
            .iter()
            .map(|lot| {
                let quality = lot.quality.filter(|q| (0.0..=1000.).contains(q));
                (lot, quality, lot.volume_milli())
            })
            .collect();
        available.sort_by(|a, b| b.1.unwrap_or(-1.).total_cmp(&a.1.unwrap_or(-1.)));
        let mut groups: Vec<(&Ingredient, Vec<usize>, i128)> = vec![];
        for (i, item) in materials.iter().enumerate() {
            if !selected.get(i).copied().unwrap_or(true) {
                continue;
            }
            let amount = item
                .quantity_scu
                .filter(|v| *v > 0.)
                .map(|v| (v * 1000. - 1e-9).ceil() as i128)
                .or_else(|| item.quantity.map(|q| q.ceil() as i128))
                .unwrap_or_default();
            if amount <= 0 {
                let issue = format!("{} · Quantité requise inconnue", item.name);
                plan.lines.push(issue.clone());
                plan.issues.push(issue);
                continue;
            }
            if let Some((_, indices, total)) = groups
                .iter_mut()
                .find(|(other, _, _)| same_material(item, other.source_id, &other.name))
            {
                indices.push(i);
                *total += amount;
            } else {
                groups.push((item, vec![i], amount));
            }
        }
        for (item, indices, total) in groups {
            let mut remaining = total;
            let mut ungraded = 0;
            let mut weighted = 0.;
            let mut lines = vec![];
            for (lot, quality, left) in &mut available {
                if *left <= 0
                    || !same_material(item, Uuid::parse_str(&lot.commodity_uuid).ok(), &lot.name)
                {
                    continue;
                }
                let Some(quality) = quality else {
                    ungraded += *left;
                    continue;
                };
                let take = remaining.min(*left);
                remaining -= take;
                *left -= take;
                weighted += take as f64 * *quality;
                let qty = match lot.unit.unwrap_or_default() {
                    StockUnit::Pieces => format!("{take} u"),
                    StockUnit::Scu => format!("{} SCU", format_quantity(take)),
                };
                let location = if lot.location.trim().is_empty() {
                    "Lieu inconnu"
                } else {
                    &lot.location
                };
                lines.push(format!("{qty} · Q {quality} · {} · {location}", lot.owner));
                if remaining == 0 {
                    break;
                }
            }
            let status = if remaining == 0 {
                let average = (weighted / total as f64).round() as u16;
                for i in indices {
                    plan.values[i] = average;
                }
                format!("Q {average}")
            } else {
                let issue = if ungraded >= remaining {
                    format!(
                        "Qualité à renseigner pour {} SCU",
                        format_quantity(remaining)
                    )
                } else {
                    format!(
                        "Manque {} SCU de qualité connue",
                        format_quantity(remaining)
                    )
                };
                plan.issues.push(format!("{} · {issue}", item.name));
                issue
            };
            plan.lines.push(format!(
                "{} · {} SCU · {status}",
                item.name,
                format_quantity(total)
            ));
            plan.lines.extend(lines);
        }
        plan
    }
}

fn same_material(item: &Ingredient, id: Option<Uuid>, name: &str) -> bool {
    // The Wiki link can point to the raw ore. Crafting uses the recipe input UUID.
    // Gems can have different item and stock UUIDs, so also accept the full name.
    (id.is_some() && item.source_id == id) || recipe_name_matches(&item.name, name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn beryl(scu: f64) -> Ingredient {
        Ingredient {
            name: "Beryl".into(),
            quantity_scu: Some(scu),
            ..Default::default()
        }
    }
    fn lot(owner: &str, qty: f64, quality: Option<f64>, unit: &str) -> StockLot {
        serde_json::from_value(json!({"id":owner,"commodity_uuid":"legacy","owner":owner,"location":"Loreville","name":"BERYL","qty":qty,"quality":quality,"unit":unit})).unwrap()
    }

    #[test]
    fn geist_asd_helmet_uses_refined_materials_not_mining_links() {
        let mut ingredients = vec![];
        let mut stock = vec![];
        for (name, amount, quality, resource, ore, suffix) in [
            (
                "Taranite",
                0.02,
                740.,
                "06cafea0-49fe-4dce-b0f0-dc583316c66d",
                "b6175879-fc61-4600-b4a9-1e15f2c2ddd5",
                "Raw",
            ),
            (
                "Aslarite",
                0.01,
                830.,
                "fde0cd65-8827-4b23-804d-cc8845dfa7ac",
                "f0c1f30b-001c-4a80-ac20-27df27183056",
                "Raw",
            ),
            (
                "Stileron",
                0.02,
                620.,
                "8cd317a3-df9b-4315-8ac3-0f1fca42dfd4",
                "32bafbd4-c52a-476d-b31c-97c4b3102471",
                "Ore",
            ),
        ] {
            ingredients.push(Ingredient::from_wiki(&json!({
                "kind": "resource", "name": name, "quantity_scu": amount,
                "resource_type_uuid": resource,
                "link": format!("https://api.star-citizen.wiki/api/commodities/{ore}")
            })));
            let mut refined = lot("A", amount, Some(quality), "scu");
            refined.name = name.into();
            refined.commodity_uuid = resource.into();
            stock.push(refined);
            let mut raw = lot("B", 1., Some(1000.), "scu");
            raw.name = format!("{name} ({suffix})");
            raw.commodity_uuid = ore.into();
            stock.push(raw);
        }
        let refined: Vec<_> = stock
            .iter()
            .filter(|lot| lot.owner == "A")
            .cloned()
            .collect();
        let refined_only = Plan::new(&ingredients, &[], vec![500; 3], &refined);
        assert!(refined_only.issues.is_empty());
        assert_eq!(refined_only.values, [740, 830, 620]);
        let plan = Plan::new(&ingredients, &[], vec![500; 3], &stock);
        assert_eq!(plan.values, [740, 830, 620]);
        assert!(plan.issues.is_empty());
        stock.retain(|lot| lot.owner == "B");
        let raw_only = Plan::new(&ingredients, &[], vec![500; 3], &stock);
        assert_eq!(raw_only.issues.len(), 3);
        assert_eq!(raw_only.values, [500; 3]);
    }

    #[test]
    fn best_blends_only_required_amount_across_repeated_slots() {
        let plan = Plan::new(
            &[beryl(0.1), beryl(0.3), beryl(1.)],
            &[true, true, false],
            vec![500, 500, 700],
            &[
                lot("A", 1., Some(600.), "scu"),
                lot("B", 100., Some(900.), "u"),
                lot("C", 1., Some(400.), "scu"),
            ],
        );
        assert_eq!(plan.values, [675, 675, 700]);
        assert!(plan.issues.is_empty());
        assert_eq!(
            plan.lines,
            [
                "Beryl · 0,4 SCU · Q 675",
                "100 u · Q 900 · B · Loreville",
                "0,3 SCU · Q 600 · A · Loreville"
            ]
        );
    }

    #[test]
    fn insufficient_known_stock_keeps_slider_and_reports_missing_volume() {
        let plan = Plan::new(
            &[beryl(0.4)],
            &[],
            vec![521],
            &[lot("A", 0.3, Some(990.), "scu"), lot("B", 1., None, "scu")],
        );
        assert_eq!(plan.values, [521]);
        assert_eq!(plan.issues, ["Beryl · Qualité à renseigner pour 0,1 SCU"]);
        assert!(plan.lines[0].contains("Qualité à renseigner"));
    }

    #[test]
    fn shortage_names_the_missing_material() {
        let plan = Plan::new(
            &[beryl(0.4)],
            &[],
            vec![521],
            &[lot("A", 0.3, Some(990.), "scu")],
        );
        assert_eq!(plan.issues, ["Beryl · Manque 0,1 SCU de qualité connue"]);
        assert_eq!(plan.values, [521]);
    }

    #[test]
    fn source_id_matches_even_when_display_name_differs() {
        let mut item = beryl(0.);
        item.quantity = Some(5.);
        item.source_id = Some(Uuid::nil());
        item.name = "Alias".into();
        let mut stock = lot("A", 5., Some(710.8), "u");
        stock.commodity_uuid = Uuid::nil().to_string();
        let plan = Plan::new(&[item], &[], vec![500], &[stock]);
        assert_eq!(plan.values, [711]);
        assert!(plan.issues.is_empty());
    }
}
