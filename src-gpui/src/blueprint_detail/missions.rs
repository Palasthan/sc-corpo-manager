use super::{Detail, mission_metadata, muted, skeleton, wiki_link};
use crate::{
    blueprint_wiki::{Mission, Requirement},
    reputations::{
        access::{Assessment, Directory},
        logos,
    },
    theme::{BACKGROUND, HEADING, TABLE_HEAD},
};
use gpui_kit::{
    component::button::{Button, ButtonVariants},
    prelude::FluentBuilder,
    *,
};

const TEAL: u32 = 0x51d4ca;

struct Group<'a> {
    index: usize,
    mission: &'a Mission,
    variants: Vec<(usize, &'a Mission)>,
    assessment: Assessment,
}

fn groups<'a>(missions: &'a [Mission], directory: &Directory<'_>) -> Vec<Group<'a>> {
    let mut groups = Vec::<Group>::new();
    for (index, mission) in missions.iter().enumerate() {
        // Keep separate links even when several contract variants have the same visible terms.
        if let Some(group) = groups.iter_mut().find(|group| {
            let other = group.mission;
            mission.conditions.is_some()
                && mission.title == other.title
                && mission.conditions == other.conditions
                && mission.giver == other.giver
                && mission.scope == other.scope
                && mission.systems == other.systems
                && mission.cooldown_seconds == other.cooldown_seconds
                && mission.chance == other.chance
        }) {
            group.variants.push((index, mission));
        } else {
            groups.push(Group {
                index,
                mission,
                variants: vec![(index, mission)],
                assessment: mission
                    .conditions
                    .as_ref()
                    .map(|c| directory.assess(c))
                    .unwrap_or_default(),
            });
        }
    }
    groups.sort_by_key(|g| {
        (
            g.mission.conditions.as_ref().is_some_and(|c| c.unreleased),
            g.assessment.eligible.is_empty(),
        )
    });
    groups
}

impl Detail {
    pub(super) fn mission_list(&self, panel: Div, missions: &[Mission], cx: &Context<Self>) -> Div {
        if self.mission_details_loading {
            return panel.child(
                div()
                    .id("blueprint-mission-loading")
                    .role(Role::Status)
                    .aria_label("Chargement des conditions de réputation")
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(skeleton(240., 16.))
                    .child(skeleton(160., 14.))
                    .child(muted("Recherche des rangs requis…").text_sm()),
            );
        }
        let data = self.corporation.as_ref().and_then(|weak| weak.upgrade());
        let data = data.as_ref().map(|entity| entity.read(cx));
        let members = data.and_then(|d| d.members.as_ref());
        let profiles = data.and_then(|d| d.reputations.as_ref());
        let loading = data.is_some_and(|d| d.reading);
        let available = members.is_some() && profiles.is_some();
        let fallback = Default::default();
        let directory = Directory::new(
            members.map_or(&[], |m| &m.rows),
            profiles.map_or(&[], |p| &p.rows),
            data.map_or(&fallback, |d| &d.reputation_labels),
        );
        let groups = groups(missions, &directory);
        let panel = panel.child(
            muted("Les rangs sont estimés à partir des journaux. Les autres conditions d’accès restent à vérifier en jeu.").text_sm()
        );
        let info = if !available {
            Some(if loading {
                "Chargement des réputations…"
            } else {
                "Réputations de la corporation indisponibles."
            })
        } else if data.is_some_and(|d| d.error.is_some()) {
            Some("Actualisation impossible · dernières estimations disponibles")
        } else {
            None
        };
        panel
            .when_some(info, |panel, text| panel.child(muted(text).text_sm()))
            .children(
                groups
                    .into_iter()
                    .map(|group| self.mission_card(group, available, cx)),
            )
    }

    fn mission_card(&self, group: Group<'_>, available: bool, cx: &Context<Self>) -> Div {
        let Group {
            index,
            mission,
            variants,
            assessment,
        } = group;
        let mut block = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap_2()
            .rounded_lg()
            .p_3()
            .bg(rgb(BACKGROUND))
            .border_1()
            .border_color(rgb(if assessment.eligible.is_empty() {
                TABLE_HEAD
            } else {
                0x28615f
            }));
        let mut title = div().flex().flex_col().gap_1().min_w_0().flex_1();
        if !assessment.organization.is_empty() {
            title = title.child(muted(assessment.organization.clone()).text_sm());
        }
        title = title.child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(HEADING))
                .child(mission.title.clone()),
        );
        let mut header = div().flex().items_center().gap_2();
        if let Some(faction) = mission
            .conditions
            .as_ref()
            .and_then(|c| c.faction.as_deref())
        {
            header = header.child(logos::badge(faction, &assessment.organization));
        }
        header = header.child(title);
        if let Some(chance) = mission.chance {
            header = header.child(
                div()
                    .text_sm()
                    .text_color(rgb(0xf4bc65))
                    .flex_shrink_0()
                    .child(format!("Chance · {}", chance_label(chance))),
            );
        }
        block = block.child(header);
        if let Some(meta) = mission_metadata(mission) {
            block = block.child(muted(meta).text_sm());
        }
        if let Some(conditions) = &mission.conditions {
            block = block.child(div().text_sm().child(assessment.requirement.clone()));
            if available && matches!(conditions.reputation, Requirement::Ranked { .. }) {
                block = block.child(member_list(&assessment));
            }
            let mut notes = Vec::new();
            if conditions.unreleased {
                notes.push("Non publiée selon le Wiki");
            }
            if conditions.unshareable {
                notes.push("Non partageable");
            }
            if conditions.prerequisites {
                notes.push("Autres prérequis");
            }
            if conditions.once {
                notes.push("Mission unique");
            }
            if conditions.illegal {
                notes.push("Illégale");
            }
            if !notes.is_empty() {
                block = block.child(
                    div()
                        .text_sm()
                        .text_color(rgb(0xf4bc65))
                        .child(notes.join(" · ")),
                );
            }
        } else {
            block = block.child(muted("Conditions de mission indisponibles").text_sm());
        }
        let multiple = variants.len() > 1;
        let expanded = self.expanded_missions.contains(&index);
        let mut footer = div().flex().items_center().flex_wrap().gap_1();
        if multiple {
            footer = footer.child(
                Button::new(("blueprint-variants", index))
                    .ghost()
                    .aria_expanded(expanded)
                    .label(if expanded {
                        "Masquer les variantes".to_owned()
                    } else {
                        format!("{} variantes", variants.len())
                    })
                    .on_click(cx.listener(move |detail, _, _, cx| {
                        if !detail.expanded_missions.remove(&index) {
                            detail.expanded_missions.insert(index);
                        }
                        cx.notify();
                    })),
            );
        }
        if !multiple || expanded {
            for (number, (id, variant)) in variants.iter().enumerate() {
                if let Some(url) = &variant.url {
                    let text = if multiple {
                        format!("Wiki {}", number + 1)
                    } else {
                        "Wiki".to_owned()
                    };
                    footer = footer.child(wiki_link(
                        ("blueprint-mission-wiki", *id),
                        text,
                        url.clone(),
                    ));
                }
            }
        }
        block.when(multiple || mission.url.is_some(), |block| {
            block.child(footer)
        })
    }
}

