use std::collections::HashSet;

use gpui_kit::{
    base::Disableable,
    component::{
        Icon, IconName, Placement, WindowExt,
        button::{Button, ButtonVariants},
        skeleton::Skeleton,
        slider::{Slider, SliderState, SliderValue},
    },
    prelude::FluentBuilder,
    *,
};
use reqwest::Url;
use uuid::Uuid;

use crate::{
    blueprint_quality::{Effect, Group, Modifier},
    blueprint_wiki::{self, Ingredient, Location, Recipe},
    dashboard::{data_error, muted},
    theme::{card, heading},
};

pub(super) fn open(name: &str, id: Option<Uuid>, holders: &str, window: &mut Window, cx: &mut App) {
    let title = name.to_owned();
    let name = name.to_owned();
    let detail = cx.new(|cx| {
        let request = cx.background_spawn(async move { blueprint_wiki::recipe(&name, id) });
        cx.spawn(async move |view: WeakEntity<Detail>, cx| {
            let result = request.await;
            let mission_request = match &result {
                Ok(Some(recipe)) if !recipe.available_by_default && !recipe.missions.is_empty() => {
                    Some((
                        recipe.name.clone(),
                        recipe.game_version.clone(),
                        recipe.missions.clone(),
                    ))
                }
                _ => None,
            };
            if view
                .update(cx, |detail, cx| {
                    detail.mission_details_loading = mission_request.is_some();
                    detail.set_result(result, cx);
                })
                .is_err()
            {
                return;
            }
            if let Some((name, version, mut missions)) = mission_request {
                let missions = cx
                    .background_spawn(async move {
                        blueprint_wiki::enrich_missions(&name, version.as_deref(), &mut missions);
                        missions
                    })
                    .await;
                let _ = view.update(cx, |detail, cx| {
                    if let Some(Ok(Some(recipe))) = &mut detail.result {
                        recipe.missions = missions;
                    }
                    detail.mission_details_loading = false;
                    cx.notify();
                });
            }
        })
        .detach();
        Detail {
            holders: holders.to_owned(),
            ..Detail::default()
        }
    });
    cx.observe_release(&detail, |detail, cx| {
        let mut images = Vec::new();
        if let Some(Ok(Some(recipe))) = &mut detail.result {
            images.extend(recipe.take_images());
        }
        for material in &mut detail.materials {
            if let Some(image) = material.image.take() {
                images.push(image);
            }
        }
        crate::image_cache::release_images(images, cx);
    })
    .detach();
    window.open_sheet_at(Placement::Right, cx, move |sheet, _, _| {
        sheet
            .size(px(530.0))
            .title(heading(title.clone()))
            .child(detail.clone())
    });
}

#[derive(Default)]
struct Detail {
    result: Option<Result<Option<Recipe>, String>>,
    acquisition_open: bool,
    mission_details_loading: bool,
    holders: String,
    expanded: HashSet<usize>,
    materials: Vec<Ingredient>,
    selected: Vec<bool>,
    sliders: Vec<Entity<SliderState>>,
}

impl Render for Detail {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (recipe, acquisition) = match &self.result {
            None => (
                loading_recipe().into_any_element(),
                Some(self.acquisition_card(None, cx)),
            ),
            Some(Err(error)) => (
                data_error("blueprint-detail-error", error.clone()).into_any_element(),
                None,
            ),
            Some(Ok(None)) => (
                muted("Aucune recette de fabrication trouvée sur le Wiki Star Citizen.")
                    .into_any_element(),
                None,
            ),
            Some(Ok(Some(recipe))) => (
                self.recipe(recipe, cx).into_any_element(),
                Some(self.acquisition_card(Some(recipe), cx)),
            ),
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(recipe)
            .children(acquisition)
            .child(
                card()
                    .child(heading("Qui peut le fabriquer dans la corporation"))
                    .child(if self.holders.trim().is_empty() {
                        "Aucun détenteur déclaré".to_owned()
                    } else {
                        self.holders.clone()
                    }),
            )
    }
}

