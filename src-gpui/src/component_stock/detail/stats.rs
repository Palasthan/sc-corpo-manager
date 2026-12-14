use serde_json::Value;

pub(super) struct Stat {
    pub label: &'static str,
    pub value: String,
}

pub(super) struct Group {
    pub title: &'static str,
    pub rows: Vec<Stat>,
}

impl Group {
    fn new<const N: usize>(title: &'static str, rows: [Option<Stat>; N]) -> Self {
        Self {
            title,
            rows: rows.into_iter().flatten().collect(),
        }
    }
}

#[derive(Default)]
pub(super) struct Statistics {
    pub main: Vec<Stat>,
    pub details: Vec<Group>,
}

impl Statistics {
    pub fn from_item(item: &Value) -> Self {
        let mut stats = match family(item) {
            "Shield" => shield(item),
            "PowerPlant" => power_plant(item),
            "Cooler" => cooler(item),
            "QuantumDrive" => quantum(item),
            "VehicleWeapon" => weapon(&item["vehicle_weapon"]),
            _ => Self::default(),
        };
        let emission = &item["emission"];
        let distortion = &item["distortion"];
        let temperature = &item["temperature"];
        let overheat = first_number(temperature, &["overheat_temperature", "overheat_threshold"]);
        let temperature_unit = match temperature["unit"].as_str() {
            Some("C" | "°C") => "°C",
            Some("F" | "°F") => "°F",
            Some("K") => "K",
            _ => "",
        };
        stats.details.push(Group::new(
            "Caractéristiques générales",
            [
                measure("Masse", item["mass"].as_f64(), "kg"),
                measure(
                    "Points de structure",
                    item["durability"]["health"].as_f64(),
                    "PV",
                ),
                range(
                    "Signature EM",
                    emission["em_min"].as_f64(),
                    emission["em_max"].as_f64(),
                    "",
                ),
                measure("Signature IR", emission["ir"].as_f64(), ""),
                measure(
                    "Distorsion maximale",
                    first_number(distortion, &["max", "maximum"]),
                    "",
                ),
                measure("Température de surchauffe", overheat, temperature_unit),
            ],
        ));
        stats.details.retain(|group| !group.rows.is_empty());
        stats
    }

    pub fn is_empty(&self) -> bool {
        self.main.is_empty() && self.details.is_empty()
    }
}

fn family(item: &Value) -> &'static str {
    if item["vehicle_weapon"].is_object() {
        return "VehicleWeapon";
    }
    [
        item["type"].as_str(),
        item["classification"]
            .as_str()
            .and_then(|path| path.split('.').nth(1)),
        item["type_label"].as_str(),
    ]
    .into_iter()
    .flatten()
    .find_map(|kind| match kind {
        "Shield" => Some("Shield"),
        "PowerPlant" | "Power Plant" | "Power" => Some("PowerPlant"),
        "Cooler" => Some("Cooler"),
        "QuantumDrive" | "Quantum Drive" => Some("QuantumDrive"),
        _ => None,
    })
    .unwrap_or_default()
}

