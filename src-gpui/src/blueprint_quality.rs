use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;

#[derive(Default)]
pub(super) struct QualityData {
    pub slots: Vec<Slot>,
    pub groups: Vec<Group>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct Slot {
    pub name: String,
    pub input: Value,
    #[serde(skip)]
    pub modifiers: Vec<Modifier>,
    initial_quality: Option<u16>,
    pub is_selected: Option<bool>,
}

impl Slot {
    pub fn baseline(&self) -> u16 {
        self.initial_quality.unwrap_or(500).min(1000)
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct Group {
    pub display_name: String,
    pub required_count: usize,
    pub aspect_indexes: Vec<usize>,
    pub is_choice_group: bool,
}

impl QualityData {
    pub fn from_wiki(value: &Value, tiers: &Value) -> Self {
        let mut requirements = BTreeMap::new();
        index_requirements(&tiers[0]["requirements"], &mut requirements);
        let slots = array(&value["aspects"])
            .map(|row| {
                let mut slot: Slot = serde_json::from_value(row.clone()).unwrap_or_default();
                slot.modifiers = array(&row["modifiers"])
                    .filter_map(|modifier| {
                        let mut parsed: Modifier = serde_json::from_value(modifier.clone()).ok()?;
                        if parsed.is_additive()
                            && !parsed
                                .value_segments
                                .iter()
                                .flatten()
                                .any(Segment::has_additive)
                            && let Some(Some(group)) =
                                row["key"].as_str().and_then(|key| requirements.get(key))
                            && let Some(source) = array(&group["modifiers"]).find(|entry| {
                                entry["key"].as_str() == Some(parsed.key())
                                    && entry["value_range_type"] == "linear_integer_additive"
                            })
                        {
                            // The Wiki's aspect projection can omit additive endpoints present in the tier.
                            parsed.value_segments =
                                serde_json::from_value(source["value_segments"].clone()).ok();
                        }
                        (!parsed.is_placeholder()).then_some(parsed)
                    })
                    .collect();
                slot
            })
            .collect();
        let groups = array(&value["aspect_groups"])
            .filter_map(|row| serde_json::from_value(row.clone()).ok())
            .collect();
        Self { slots, groups }
    }

    pub fn choice_groups(&self) -> impl Iterator<Item = &Group> {
        self.groups.iter().filter(|group| {
            group.is_choice_group
                && group.required_count > 0
                && group.required_count < group.aspect_indexes.len()
                && group
                    .aspect_indexes
                    .iter()
                    .all(|&index| index < self.slots.len())
        })
    }

    pub fn initial_selection(&self) -> Vec<bool> {
        let mut selected = vec![true; self.slots.len()];
        for group in self.choice_groups() {
            let count = group
                .aspect_indexes
                .iter()
                .filter(|&&index| self.slots[index].is_selected == Some(true))
                .count();
            for (position, &index) in group.aspect_indexes.iter().enumerate() {
                selected[index] = if count == group.required_count {
                    self.slots[index].is_selected == Some(true)
                } else {
                    position < group.required_count
                };
            }
        }
        selected
    }

    pub fn summary<'a>(
        &'a self,
        qualities: &[u16],
        selected: &[bool],
    ) -> impl Iterator<Item = (&'a Modifier, Option<Effect>)> {
        let mut stats = BTreeMap::new();
        for ((slot, &quality), &include) in self.slots.iter().zip(qualities).zip(selected) {
            if !include {
                continue;
            }
            for modifier in &slot.modifiers {
                let effect = modifier.effect(slot.baseline(), quality);
                stats
                    .entry(modifier.key())
                    .and_modify(|(_, total): &mut (&Modifier, Option<Effect>)| {
                        *total = total
                            .zip(effect)
                            .and_then(|(total, part)| total.combine(part));
                    })
                    .or_insert((modifier, effect));
            }
        }
        stats.into_values()
    }
}

fn index_requirements<'a>(node: &'a Value, groups: &mut BTreeMap<&'a str, Option<&'a Value>>) {
    if let Some(key) = node["key"].as_str()
        && node["modifiers"]
            .as_array()
            .is_some_and(|modifiers| !modifiers.is_empty())
    {
        groups
            .entry(key)
            .and_modify(|group| *group = None)
            .or_insert(Some(node));
    }
    for child in array(&node["children"]) {
        index_requirements(child, groups);
    }
}

fn array(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct Modifier {
    pub label: String,
    property_key: String,
    better_when: String,
    value_range_type: Option<String>,
    quality_range: Option<QualityRange>,
    modifier_range: Option<ModifierRange>,
    value_segments: Option<Vec<Segment>>,
}

#[derive(Deserialize)]
struct QualityRange {
    min: Option<u16>,
    max: Option<u16>,
}

#[derive(Deserialize)]
struct ModifierRange {
    at_min_quality: Option<f64>,
    at_max_quality: Option<f64>,
}

#[derive(Deserialize)]
struct Segment {
    quality_min: u16,
    quality_max: u16,
    modifier_at_start: Option<f64>,
    modifier_at_end: Option<f64>,
    additive_at_start: Option<f64>,
    additive_at_end: Option<f64>,
}

impl Segment {
    fn has_additive(&self) -> bool {
        self.additive_at_start.is_some() && self.additive_at_end.is_some()
    }
}

#[derive(Clone, Copy)]
pub(super) struct Effect {
    pub baseline: f64,
    pub current: f64,
    pub additive: bool,
}

impl Effect {
    pub fn apply(self, base: f64) -> (f64, f64) {
        if self.additive {
            (base + self.baseline, base + self.current)
        } else {
            (base * self.baseline, base * self.current)
        }
    }

    pub fn percent(self) -> Option<f64> {
        if self.additive {
            return None;
        }
        let percent = (self.current / self.baseline - 1.) * 100.;
        percent.is_finite().then_some(percent)
    }

    fn combine(self, other: Self) -> Option<Self> {
        if self.additive != other.additive {
            return None;
        }
        let merge: fn(f64, f64) -> f64 = if self.additive {
            |a, b| a + b
        } else {
            |a, b| a * b
        };
        Some(Self {
            baseline: merge(self.baseline, other.baseline),
            current: merge(self.current, other.current),
            additive: self.additive,
        })
    }
}

impl Modifier {
    fn is_placeholder(&self) -> bool {
        self.value_range_type.is_none()
            && self.value_segments.as_ref().is_none_or(Vec::is_empty)
            && self.modifier_range.as_ref().is_none_or(|range| {
                range.at_min_quality.is_none() && range.at_max_quality.is_none()
            })
    }

    pub fn key(&self) -> &str {
        if self.property_key.is_empty() {
            &self.label
        } else {
            &self.property_key
        }
    }

    pub fn effect(&self, baseline: u16, current: u16) -> Option<Effect> {
        Some(Effect {
            baseline: self.curve_value(baseline)?,
            current: self.curve_value(current)?,
            additive: self.is_additive(),
        })
    }

    fn is_additive(&self) -> bool {
        self.value_range_type.as_deref() == Some("linear_integer_additive")
    }

    fn curve_value(&self, quality: u16) -> Option<f64> {
        let additive = self.is_additive();
        if !additive
            && self
                .value_range_type
                .as_deref()
                .is_some_and(|kind| kind != "linear")
        {
            return None;
        }
        let value = if let Some(segments) = self
            .value_segments
            .as_ref()
            .filter(|segments| !segments.is_empty())
        {
            let segment = segments
                .iter()
                .filter(|segment| segment.quality_min <= segment.quality_max);
            let chosen = segment
                .clone()
                .filter(|segment| segment.quality_min <= quality)
                .max_by_key(|segment| segment.quality_min)
                .or_else(|| segment.min_by_key(|segment| segment.quality_min))?;
            let (start, end) = if additive {
                (chosen.additive_at_start?, chosen.additive_at_end?)
            } else {
                (chosen.modifier_at_start?, chosen.modifier_at_end?)
            };
            interpolate(quality, chosen.quality_min, chosen.quality_max, start, end)?
        } else if additive {
            return None;
        } else {
            let range = self.quality_range.as_ref()?;
            let values = self.modifier_range.as_ref()?;
            interpolate(
                quality,
                range.min?,
                range.max?,
                values.at_min_quality?,
                values.at_max_quality?,
            )?
        };
        if additive {
            value.is_finite().then(|| value.round())
        } else {
            (value.is_finite() && value >= 0.).then_some(value)
        }
    }

    pub fn caption(&self) -> &str {
        match self.key() {
            "health_maxhealth" => "Intégrité",
            "quantum_speed" => "Vitesse quantique",
            "quantum_fuelrequirement" => "Consommation quantique",
            "itemresource_powergeneration" => "Power Pips",
            "armor_damagemitigation" => "Réduction des dégâts",
            "armor_temperaturemax" => "Température maximale",
            "armor_temperaturemin" => "Température minimale",
            _ if self.label.is_empty() => self.key(),
            _ => &self.label,
        }
    }

    pub fn direction(&self) -> &str {
        match self.key() {
            "armor_temperaturemin" => "lower",
            "armor_temperaturemax" | "armor_damagemitigation" | "itemresource_powergeneration" => {
                "higher"
            }
            _ => &self.better_when,
        }
    }

    pub fn base_value(&self, item: &Value) -> Option<(f64, &'static str)> {
        let clothing = &item["clothing"];
        if self.key() == "armor_damagemitigation" {
            let received = clothing["damage_resistance_map"]["physical"]
                .as_f64()
                .or_else(|| clothing["damage_resistance"]["physical"]["multiplier"].as_f64())?;
            return (0. ..=1.)
                .contains(&received)
                .then_some(((1. - received) * 100., "%"));
        }
        let number = |path| item.pointer(path).and_then(Value::as_f64);
        let (value, unit) = match self.key() {
            "health_maxhealth" => (number("/durability/health")?, "PV"),
            "quantum_speed" => (
                number("/quantum_drive/standard_jump/drive_speed")? / 1e6,
                "Mm/s",
            ),
            "quantum_fuelrequirement" => (
                number("/quantum_drive/fuel_consumption_scu_per_gm")?,
                "SCU/Gm",
            ),
            "itemresource_powergeneration" => (
                number("/power_plant/power_segment_generation")
                    .or_else(|| number("/resource_network/generation/power"))?,
                "pips",
            ),
            "itemresource_coolantgeneration" => (
                number("/cooler/coolant_segment_generation")
                    .or_else(|| number("/resource_network/generation/coolant"))?,
                "pips",
            ),
            "armor_temperaturemax" => (
                number("/clothing/temp_resistance_max")
                    .or_else(|| number("/temperature_resistance/max"))?,
                "°C",
            ),
            "armor_temperaturemin" => (
                number("/clothing/temp_resistance_min")
                    .or_else(|| number("/temperature_resistance/min"))?,
                "°C",
            ),
            "shield_maxhealth" => (number("/shield/max_health")?, "PV"),
            "shield_regenrate" => (number("/shield/regen_rate")?, "PV/s"),
            "radar_minaimassistdistance" => {
                (number("/radar/aim_assist/distance_min_assignment")?, "m")
            }
            "radar_maxaimassistdistance" => {
                (number("/radar/aim_assist/distance_max_assignment")?, "m")
            }
            "weapon_damage" if item["type"] == "WeaponMining" => {
                (number("/mining_laser/laser_power/max")?, "")
            }
            "weapon_damage" => (
                number("/personal_weapon/damage_per_shot")
                    .or_else(|| number("/vehicle_weapon/damage_per_shot"))?,
                "par tir",
            ),
            "weapon_firerate" => (
                number("/personal_weapon/rpm").or_else(|| number("/vehicle_weapon/rpm"))?,
                "tr/min",
            ),
            "weapon_tractor_fullstrengthdist" => {
                (number("/tractor_beam/full_strength_distance")?, "m")
            }
            "weapon_tractor_maxdist" => (number("/tractor_beam/max_distance")?, "m"),
            "weapon_tractor_force" => (number("/tractor_beam/max_force")?, "N"),
            "weapon_tractor_maxvolume" => (number("/tractor_beam/max_volume")?, "m³"),
            "weapon_hullscraping_efficiency" => (
                100. * number("/weapon_modifier/salvage/extraction_efficiency")?,
                "%",
            ),
            "weapon_hullscraping_radius" => {
                (number("/weapon_modifier/salvage/radius_multiplier")?, "×")
            }
            "weapon_hullscraping_speed" => (
                number("/weapon_modifier/salvage/salvage_speed_multiplier")?,
                "×",
            ),
            _ => return None,
        };
        value.is_finite().then_some((value, unit))
    }
}

fn interpolate(quality: u16, min: u16, max: u16, start: f64, end: f64) -> Option<f64> {
    let width = max.checked_sub(min)?;
    Some(if width == 0 {
        end
    } else {
        start + (end - start) * f64::from(quality.clamp(min, max) - min) / f64::from(width)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn curve(key: &str, low: f64, high: f64) -> Value {
        json!({
            "property_key": key, "value_range_type": "linear",
            "quality_range": {"min": 0, "max": 500},
            "modifier_range": {"at_min_quality": low, "at_max_quality": 1.0},
            "value_segments": [
                {"quality_min": 0, "quality_max": 500, "modifier_at_start": low, "modifier_at_end": 1.0},
                {"quality_min": 501, "quality_max": 1000, "modifier_at_start": 1.0, "modifier_at_end": high}
            ]
        })
    }

    #[test]
    fn uses_both_halves_of_the_colossus_curves() {
        let data = QualityData::from_wiki(
            &json!({"aspects": [
                {"input": {"name": "Agricium"}, "modifiers": [curve("health_maxhealth", 0.8, 1.2)]},
                {"input": {"name": "Beryl"}, "modifiers": [curve("quantum_fuelrequirement", 1.2, 0.8)]}
            ]}),
            &Value::Null,
        );
        for (index, low, high) in [(0, 0.8, 1.2), (1, 1.2, 0.8)] {
            let modifier = &data.slots[index].modifiers[0];
            assert_eq!(modifier.curve_value(0), Some(low));
            assert_eq!(modifier.curve_value(500), Some(1.));
            assert_eq!(modifier.curve_value(501), Some(1.));
            assert_eq!(modifier.curve_value(1000), Some(high));
        }
        let item = json!({"durability": {"health": 210}});
        let modifier = &data.slots[0].modifiers[0];
        let (base, unit) = modifier.base_value(&item).unwrap();
        assert_eq!(
            (base * modifier.curve_value(1000).unwrap(), unit),
            (252., "PV")
        );
    }

    #[test]
    fn armor_uses_item_stats_and_ignores_duplicate_placeholders() {
        let empty_mitigation = json!({
            "property_key": "armor_damagemitigation", "better_when": "neutral",
            "modifier_range": {"at_min_quality": null, "at_max_quality": null}
        });
        let data = QualityData::from_wiki(
            &json!({"aspects": [
                {"modifiers": [empty_mitigation]},
                {"modifiers": [curve("armor_damagemitigation", 0.9, 1.1)]},
                {"modifiers": [
                    curve("armor_temperaturemax", 0.8, 1.2),
                    curve("armor_temperaturemin", 0.8, 1.2)
                ]},
            {"input": {"name": "Stileron"}, "modifiers": [empty_mitigation]}
            ]}),
            &Value::Null,
        );
        assert!(data.slots[3].modifiers.is_empty());
        for (physical, max, min, expected) in [
            (0.7, 91., -61., [33., 109.2, -73.2]),
            (0.6, 120., -95., [44., 144., -114.]),
        ] {
            let item = json!({"clothing": {
                "damage_resistance_map": {"physical": physical},
                "temp_resistance_max": max, "temp_resistance_min": min
            }});
            let stats: Vec<_> = data.summary(&[0, 1000, 1000, 0], &[true; 4]).collect();
            assert_eq!(stats.len(), 3);
            assert_eq!(stats[2].0.direction(), "lower");
            for ((modifier, effect), expected) in stats.into_iter().zip(expected) {
                let (base, _) = modifier.base_value(&item).unwrap();
                let (baseline, current) = effect.unwrap().apply(base);
                assert!((baseline - base).abs() < 1e-8);
                assert!((current - expected).abs() < 1e-8, "{}", modifier.key());
            }
        }
    }

    #[test]
    fn reads_base_stats_from_the_output_family() {
        for (key, item, expected) in [
            (
                "weapon_damage",
                json!({"personal_weapon": {"damage_per_shot": 18.5}}),
                (18.5, "par tir"),
            ),
            (
                "weapon_damage",
                json!({"vehicle_weapon": {"damage_per_shot": 145.8}}),
                (145.8, "par tir"),
            ),
            (
                "weapon_damage",
                json!({"type": "WeaponMining", "mining_laser": {"laser_power": {"max": 3900}}, "vehicle_weapon": {"damage_per_shot": 0}}),
                (3900., ""),
            ),
            (
                "weapon_firerate",
                json!({"personal_weapon": {"rpm": 600}}),
                (600., "tr/min"),
            ),
            (
                "shield_maxhealth",
                json!({"shield": {"max_health": 194400}}),
                (194400., "PV"),
            ),
            (
                "itemresource_coolantgeneration",
                json!({"cooler": {"coolant_segment_generation": 32}}),
                (32., "pips"),
            ),
            (
                "radar_minaimassistdistance",
                json!({"radar": {"aim_assist": {"distance_min_assignment": 780}}}),
                (780., "m"),
            ),
            (
                "weapon_tractor_force",
                json!({"tractor_beam": {"max_force": 2100000}}),
                (2100000., "N"),
            ),
            (
                "weapon_hullscraping_efficiency",
                json!({"weapon_modifier": {"salvage": {"extraction_efficiency": 0.6}}}),
                (60., "%"),
            ),
        ] {
            let modifier: Modifier = serde_json::from_value(curve(key, 0.9, 1.1)).unwrap();
            assert_eq!(modifier.base_value(&item), Some(expected), "{key}");
        }
    }

    #[test]
    fn multiplies_selected_slots_and_marks_incomplete_effects() {
        let damage = curve("weapon_damage", 0.95, 1.05);
        let data = QualityData::from_wiki(
            &json!({"aspects": [
                {"modifiers": [damage]},
                {"modifiers": [damage], "is_selected": false},
                {"modifiers": [damage, {"property_key": "unknown", "value_range_type": "linear", "modifier_range": {
                    "at_min_quality": null, "at_max_quality": null
                }}], "is_selected": true}
            ], "aspect_groups": [
                {"is_choice_group": true, "required_count": 1, "aspect_indexes": [1, 2]}
            ]}),
            &Value::Null,
        );
        let selected = data.initial_selection();
        assert_eq!(selected, [true, false, true]);
        let summary: BTreeMap<_, _> = data
            .summary(&[1000, 0, 1000], &selected)
            .map(|(modifier, effect)| (modifier.key(), effect.and_then(Effect::percent)))
            .collect();
        assert!((summary["weapon_damage"].unwrap() - 10.25).abs() < 1e-8);
        assert_eq!(summary["unknown"], None);
    }

    #[test]
    fn clamps_to_documented_endpoints_and_does_not_invent_additive_values() {
        let modifier: Modifier = serde_json::from_value(json!({
            "quality_range": {"min": 200, "max": 800},
            "modifier_range": {"at_min_quality": 0.5, "at_max_quality": 1.5}
        }))
        .unwrap();
        assert_eq!(modifier.curve_value(0), Some(0.5));
        assert_eq!(modifier.curve_value(1000), Some(1.5));
        let unsupported: Modifier = serde_json::from_value(json!({
            "value_range_type": "linear_integer_additive",
            "value_segments": [{"quality_min": 0, "quality_max": 1000,
               "modifier_at_start": 1, "modifier_at_end": 1}]
        }))
        .unwrap();
        assert!(unsupported.effect(500, 1000).is_none());
    }

    #[test]
    fn js_400_sums_the_raw_tier_power_pips_of_both_materials() {
        let property = "itemresource_powergeneration";
        let projected = json!({
            "property_key": property, "label": "Power Pips", "better_when": "neutral",
            "value_range_type": "linear_integer_additive",
            "value_segments": [{"quality_min": 0, "quality_max": 249,
                "modifier_at_start": 1, "modifier_at_end": 1}]
        });
        let raw_segments: Vec<_> = [
            (0, 249, -2),
            (250, 499, -1),
            (500, 699, 0),
            (700, 899, 1),
            (900, 1000, 2),
        ]
        .into_iter()
        .map(|(min, max, offset)| {
            json!({
                "quality_min": min, "quality_max": max,
                "additive_at_start": offset, "additive_at_end": offset
            })
        })
        .collect();
        let raw = json!({"key": property, "value_range_type": "linear_integer_additive",
            "modifier_range": [], "value_segments": raw_segments});
        let aspects = json!({"aspects": [
            {"key": "VOLTAGE REGULATOR", "input": {"name": "Beryl"}, "modifiers": [projected]},
            {"key": "STATOR CORES", "input": {"name": "Savrilium"}, "modifiers": [projected]}
        ]});
        let tiers = json!([{"requirements": {"children": [
            {"key": "VOLTAGE REGULATOR", "modifiers": [raw]},
            {"key": "STATOR CORES", "modifiers": [raw]}
        ]}}]);
        let data = QualityData::from_wiki(&aspects, &tiers);
        let item = json!({"power_plant": {"power_segment_generation": 21}});
        for (qualities, expected) in [
            ([0, 0], 17.),
            ([500, 500], 21.),
            ([699, 700], 22.),
            ([899, 900], 24.),
            ([900, 1000], 25.),
        ] {
            let (modifier, effect) = data.summary(&qualities, &[true, true]).next().unwrap();
            let effect = effect.unwrap();
            let (base, unit) = modifier.base_value(&item).unwrap();
            assert_eq!(modifier.direction(), "higher");
            assert_eq!(unit, "pips");
            assert!(effect.additive);
            assert_eq!(
                (base + effect.baseline, base + effect.current),
                (21., expected)
            );
        }
    }
}