impl Detail {
    fn set_result(&mut self, result: Result<Option<Recipe>, String>, cx: &mut Context<Self>) {
        if let Ok(Some(recipe)) = &result {
            self.materials = materials(recipe);
            self.selected = recipe.quality.initial_selection();
            self.sliders = (0..self.materials.len())
                .map(|index| {
                    let initial = f32::from(baseline(recipe, index));
                    let slider = cx.new(|_| {
                        SliderState::new()
                            .min(0.)
                            .max(1000.)
                            .step(1.)
                            .default_value(initial)
                    });
                    cx.observe(&slider, |_, _, cx| cx.notify()).detach();
                    slider
                })
                .collect();
        }
        self.result = Some(result);
        crate::image_cache::flush_gpu_drops(cx);
        cx.notify();
    }

    fn recipe(&self, recipe: &Recipe, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .when_some(recipe.image.clone(), |row, thumbnail| {
                        row.child(
                            img(thumbnail)
                                .size(px(100.0))
                                .flex_shrink_0()
                                .object_fit(ObjectFit::Contain)
                                .rounded_md(),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_start()
                            .gap_1()
                            .min_w_0()
                            .child(heading(recipe.name.clone()))
                            .when_some(recipe.craft_time.as_deref(), |output, duration| {
                                output.child(muted(format!("Temps de fabrication · {duration}")))
                            })
                            .when_some(recipe.url.clone(), |output, url| {
                                output.child(wiki_link(
                                    "blueprint-wiki-link",
                                    "Voir sur le Wiki Star Citizen",
                                    url,
                                ))
                            }),
                    ),
            )
            .when(!self.materials.is_empty(), |detail| {
                detail.child(self.materials_card(recipe, cx))
            })
    }

    fn acquisition_card(&self, recipe: Option<&Recipe>, cx: &Context<Self>) -> Div {
        let title = "Où obtenir le blueprint";
        let chevron = if self.acquisition_open {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        };
        let panel = card().child(
            Button::new("blueprint-toggle-acquisition")
                .ghost()
                .w_full()
                .px_0()
                .accessibility_label(title)
                .aria_expanded(self.acquisition_open)
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(heading(title))
                        .child(Icon::new(chevron).size(px(16.)).flex_shrink_0()),
                )
                .on_click(cx.listener(|detail, _, _, cx| {
                    detail.acquisition_open = !detail.acquisition_open;
                    cx.notify();
                })),
        );
        if !self.acquisition_open {
            return panel;
        }
        let Some(recipe) = recipe else {
            return panel.child(
                div()
                    .id("blueprint-acquisition-loading")
                    .role(Role::Status)
                    .aria_label("Chargement des moyens d’obtention du blueprint")
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(skeleton(180., 14.))
                    .child(skeleton(114., 12.)),
            );
        };
        if recipe.available_by_default {
            return panel.child(div().child("Disponible par défaut."));
        }
        if recipe.missions.is_empty() {
            return panel.child(muted("Aucune mission de déblocage répertoriée."));
        }
        panel.children(recipe.missions.iter().enumerate().map(|(index, mission)| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .child(mission.title.clone())
                        .when_some(mission_metadata(mission), |row, text| {
                            row.child(muted(text).text_sm())
                        })
                        .when(self.mission_details_loading, |row| {
                            row.child(
                                div()
                                    .id(("blueprint-mission-loading", index))
                                    .role(Role::Status)
                                    .aria_label("Chargement des détails de la mission")
                                    .child(skeleton(144., 12.)),
                            )
                        })
                        .when_some(
                            mission.chance.filter(|chance| *chance < 1.0),
                            |row, chance| {
                                row.child(
                                    muted(format!("{:.0} % de chance", chance * 100.0)).text_sm(),
                                )
                            },
                        ),
                )
                .when_some(mission.url.clone(), |row, url| {
                    row.child(wiki_link(("blueprint-mission-wiki", index), "Wiki", url))
                })
        }))
    }

    fn materials_card(&self, recipe: &Recipe, cx: &Context<Self>) -> Div {
        let qualities: Vec<_> = self
            .sliders
            .iter()
            .map(|slider| match slider.read(cx).value() {
                SliderValue::Single(value) => value as u16,
                SliderValue::Range(..) => 500,
            })
            .collect();
        let is_modified = qualities
            .iter()
            .enumerate()
            .any(|(index, &value)| value != baseline(recipe, index));
        let groups: Vec<_> = recipe.quality.choice_groups().collect();
        let groups_complete = groups
            .iter()
            .all(|group| self.group_count(group) == group.required_count);
        let has_effects = recipe
            .quality
            .slots
            .iter()
            .any(|slot| !slot.modifiers.is_empty());
        card()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(heading("Matériaux nécessaires"))
                    .child(
                        Button::new("reset-blueprint-quality")
                            .ghost()
                            .label("Réinitialiser les qualités")
                            .disabled(!is_modified)
                            .on_click(cx.listener(|detail, _, window, cx| {
                                let Some(Ok(Some(recipe))) = &detail.result else {
                                    return;
                                };
                                for (index, slider) in detail.sliders.iter().enumerate() {
                                    slider.update(cx, |slider, cx| {
                                        slider.set_value(
                                            f32::from(baseline(recipe, index)),
                                            window,
                                            cx,
                                        )
                                    });
                                }
                                cx.notify();
                            })),
                    ),
            )
            .when(has_effects, |panel| {
                let summary = div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(heading("Statistiques simulées").text_sm());
                panel.child(if groups_complete {
                    summary.children(recipe.quality.summary(&qualities, &self.selected).map(
                        |(modifier, effect)| {
                            effect_line(
                                modifier,
                                effect,
                                recipe.base_stats.get(modifier.key()).copied(),
                            )
                        },
                    ))
                } else {
                    summary.child(muted(
                        "Complète les choix de matériaux pour calculer le résultat.",
                    ))
                })
            })
            .children(
                self.materials
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| {
                        !groups
                            .iter()
                            .any(|group| group.aspect_indexes.contains(index))
                    })
                    .map(|(index, _)| self.material_row(index, qualities[index], recipe, None, cx)),
            )
            .children(groups.into_iter().map(|group| {
                let selected_count = self.group_count(group);
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        heading(format!(
                            "{} · {selected_count} / {} sélectionné(s)",
                            group.display_name, group.required_count
                        ))
                        .text_sm(),
                    )
                    .children(group.aspect_indexes.iter().map(|&index| {
                        self.material_row(index, qualities[index], recipe, Some(group), cx)
                    }))
            }))
    }

    fn group_count(&self, group: &Group) -> usize {
        group
            .aspect_indexes
            .iter()
            .filter(|&&index| self.selected[index])
            .count()
    }

    fn material_row(
        &self,
        index: usize,
        quality: u16,
        recipe: &Recipe,
        group: Option<&Group>,
        cx: &Context<Self>,
    ) -> Div {
        let ingredient = &self.materials[index];
        let slot = recipe.quality.slots.get(index);
        let selected = self.selected.get(index).copied().unwrap_or(true);
        let quality_label = slot.filter(|slot| !slot.name.is_empty()).map_or_else(
            || format!("Qualité · {}", ingredient.name),
            |slot| format!("Qualité · {} · {}", slot.name, ingredient.name),
        );
        div()
            .flex()
            .flex_col()
            .gap_1()
            .border_t_1()
            .border_color(rgba(crate::theme::BORDER))
            .pt_2()
            .when_some(slot.filter(|slot| !slot.name.is_empty()), |row, slot| {
                row.child(muted(slot.name.clone()).text_sm())
            })
            .child(
                div()
                    .flex()
                    .gap_3()
                    .items_start()
                    .child(self.ingredient(ingredient).flex_1().min_w_0())
                    .child(
                        div()
                            .w(px(144.))
                            .flex_shrink_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .flex()
                                    .justify_between()
                                    .text_sm()
                                    .child("Qualité")
                                    .child(format!("{quality}")),
                            )
                            .child(
                                Slider::new(&self.sliders[index])
                                    .w_full()
                                    .disabled(!selected)
                                    .accessibility_label(quality_label),
                            )
                            .child(
                                div()
                                    .flex()
                                    .justify_between()
                                    .text_xs()
                                    .child(muted("0"))
                                    .child(muted("1 000")),
                            ),
                    ),
            )
            .when_some(group, |row, group| {
                let max_reached = self.group_count(group) >= group.required_count;
                row.child(
                    Button::new(("choose-blueprint-material", index))
                        .ghost()
                        .label(if selected { "Sélectionné" } else { "Choisir" })
                        .disabled(if group.required_count == 1 {
                            selected
                        } else {
                            !selected && max_reached
                        })
                        .on_click(
                            cx.listener(move |detail, _, _, cx| detail.toggle_material(index, cx)),
                        ),
                )
            })
            .when(selected, |row| match slot {
                Some(slot) if !slot.modifiers.is_empty() => {
                    row.children(slot.modifiers.iter().map(|modifier| {
                        effect_line(
                            modifier,
                            modifier.effect(slot.baseline(), quality),
                            recipe.base_stats.get(modifier.key()).copied(),
                        )
                    }))
                }
                _ => row.child(muted("Aucun effet").text_sm()),
            })
            .when(!ingredient.locations.is_empty(), |row| {
                let expanded = self.expanded.contains(&index);
                let marker = if expanded { "▾" } else { "▸" };
                row.child(
                    div()
                        .flex()
                        .flex_col()
                        .items_start()
                        .child(
                            Button::new(("blueprint-mining-locations", index))
                                .ghost()
                                .label(format!(
                                    "{marker} Où miner ({} lieux)",
                                    ingredient.locations.len()
                                ))
                                .on_click(cx.listener(move |detail, _, _, cx| {
                                    if !detail.expanded.remove(&index) {
                                        detail.expanded.insert(index);
                                    }
                                    cx.notify();
                                })),
                        )
                        .when(expanded, |locations| {
                            locations
                                .children(ingredient.locations.iter().take(8).map(mining_location))
                        }),
                )
            })
    }

    fn toggle_material(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(Ok(Some(recipe))) = &self.result else {
            return;
        };
        let Some(group) = recipe
            .quality
            .choice_groups()
            .find(|group| group.aspect_indexes.contains(&index))
        else {
            return;
        };
        if group.required_count == 1 {
            for &option in &group.aspect_indexes {
                self.selected[option] = option == index;
            }
        } else if self.selected[index] || self.group_count(group) < group.required_count {
            self.selected[index] = !self.selected[index];
        }
        cx.notify();
    }

    fn ingredient(&self, ingredient: &Ingredient) -> Div {
        let metadata = ingredient_metadata(ingredient);
        div()
            .flex()
            .gap_2()
            .when_some(ingredient.image.clone(), |row, thumbnail| {
                row.child(
                    img(thumbnail)
                        .size(px(44.0))
                        .flex_shrink_0()
                        .object_fit(ObjectFit::Contain)
                        .rounded_md(),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap_1()
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(resource(&ingredient.name)),
                    )
                    .when(!metadata.is_empty(), |row| {
                        row.child(muted(metadata).text_sm())
                    })
                    .when(!ingredient.tags.is_empty(), |row| {
                        row.child(muted(format!("Tags · {}", ingredient.tags.join(", "))).text_sm())
                    }),
            )
    }
}