fn weapon(weapon: &Value) -> Statistics {
    let damage = &weapon["damage"];
    let ammunition = &weapon["ammunition"];
    let capacitor = &weapon["capacitor"];
    let dps_by_type = [
        ("physical", "Physiques"),
        ("energy", "Énergétiques"),
        ("distortion", "Distorsion"),
        ("thermal", "Thermiques"),
        ("biochemical", "Biochimiques"),
        ("stun", "Étourdissement"),
    ]
    .map(|(key, label)| (label, positive_number(&damage["dps"][key])));
    let total_dps = dps_by_type.iter().filter_map(|(_, dps)| *dps).sum::<f64>();
    let dps = damage["burst"]
        .as_f64()
        .or_else(|| (total_dps > 0.0).then_some(total_dps));
    let per_shot = damage["alpha_total"]
        .as_f64()
        .or_else(|| positive_number(&weapon["damage_per_shot"]));
    let capacity =
        positive_number(&weapon["capacity"]).or_else(|| positive_number(&ammunition["capacity"]));
    let ammo = measure("Capacité du chargeur", capacity, "munitions").or_else(|| {
        measure(
            "Charge du condensateur",
            positive_number(&capacitor["max_ammo_load"]),
            "munitions",
        )
    });
    Statistics {
        main: [
            measure("Dégâts par seconde", dps, "dégâts/s"),
            measure(
                "DPS soutenu sur 60 s",
                damage["sustained_60s"].as_f64(),
                "dégâts/s",
            ),
            measure("Dégâts par tir", per_shot, "dégâts"),
            measure("Cadence", positive_number(&weapon["rpm"]), "tirs/min"),
            stat(
                "Portée",
                positive_number(&weapon["range"])
                    .or_else(|| positive_number(&ammunition["range"]))
                    .and_then(distance),
            ),
            ammo,
        ]
        .into_iter()
        .flatten()
        .collect(),
        details: vec![
            Group::new(
                "Dégâts par type",
                dps_by_type.map(|(label, dps)| measure(label, dps, "dégâts/s")),
            ),
            Group::new(
                "Munitions et condensateur",
                [
                    measure(
                        "Vitesse du projectile",
                        positive_number(&ammunition["speed"]),
                        "m/s",
                    ),
                    range(
                        "Rayon d’explosion",
                        positive_number(&ammunition["explosion_radius"]["min"]),
                        positive_number(&ammunition["explosion_radius"]["max"]),
                        "m",
                    ),
                    measure(
                        "Recharge du condensateur",
                        capacitor["regen_per_second"].as_f64(),
                        "munitions/s",
                    ),
                    measure("Délai de recharge", capacitor["cooldown"].as_f64(), "s"),
                ],
            ),
        ],
    }
}

fn positive_number(value: &Value) -> Option<f64> {
    value.as_f64().filter(|value| *value > 0.0)
}

fn shield(item: &Value) -> Statistics {
    let shield = &item["shield"];
    let delay = &shield["regen_delay"];
    let reserve = &shield["reserve_pool"];
    Statistics {
        main: [
            measure(
                "Capacité du bouclier",
                first_number(shield, &["max_health", "max_shield_health"]),
                "PV",
            ),
            measure(
                "Régénération",
                first_number(shield, &["regen_rate", "max_shield_regen"]),
                "PV/s",
            ),
            measure("Durée de recharge", shield["regen_time"].as_f64(), "s"),
            measure("Délai après un impact", delay["damage"].as_f64(), "s"),
            measure("Délai après épuisement", delay["downed"].as_f64(), "s"),
        ]
        .into_iter()
        .flatten()
        .collect(),
        details: vec![Group::new(
            "Bouclier",
            [
                measure(
                    "Régénération de la réserve",
                    reserve["regen_rate"].as_f64(),
                    "PV/s",
                ),
                measure(
                    "Recharge de la réserve",
                    reserve["regen_time"].as_f64(),
                    "s",
                ),
                percent_range("Absorption physique", &shield["absorption"]["physical"]),
                percent_range("Résistance physique", &shield["resistance"]["physical"]),
                percent_range(
                    "Résistance à la distorsion",
                    &shield["resistance"]["distortion"],
                ),
            ],
        )],
    }
}

fn power_plant(item: &Value) -> Statistics {
    let network = &item["resource_network"];
    let production = item["power_plant"]["power_segment_generation"]
        .as_f64()
        .or_else(|| network["generation"]["power"].as_f64());
    Statistics {
        main: [
            measure("Production électrique", production, "segments"),
            usage("Besoin en refroidissement", &network["usage"]["coolant"]),
        ]
        .into_iter()
        .flatten()
        .collect(),
        details: vec![Group::new(
            "Générateur",
            [measure(
                "Signature EM par segment",
                item["emission"]["em_per_segment"].as_f64(),
                "",
            )],
        )],
    }
}

fn cooler(item: &Value) -> Statistics {
    let network = &item["resource_network"];
    let production = item["cooler"]["coolant_segment_generation"]
        .as_f64()
        .or_else(|| network["generation"]["coolant"].as_f64());
    Statistics {
        main: [
            measure(
                "Production de liquide de refroidissement",
                production,
                "segments",
            ),
            usage("Besoin électrique", &network["usage"]["power"]),
        ]
        .into_iter()
        .flatten()
        .collect(),
        details: Vec::new(),
    }
}

