use std::collections::HashSet;

use gpui_kit::{
    component::{
        Placement, WindowExt,
        button::{Button, ButtonVariants},
    },
    prelude::FluentBuilder,
    *,
};
use reqwest::Url;
use uuid::Uuid;

use crate::{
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
            let _ = view.update(cx, |detail, cx| {
                detail.result = Some(result);
                cx.notify();
            });
        })
        .detach();
        Detail {
            result: None,
            holders: holders.to_owned(),
            expanded: HashSet::new(),
        }
    });
    window.open_sheet_at(Placement::Right, cx, move |sheet, _, _| {
        sheet
            .size(px(530.0))
            .title(heading(title.clone()))
            .child(detail.clone())
    });
}

struct Detail {
    result: Option<Result<Option<Recipe>, String>>,
    holders: String,
    expanded: HashSet<usize>,
}

impl Render for Detail {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let recipe = match &self.result {
            None => muted("Recherche du blueprint sur le Wiki Star Citizen…").into_any_element(),
            Some(Err(error)) => {
                data_error("blueprint-detail-error", error.clone()).into_any_element()
            }
            Some(Ok(None)) => {
                muted("Aucune recette de fabrication trouvée sur le Wiki Star Citizen.")
                    .into_any_element()
            }
            Some(Ok(Some(recipe))) => self.recipe(recipe, cx).into_any_element(),
        };
        div().flex().flex_col().gap_3().child(recipe).child(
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
            .child(
                card()
                    .child(heading("Où obtenir le blueprint"))
                    .when(recipe.available_by_default, |missions| {
                        missions.child(div().child("Disponible par défaut."))
                    })
                    .when(
                        !recipe.available_by_default && recipe.missions.is_empty(),
                        |missions| {
                            missions.child(muted("Aucune mission de déblocage répertoriée."))
                        },
                    )
                    .children(
                        recipe
                            .missions
                            .iter()
                            .enumerate()
                            .filter(|_| !recipe.available_by_default)
                            .map(|(index, mission)| {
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
                                            .when_some(mission.scope.clone(), |mission, scope| {
                                                mission.child(muted(scope).text_sm())
                                            })
                                            .when_some(
                                                mission.chance.filter(|chance| *chance < 1.0),
                                                |mission, chance| {
                                                    mission.child(
                                                        muted(format!(
                                                            "{:.0} % de chance",
                                                            chance * 100.0
                                                        ))
                                                        .text_sm(),
                                                    )
                                                },
                                            ),
                                    )
                                    .when_some(mission.url.clone(), |mission, url| {
                                        mission.child(wiki_link(
                                            ("blueprint-mission-wiki", index),
                                            "Wiki",
                                            url,
                                        ))
                                    })
                            }),
                    ),
            )
            .when(!recipe.ingredients.is_empty(), |detail| {
                detail.child(
                    card().child(heading("Matériaux nécessaires")).children(
                        recipe
                            .ingredients
                            .iter()
                            .enumerate()
                            .map(|(index, ingredient)| self.ingredient(index, ingredient, cx)),
                    ),
                )
            })
    }

    fn ingredient(&self, index: usize, ingredient: &Ingredient, cx: &Context<Self>) -> Div {
        let metadata = ingredient_metadata(ingredient);
        let expanded = self.expanded.contains(&index);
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
                    })
                    .when(!ingredient.locations.is_empty(), |row| {
                        let marker = if expanded { "▾" } else { "▸" };
                        row.child(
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
                        .when(expanded, |row| {
                            row.children(ingredient.locations.iter().take(8).map(mining_location))
                        })
                    }),
            )
    }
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