fn loading_recipe() -> impl IntoElement {
    div()
        .id("blueprint-recipe-loading")
        .role(Role::Status)
        .aria_label("Chargement du blueprint depuis le Wiki Star Citizen")
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(skeleton(100., 100.).flex_shrink_0())
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(skeleton(180., 18.))
                        .child(skeleton(138., 12.))
                        .child(skeleton(112., 16.)),
                ),
        )
        .child(
            card()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(heading("Matériaux nécessaires"))
                        .child(skeleton(110., 16.)),
                )
                .children((0..2).map(|_| {
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .border_t_1()
                        .border_color(rgba(crate::theme::BORDER))
                        .pt_2()
                        .child(skeleton(44., 44.).flex_shrink_0())
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .child(skeleton(96., 14.))
                                .child(skeleton(64., 10.)),
                        )
                        .child(skeleton(144., 8.))
                })),
        )
}

fn skeleton(width: f32, height: f32) -> Skeleton {
    Skeleton::new()
        .w(px(width))
        .max_w_full()
        .h(px(height))
        .rounded_md()
}

fn mission_metadata(mission: &blueprint_wiki::Mission) -> Option<String> {
    let mut parts = Vec::new();
    if !mission.systems.is_empty() {
        parts.push(mission.systems.join(", "));
    }
    parts.extend(mission.giver.iter().chain(mission.scope.iter()).cloned());
    if let Some(seconds) = mission.cooldown_seconds {
        let duration = [
            (seconds / 3600, "h"),
            ((seconds / 60) % 60, "min"),
            (seconds % 60, "s"),
        ]
        .into_iter()
        .filter(|&(value, _)| value > 0)
        .map(|(value, unit)| format!("{value} {unit}"))
        .collect::<Vec<_>>()
        .join(" ");
        parts.push(format!(
            "Cooldown : {}",
            if duration.is_empty() {
                "0 s"
            } else {
                &duration
            }
        ));
    }
    (!parts.is_empty()).then(|| parts.join(" - "))
}