fn quantum(item: &Value) -> Statistics {
    let drive = &item["quantum_drive"];
    let standard = jump_profile(drive, "standard_jump", "normal_jump");
    let spline = jump_profile(drive, "spline_jump", "spline_jump");
    Statistics {
        main: [
            speed("Vitesse maximale", standard, "drive_speed", false),
            measure("Temps de charge", standard["spool_up_time"].as_f64(), "s"),
            measure(
                "Temps de récupération",
                standard["cooldown_time"].as_f64(),
                "s",
            ),
            stat(
                "Consommation quantique",
                drive["fuel_consumption_scu_per_gm"]
                    .as_f64()
                    .filter(|value| value.is_finite())
                    .map(|value| {
                        format!(
                            "{} SCU/Gm",
                            if value != 0.0 && value.abs() < 1e-8 {
                                format!("{value:.2e}").replace('.', ",")
                            } else {
                                number(value, 8)
                            }
                        )
                    }),
            ),
            stat(
                "Durée sur 10 Gm",
                drive["travel_time_10gm"]["seconds"]
                    .as_u64()
                    .map(duration)
                    .or_else(|| text_value(&drive["travel_time_10gm"]["formatted"])),
            ),
        ]
        .into_iter()
        .flatten()
        .collect(),
        details: vec![
            Group::new(
                "Saut standard",
                [
                    speed(
                        "Accélération de la première phase",
                        standard,
                        "stage_one_accel_rate",
                        true,
                    ),
                    speed(
                        "Accélération de la deuxième phase",
                        standard,
                        "stage_two_accel_rate",
                        true,
                    ),
                    stat(
                        "Portée de décrochage",
                        drive["disconnect_range"]
                            .as_f64()
                            .and_then(distance)
                            .or_else(|| text_value(&drive["disconnect_range_formatted"])),
                    ),
                ],
            ),
            Group::new(
                "Saut spline",
                [
                    speed("Vitesse maximale", spline, "drive_speed", false),
                    measure("Temps de charge", spline["spool_up_time"].as_f64(), "s"),
                    measure(
                        "Temps de récupération",
                        spline["cooldown_time"].as_f64(),
                        "s",
                    ),
                    speed(
                        "Accélération de la première phase",
                        spline,
                        "stage_one_accel_rate",
                        true,
                    ),
                    speed(
                        "Accélération de la deuxième phase",
                        spline,
                        "stage_two_accel_rate",
                        true,
                    ),
                ],
            ),
        ],
    }
}

fn jump_profile<'a>(drive: &'a Value, field: &str, mode: &str) -> &'a Value {
    let profile = &drive[field];
    if profile
        .as_object()
        .is_some_and(|profile| !profile.is_empty())
    {
        return profile;
    }
    drive["modes"]
        .as_array()
        .and_then(|modes| modes.iter().find(|row| row["type"] == mode))
        .unwrap_or(profile)
}

fn first_number(value: &Value, keys: &[&str]) -> Option<f64> {
    keys.iter().find_map(|&key| value[key].as_f64())
}