fn member_list(assessment: &Assessment) -> Div {
    let mut list = div().flex().flex_col().gap_1().text_sm();
    let count = assessment.eligible.len();
    if count > 0 {
        list = list
            .child(
                div()
                    .text_color(rgb(TEAL))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("Membres au rang requis · {count}")),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .children(assessment.eligible.iter().map(|member| {
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .max_w_full()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .bg(rgb(0x163538))
                            .text_color(rgb(0x9be8da))
                            .child(
                                div()
                                    .min_w_0()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(member.name.clone()),
                            )
                            .child(muted(member.rank.clone()).text_xs())
                    })),
            );
    } else if assessment.outside > 0 {
        list = list.child(muted("Aucun membre connu ne remplit la condition de rang"));
    } else {
        list = list.child(muted("Aucune réputation comparable"));
    }
    if assessment.unknown > 0 && (assessment.outside > 0 || count > 0) {
        list = list.child(muted(format!("Rang inconnu · {}", assessment.unknown)));
    }
    list
}

fn chance_label(chance: f64) -> String {
    let percent = chance * 100.;
    if percent > 0. && percent < 0.1 {
        return "< 0,1 %".into();
    }
    format!(
        "{} %",
        format!("{percent:.1}")
            .trim_end_matches(".0")
            .replace('.', ",")
    )
}

#[cfg(test)]
mod tests {
    use super::{Directory, Mission, Requirement, chance_label, groups};
    use crate::blueprint_wiki::{Conditions, Standing};
    use serde_json::json;

    #[test]
    fn groups_equivalent_variants_and_prioritizes_missions_with_candidates() {
        let members = serde_json::from_value::<Vec<_>>(json!([
            {"id":"a","handle":"Ada","display_name":"Ada"}
        ]))
        .unwrap();
        let profiles = serde_json::from_value::<Vec<_>>(json!([
            {"member_id":"a","scores":[{
                "name":"Test","organization":"example","scope":"FactionReputation","guild":false,
                "points":850,"minimum":false,"uncertain":true,"at":"2026-01-03T00:00:00.000Z",
                "ranks":[{"name":"Applicant","min_reputation":0},{"name":"Contractor","min_reputation":750}]
            }]}
        ])).unwrap();
        let labels = Default::default();
        let directory = Directory::new(&members, &profiles, &labels);
        let mission = |rank: &str, points, chance| {
            let bound = Standing {
                name: rank.into(),
                points,
            };
            Mission {
                title: "Test contract".into(),
                chance: Some(chance),
                conditions: Some(Conditions {
                    faction_id: None,
                    reputation_scope: None,
                    faction: Some("Test".into()),
                    reputation: Requirement::Ranked {
                        min: Some(bound.clone()),
                        max: Some(bound),
                    },
                    once: false,
                    illegal: false,
                    unshareable: false,
                    unreleased: false,
                    prerequisites: false,
                }),
                ..Default::default()
            }
        };
        let mut unreleased = mission("Contractor", 750, 1.);
        unreleased.conditions.as_mut().unwrap().unreleased = true;
        let rows = [
            unreleased,
            mission("Applicant", 0, 1.),
            mission("Contractor", 750, 1.),
            mission("Contractor", 750, 1.),
            mission("Contractor", 750, 0.5),
            Mission::default(),
        ];
        let result = groups(&rows, &directory);
        assert_eq!(result.len(), 5);
        assert_eq!(result[0].variants.len(), 2);
        assert_eq!(result[0].assessment.eligible[0].name, "Ada");
        assert_eq!(result[1].mission.chance, Some(0.5));
        assert_eq!(result[2].assessment.outside, 1);
        assert!(result[4].mission.conditions.as_ref().unwrap().unreleased);
        assert_eq!(chance_label(0.025), "2,5 %");
    }
}