fn mining_location(location: &Location) -> Div {
    let quality = location.quality_min.map(|min| {
        location.quality_max.map_or_else(
            || format!("qualité {min}"),
            |max| format!("qualité {min}–{max}"),
        )
    });
    let description = [
        location.system.clone(),
        location.kind.clone(),
        location
            .chance
            .map(|chance| format!("{chance} % du gisement")),
        quality,
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
    div()
        .pl_3()
        .text_sm()
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(location.name.clone()),
        )
        .when(!description.is_empty(), |line| {
            line.child(muted(description))
        })
}

fn baseline(recipe: &Recipe, index: usize) -> u16 {
    recipe
        .quality
        .slots
        .get(index)
        .map_or(500, |slot| slot.baseline())
}

fn materials(recipe: &Recipe) -> Vec<Ingredient> {
    let mut matched = HashSet::new();
    let mut materials: Vec<_> = recipe
        .quality
        .slots
        .iter()
        .map(|slot| {
            let name = slot.input["name"].as_str().unwrap_or(&slot.name);
            let source_id = slot.input["uuid"]
                .as_str()
                .and_then(|id| Uuid::parse_str(id).ok());
            let exact = recipe
                .ingredients
                .iter()
                .enumerate()
                .find(|(_, ingredient)| source_id.is_some() && ingredient.source_id == source_id);
            let found = exact.or_else(|| {
                recipe
                    .ingredients
                    .iter()
                    .enumerate()
                    .find(|(_, ingredient)| recipe_name_matches(name, &ingredient.name))
            });
            let mut ingredient = found.map_or_else(
                || Ingredient {
                    name: if name.is_empty() {
                        "Matériau".into()
                    } else {
                        name.into()
                    },
                    ..Ingredient::default()
                },
                |(index, ingredient)| {
                    matched.insert(index);
                    ingredient.clone()
                },
            );
            let quantity = slot.input["quantity"].as_f64();
            let quantity_scu = slot.input["quantity_scu"].as_f64();
            if quantity.is_some() || quantity_scu.is_some() {
                ingredient.quantity = quantity;
                ingredient.quantity_scu = quantity_scu;
            }
            ingredient
        })
        .collect();
    materials.extend(
        recipe
            .ingredients
            .iter()
            .enumerate()
            .filter(|(index, ingredient)| {
                !matched.contains(index)
                    && !matched.iter().any(|&matched_index| {
                        let other = &recipe.ingredients[matched_index];
                        ingredient.source_id.is_some() && ingredient.source_id == other.source_id
                    })
            })
            .map(|(_, ingredient)| ingredient.clone()),
    );
    materials
}