fn text_value(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn stat(label: &'static str, value: Option<String>) -> Option<Stat> {
    value.map(|value| Stat { label, value })
}

fn measure(label: &'static str, value: Option<f64>, unit: &str) -> Option<Stat> {
    stat(label, range_value(value, None, unit))
}

fn range(label: &'static str, min: Option<f64>, max: Option<f64>, unit: &str) -> Option<Stat> {
    stat(label, range_value(min, max, unit))
}

fn range_value(min: Option<f64>, max: Option<f64>, unit: &str) -> Option<String> {
    let min = min
        .filter(|value| value.is_finite())
        .map(|value| number(value, 2));
    let max = max
        .filter(|value| value.is_finite())
        .map(|value| number(value, 2));
    let value = match (min, max) {
        (Some(min), Some(max)) if min != max => format!("{min}–{max}"),
        (Some(value), _) | (_, Some(value)) => value,
        _ => return None,
    };
    Some(if unit.is_empty() {
        value
    } else {
        format!("{value} {unit}")
    })
}

fn percent_range(label: &'static str, value: &Value) -> Option<Stat> {
    range(
        label,
        value["min"].as_f64().map(|n| n * 100.0),
        value["max"].as_f64().map(|n| n * 100.0),
        "%",
    )
}

fn usage(label: &'static str, value: &Value) -> Option<Stat> {
    range(
        label,
        first_number(value, &["min", "minimum"]),
        first_number(value, &["max", "maximum"]),
        "segments",
    )
}

fn distance(value: f64) -> Option<String> {
    let (value, unit) = scaled_distance(value)?;
    range_value(Some(value), None, unit)
}

fn speed(label: &'static str, profile: &Value, key: &str, acceleration: bool) -> Option<Stat> {
    let value = profile[key]
        .as_f64()
        .and_then(scaled_distance)
        .map(|(value, unit)| {
            let suffix = if acceleration { "s²" } else { "s" };
            format!("{} {unit}/{suffix}", number(value, 2))
        })
        .or_else(|| text_value(&profile[format!("{key}_formatted")]));
    stat(label, value)
}

fn scaled_distance(value: f64) -> Option<(f64, &'static str)> {
    if !value.is_finite() {
        return None;
    }
    Some(if value.abs() >= 1e6 {
        (value / 1e6, "Mm")
    } else if value.abs() >= 1e3 {
        (value / 1e3, "km")
    } else {
        (value, "m")
    })
}

fn duration(seconds: u64) -> String {
    let (minutes, seconds) = (seconds / 60, seconds % 60);
    if minutes > 0 {
        format!("{minutes} min {seconds:02} s")
    } else {
        format!("{seconds} s")
    }
}

fn number(value: f64, precision: usize) -> String {
    let formatted = format!("{value:.precision$}");
    let (whole, fractional) = formatted.split_once('.').unwrap_or((&formatted, ""));
    let mut grouped = String::new();
    let digits = whole.trim_start_matches('-');
    if whole.starts_with('-') {
        grouped.push('-');
    }
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push('\u{202f}');
        }
        grouped.push(digit);
    }
    let fraction = fractional.trim_end_matches('0');
    if !fraction.is_empty() {
        grouped.push(',');
        grouped.push_str(fraction);
    }
    grouped
}

#[cfg(test)]
mod tests {
    use super::{Stat, Statistics};
    use serde_json::json;