fn recipe_name_matches(left: &str, right: &str) -> bool {
    !left.is_empty() && blueprint_wiki::normalized(left) == blueprint_wiki::normalized(right)
}

fn effect_line(
    modifier: &Modifier,
    effect: Option<Effect>,
    reference: Option<(f64, &'static str)>,
) -> Div {
    let (value, color) = effect
        .and_then(|effect| effect_display(effect, reference, modifier.direction()))
        .unwrap_or_else(|| {
            let value = reference.map_or_else(
                || "Effet non disponible".into(),
                |(base, unit)| format!("{} · effet non disponible", measured(base, unit)),
            );
            (value, crate::theme::MUTED)
        });
    div()
        .flex()
        .justify_between()
        .gap_2()
        .text_sm()
        .child(div().min_w_0().child(modifier.caption().to_owned()))
        .child(div().text_right().text_color(rgb(color)).child(value))
}

fn effect_display(
    effect: Effect,
    reference: Option<(f64, &'static str)>,
    direction: &str,
) -> Option<(String, u32)> {
    let absolute = reference.map(|(base, unit)| {
        let (baseline, current) = effect.apply(base);
        (baseline, current, unit)
    });
    let (variation, unit) = match absolute {
        Some((baseline, current, "°C")) => (current - baseline, "°C"),
        _ if effect.additive => (effect.current - effect.baseline, ""),
        Some((0., current, unit)) => (current, unit),
        Some((baseline, current, _)) => (100. * (current - baseline) / baseline.abs(), "%"),
        None => (effect.percent()?, "%"),
    };
    if !variation.is_finite() {
        return None;
    }
    let rounded = (variation * 100.).round() / 100.;
    let color = match (direction, rounded) {
        ("higher", value) if value > 0. => 0x67dca0,
        ("lower", value) if value < 0. => 0x67dca0,
        ("higher", value) if value < 0. => 0xff7787,
        ("lower", value) if value > 0. => 0xff7787,
        _ => crate::theme::MUTED,
    };
    let sign = if rounded > 0. {
        "+"
    } else if rounded < 0. {
        "−"
    } else {
        ""
    };
    let delta = format!("{sign}{}", measured(rounded.abs(), unit));
    let value = absolute.map_or_else(
        || delta.clone(),
        |(baseline, current, unit)| {
            format!(
                "{} → {} ({delta})",
                measured(baseline, unit),
                measured(current, unit)
            )
        },
    );
    Some((value, color))
}

fn measured(value: f64, unit: &str) -> String {
    let number = decimal(value);
    match unit {
        "" => number,
        "×" => format!("×{number}"),
        _ => format!("{number} {unit}"),
    }
}

fn decimal(value: f64) -> String {
    let precision = if value != 0. && value.abs() < 0.01 {
        9
    } else {
        2
    };
    format!("{value:.precision$}")
        .trim_end_matches('0')
        .trim_end_matches('.')
        .replace('.', ",")
}

#[cfg(all(test, windows))]
mod tests {
    use super::{Detail, Effect, Recipe, SliderValue, effect_display};
    use crate::{blueprint_quality::QualityData, theme};
    use gpui_kit::{
        AppContext, Bounds, KeyUpEvent, Keystroke, PlatformInput, WindowBounds, WindowOptions,
        component::theme::{Theme, ThemeMode},
        px, size,
    };
    use serde_json::json;
    use std::{collections::BTreeMap, time::Duration};

    #[test]
    fn temperatures_show_final_degrees_and_color_a_lower_minimum_green() {
        let effect = Effect {
            baseline: 1.,
            current: 1.2,
            additive: false,
        };
        assert_eq!(
            effect_display(effect, Some((-61., "°C")), "lower"),
            Some(("-61 °C → -73,2 °C (−12,2 °C)".into(), 0x67dca0))
        );
        assert_eq!(
            effect_display(effect, Some((91., "°C")), "higher"),
            Some(("91 °C → 109,2 °C (+18,2 °C)".into(), 0x67dca0))
        );
    }

    #[test]
    #[ignore = "requires the Windows desktop"]
    fn blueprint_quality_sliders_are_independent_and_keyboard_adjustable() {
        gpui_kit::application()
            .with_assets(gpui_kit::assets::Assets)
            .run(|cx| {
                gpui_kit::init(cx);
                Theme::change(ThemeMode::Dark, None, cx);
                theme::load_fonts(cx).unwrap();
                let recipe = Recipe {
                    name: "Blueprint de test".into(),
                    game_version: None,
                    craft_time: None,
                    image: None,
                    url: None,
                    available_by_default: true,
                    missions: Vec::new(),
                    ingredients: Vec::new(),
                    quality: QualityData::from_wiki(
                        &json!({"aspects": [
                            {"name":"Case","input":{"name":"Beryl","quantity_scu":0.1}},
                            {"name":"Power supply","input":{"name":"Beryl","quantity_scu":0.2}}
                        ]}),
                        &serde_json::Value::Null,
                    ),
                    base_stats: BTreeMap::new(),
                };
                let mut view = None;
                let options = WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                        None,
                        size(px(530.), px(700.)),
                        cx,
                    ))),
                    ..Default::default()
                };
                let (handle, _) = gpui_kit::open_window(options, cx, |_, cx| {
                    let detail = cx.new(|cx| {
                        let mut detail = Detail::default();
                        detail.set_result(Ok(Some(recipe)), cx);
                        detail
                    });
                    view = Some(detail.clone());
                    detail
                })
                .unwrap();
                let view = view.unwrap();
                let executor = cx.background_executor().clone();
                cx.spawn(async move |cx| {
                    executor.timer(Duration::from_millis(300)).await;
                    cx.update(|cx| {
                        cx.update_window(handle, |_, window, cx| {
                            assert_eq!(view.read(cx).materials.len(), 2);
                            let sliders = view.read(cx).sliders.clone();
                            assert_eq!(sliders[0].read(cx).value(), SliderValue::Single(500.));
                            window.focus_next(cx);
                            for (key, value) in [("right", 501.), ("end", 1000.), ("home", 0.)] {
                                let keystroke = Keystroke::parse(key).unwrap();
                                window.dispatch_keystroke(keystroke.clone(), cx);
                                window.dispatch_event(
                                    PlatformInput::KeyUp(KeyUpEvent { keystroke }),
                                    cx,
                                );
                                assert_eq!(sliders[0].read(cx).value(), SliderValue::Single(value));
                                assert_eq!(sliders[1].read(cx).value(), SliderValue::Single(500.));
                            }
                        })
                        .unwrap();
                        cx.quit();
                    });
                })
                .detach();
            });
    }
}