    fn value<'a>(rows: &'a [Stat], label: &str) -> Option<&'a str> {
        rows.iter()
            .find(|row| row.label == label)
            .map(|row| row.value.as_str())
    }

    #[test]
    fn weapons_show_magazines_or_capacitors_and_use_beam_dps_without_projectile_stats() {
        let cannon = Statistics::from_item(&json!({"vehicle_weapon": {
            "damage":{"burst":304.1,"sustained_60s":213.3,"alpha_total":73,"dps":{"physical":304.1}},
            "capacity":492,"range":2703,"rpm":250,"ammunition":{"speed":901}
        }}));
        assert_eq!(
            value(&cannon.main, "Capacité du chargeur"),
            Some("492 munitions")
        );
        assert_eq!(value(&cannon.main, "Dégâts par tir"), Some("73 dégâts"));
        assert_eq!(value(&cannon.main, "Portée"), Some("2,7 km"));
        assert_eq!(
            value(&cannon.details[0].rows, "Physiques"),
            Some("304,1 dégâts/s")
        );

        let repeater = Statistics::from_item(&json!({"vehicle_weapon": {
            "capacity":0,"capacitor":{"max_ammo_load":75,"regen_per_second":15,"cooldown":0.4}
        }}));
        assert_eq!(value(&repeater.main, "Capacité du chargeur"), None);
        assert_eq!(
            value(&repeater.main, "Charge du condensateur"),
            Some("75 munitions")
        );

        let beam = Statistics::from_item(&json!({"vehicle_weapon": {
            "damage":{"burst":null,"alpha_total":null,"dps":{"energy":27500}},
            "capacity":0,"damage_per_shot":0,"range":4000
        }}));
        assert_eq!(
            value(&beam.main, "Dégâts par seconde"),
            Some("27\u{202f}500 dégâts/s")
        );
        assert_eq!(value(&beam.main, "Dégâts par tir"), None);
        assert_eq!(value(&beam.main, "Cadence"), None);
    }

    #[test]
    fn shield_preserves_zero_resistance_and_ignores_missing_delays() {
        let stats = Statistics::from_item(&json!({
            "classification": "Ship.Shield", "shield": {
                "max_health": 3168, "regen_rate": 602, "regen_time": 5.26,
                "regen_delay": {"damage": 0, "downed": null},
                "reserve_pool": {"regen_rate": 1505},
                "absorption": {"physical": {"min": 0, "max": 0.45}},
                "resistance": {"distortion": {"min": 0.75, "max": 0.95}},
            },
            "durability": {"health": 210}, "emission": {"em_min": 289, "em_max": 1240, "ir": 0},
            "temperature": {"overheat_temperature": 139.9, "unit": "C"},
        }));
        assert_eq!(
            value(&stats.main, "Capacité du bouclier"),
            Some("3\u{202f}168 PV")
        );
        assert_eq!(value(&stats.main, "Délai après un impact"), Some("0 s"));
        assert_eq!(value(&stats.main, "Délai après épuisement"), None);
        assert_eq!(
            value(&stats.details[0].rows, "Absorption physique"),
            Some("0–45 %")
        );
        assert_eq!(value(&stats.details[1].rows, "Signature IR"), Some("0"));
        assert_eq!(
            value(&stats.details[1].rows, "Température de surchauffe"),
            Some("139,9 °C")
        );
    }

    #[test]
    fn power_and_cooling_use_their_own_segment_totals() {
        let power = Statistics::from_item(&json!({
            "type": "PowerPlant", "power_plant": {"power_output": null},
            "resource_network": {"generation":{"power":16}, "usage":{"coolant":{"min":0,"max":3}}},
            "emission":{"em_per_segment":495},
        }));
        assert_eq!(
            value(&power.main, "Production électrique"),
            Some("16 segments")
        );
        assert_eq!(
            value(&power.main, "Besoin en refroidissement"),
            Some("0–3 segments")
        );
        assert_eq!(
            value(&power.details[0].rows, "Signature EM par segment"),
            Some("495")
        );

        let cooler = Statistics::from_item(&json!({
            "type": "Cooler", "cooler": {"coolant_segment_generation":46, "cooling_rate":null},
            "resource_network":{"usage":{"power":{"minimum":3,"maximum":3}}},
            "emission":{"ir":7850},
        }));
        assert_eq!(
            value(&cooler.main, "Production de liquide de refroidissement"),
            Some("46 segments")
        );
        assert_eq!(value(&cooler.main, "Besoin électrique"), Some("3 segments"));
        assert_eq!(
            value(&cooler.details[0].rows, "Signature IR"),
            Some("7\u{202f}850")
        );
    }

    #[test]
    fn quantum_keeps_both_profiles_and_small_fuel_consumption() {
        let stats = Statistics::from_item(&json!({
            "type": "QuantumDrive", "quantum_drive": {
                "standard_jump": null, "disconnect_range": 34693,
                "fuel_consumption_scu_per_gm": 0.0000797266, "travel_time_10gm": {"seconds":76},
                "modes": [
                    {"type":"normal_jump", "drive_speed":275942800, "spool_up_time":6.9,
                     "stage_one_accel_rate":5945657},
                    {"type":"spline_jump", "drive_speed":400000, "spool_up_time":6.0},
                ],
            },
        }));
        assert_eq!(value(&stats.main, "Vitesse maximale"), Some("275,94 Mm/s"));
        assert_eq!(
            value(&stats.main, "Consommation quantique"),
            Some("0,00007973 SCU/Gm")
        );
        assert_eq!(value(&stats.main, "Durée sur 10 Gm"), Some("1 min 16 s"));
        assert_eq!(
            value(&stats.details[0].rows, "Accélération de la première phase"),
            Some("5,95 Mm/s²")
        );
        assert_eq!(
            value(&stats.details[1].rows, "Vitesse maximale"),
            Some("400 km/s")
        );
        assert!(Statistics::from_item(&json!({"type":"Shield","shield":null})).is_empty());
    }
}