fn wiki_link(id: impl Into<ElementId>, label: &'static str, url: Url) -> Button {
    Button::new(id)
        .ghost()
        .label(label)
        .on_click(move |_, _, cx| cx.open_url(url.as_str()))
}

pub(super) fn ingredient_metadata(ingredient: &Ingredient) -> String {
    [
        ingredient
            .quantity
            .map(|quantity| format!("{quantity} unité(s)")),
        ingredient
            .quantity_scu
            .map(|quantity| format!("{quantity} SCU")),
        (!ingredient.methods.is_empty())
            .then(|| format!("Minage · {}", ingredient.methods.join(", "))),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ")
}

pub(super) fn resource(name: &str) -> String {
    let mut label = name
        .replace("(Ore)", "(Minerai)")
        .replace("(Raw)", "(Brut)")
        .replace("(Refined)", "(Raffiné)");
    if name == "Raw Ore" {
        return "Minerai brut".to_owned();
    }
    for (english, french) in [
        ("Gold", "Or"),
        ("Silver", "Argent"),
        ("Copper", "Cuivre"),
        ("Iron", "Fer"),
        ("Titanium", "Titane"),
        ("Aluminum", "Aluminium"),
        ("Tungsten", "Tungstène"),
        ("Tin", "Étain"),
        ("Lead", "Plomb"),
        ("Zinc", "Zinc"),
        ("Diamond", "Diamant"),
        ("Corundum", "Corindon"),
        ("Fluorine", "Fluor"),
        ("Beryllium", "Béryllium"),
        ("Boron", "Bore"),
        ("Beradom", "Béradom"),
        ("Revenant Tree Pollen", "Pollen d’arbre revenant"),
        ("Agricultural Supplies", "Fournitures agricoles"),
        ("Ammonia", "Ammoniac"),
    ] {
        if let Some(suffix) = label.strip_prefix(english)
            && (suffix.is_empty() || suffix.starts_with([' ', '(']))
        {
            return format!("{french}{suffix}");
        }
    }
    if let Some(rest) = label.strip_prefix("Raw ") {
        label = format!("Brut {rest}");
    }
    label
}
