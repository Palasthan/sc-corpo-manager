use crate::{
    backend::{Authenticated, Member},
    corporation::Corporation,
    dashboard::{data_error, muted},
    members::presence_color,
    theme::{HEADING, TABLE_HEAD, card},
};
use corpo_core::reputation::Labels;
use gpui_kit::{
    component::input::{Input, InputEvent, InputState},
    prelude::FluentBuilder,
    *,
};
use serde::Deserialize;
use std::{collections::HashMap, sync::Arc};
pub(crate) mod access;
pub(crate) mod logos;
mod sync;

#[derive(Deserialize)]
pub struct Profile {
    member_id: String,
    scores: Vec<Score>,
}
#[derive(Deserialize)]
struct Score {
    organization: String,
    name_key: Option<String>,
    name: String,
    scope: String,
    guild: bool,
    points: Option<i64>,
    minimum: bool,
    uncertain: bool,
    ranks: Vec<Rank>,
    at: String,
}
#[derive(Deserialize)]
struct Rank {
    name_key: Option<String>,
    name: String,
    min_reputation: i64,
}

struct Organization<'a> {
    name: &'a str,
    scores: Vec<&'a Score>,
}

fn organizations<'a>(
    scores: &'a [Score],
    labels: &'a Labels,
    guild: bool,
    query: &str,
) -> Vec<Organization<'a>> {
    let mut groups = HashMap::<&str, Vec<&Score>>::new();
    for score in scores {
        if score.guild == guild {
            groups.entry(&score.organization).or_default().push(score);
        }
    }
    let mut organizations = Vec::new();
    for mut scores in groups.into_values() {
        scores.sort_by_key(|s| &s.scope);
        let first = scores
            .iter()
            .copied()
            .find(|s| s.name_key.is_some())
            .unwrap_or(scores[0]);
        let name = labels.localized(&first.name, "", first.name_key.as_deref());
        if query.is_empty()
            || name.to_lowercase().contains(query)
            || scores
                .iter()
                .any(|s| labels.matches(&s.name, query) || labels.matches(&s.scope, query))
        {
            organizations.push(Organization { name, scores });
        }
    }
    organizations.sort_by_key(|org| (org.name.to_lowercase(), &org.scores[0].organization));
    organizations
}

fn position(points: i64, ranks: &[Rank]) -> (Option<&Rank>, Option<(&Rank, f32)>) {
    let idx = ranks.partition_point(|r| r.min_reputation <= points);
    let Some(i) = idx.checked_sub(1) else {
        return (None, None);
    };
    let current = &ranks[i];
    let next = ranks.get(idx).map(|r| {
        let fraction = (points - current.min_reputation) as f32
            / (r.min_reputation - current.min_reputation) as f32;
        (r, fraction)
    });
    (Some(current), next)
}

fn milestones(points: i64, ranks: &[Rank]) -> (usize, usize) {
    // Both catalogues sort by threshold. Zero is the starting rank, not a promotion.
    let mut reached = 0;
    let mut total = 0;
    let mut previous = 0;
    for rank in ranks {
        if rank.min_reputation > previous {
            previous = rank.min_reputation;
            total += 1;
            if points >= previous {
                reached += 1;
            }
        }
    }
    (reached, total)
}

fn segment_fill(index: usize, reached: usize, progress: f32) -> f32 {
    match index.cmp(&reached) {
        std::cmp::Ordering::Less => 1.,
        std::cmp::Ordering::Equal => progress,
        std::cmp::Ordering::Greater => 0.,
    }
}

fn milestone_bar(reached: usize, total: usize, progress: f32) -> Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .w_full()
        .child(
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .children((0..total).map(|index| {
                    let fill = segment_fill(index, reached, progress);
                    div()
                        .flex_1()
                        .h(px(7.))
                        .rounded_full()
                        .bg(rgb(0x35465c))
                        .when(fill > 0., |segment| {
                            segment.child(
                                div()
                                    .h_full()
                                    .w(relative(fill))
                                    .rounded_full()
                                    .bg(rgb(if index < reached { 0x51d4ca } else { 0x63bdf5 })),
                            )
                        })
                })),
        )
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::BOLD)
                .text_color(rgb(HEADING))
                .child(format!("{reached} / {total}")),
        )
}

fn date(at: &str) -> String {
    at.parse::<jiff::Timestamp>()
        .map(|t| {
            t.to_zoned_datetime(jiff::tz::TimeZone::system())
                .strftime("%d/%m/%Y à %H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

pub struct Reputations {
    data: Entity<Corporation>,
    member_filter: Entity<InputState>,
    org_filter: Entity<InputState>,
    selected: String,
    owner: String,
    status: String,
    folder: Option<String>,
    task: Option<Task<()>>,
    updates: Option<Task<()>>,
}

impl Reputations {
    pub fn new(data: Entity<Corporation>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let member_filter =
            cx.new(|cx| InputState::new(window, cx).placeholder("Rechercher un membre…"));
        let org_filter = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Rechercher une faction ou une guilde…")
        });
        for input in [&member_filter, &org_filter] {
            cx.subscribe(input, |_, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify()
                }
            })
            .detach();
        }
        cx.observe(&data, |_, _, cx| cx.notify()).detach();
        Self {
            data,
            member_filter,
            org_filter,
            selected: String::new(),
            owner: String::new(),
            folder: None,
            task: None,
            updates: None,
            status: "Dossier de jeu non configuré".into(),
        }
    }

    pub fn watch(
        &mut self,
        api: Arc<Authenticated>,
        endpoint: String,
        member: Member,
        folder: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.owner == member.id && self.folder == folder {
            return;
        }
        self.owner = member.id.clone();
        self.selected = member.id.clone();
        self.folder = folder.clone();
        self.task = None;
        self.updates = None;
        self.data.update(cx, |data, cx| {
            data.reputation_labels = Labels::default();
            cx.notify();
        });
        self.status = "Dossier de jeu non configuré".into();
        cx.notify();
        let Some(folder) = folder else { return };
        self.status = "Analyse des journaux…".into();
        let (tx, rx) = async_channel::unbounded();
        self.updates = Some(cx.spawn(async move |view, cx| {
            while let Ok(update) = rx.recv().await {
                if view
                    .update(cx, |this, cx| {
                        match update {
                            sync::Update::Status(s) => this.status = s,
                            sync::Update::Labels(labels) => this.data.update(cx, |data, cx| {
                                data.reputation_labels = labels;
                                cx.notify();
                            }),
                            sync::Update::Changed => this
                                .data
                                .update(cx, |d, cx| d.invalidate(&["reputations".into()], cx)),
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
        self.task = Some(cx.spawn(async move |view, cx| {
            let mut worker = sync::Worker::new(api, endpoint, member, folder, tx);
            loop {
                let Ok(missing) = view.read_with(cx, |this, cx| {
                    let data = this.data.read(cx);
                    !data.reading
                        && data.error.is_none()
                        && data.reputations.as_ref().is_some_and(|profiles| {
                            !profiles.rows.iter().any(|p| p.member_id == this.owner)
                        })
                }) else {
                    break;
                };
                worker = cx
                    .background_spawn(async move {
                        worker.tick(missing);
                        worker
                    })
                    .await;
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(30))
                    .await;
            }
        }));
    }

    fn organization(labels: &Labels, org: Organization<'_>) -> Div {
        let mut header = div()
            .flex()
            .items_center()
            .gap_3()
            .child(logos::badge(&org.scores[0].name, org.name))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(HEADING))
                    .child(org.name.to_owned()),
            );
        let multiple = org.scores.len() > 1;
        if !multiple {
            header = header.child(Self::scope(labels, org.scores[0]));
        }
        let mut panel = card().p_3().gap_2().child(header);
        for (index, score) in org.scores.into_iter().enumerate() {
            if index > 0 {
                panel = panel.child(div().h(px(1.)).bg(rgb(TABLE_HEAD)));
            }
            panel = panel.child(Self::score(labels, score, multiple));
        }
        panel
    }

    fn scope(labels: &Labels, s: &Score) -> Div {
        let scope = match labels.display(&s.scope, &s.scope) {
            "Guild" => "Guilde",
            "FactionReputation" => "Faction",
            "BountyHunter_BountyHuntersGuild" => "Chasse à la prime",
            other => other,
        };
        muted(scope.to_owned())
    }

    fn score(labels: &Labels, s: &Score, show_scope: bool) -> Div {
        let mut row = div().flex().flex_col().gap_2();
        if show_scope {
            row = row.child(Self::scope(labels, s));
        }
        if let Some(points) = s.points {
            let (rank, next) = position(points, &s.ranks);
            let label = rank
                .map(|r| labels.localized(&r.name, &s.scope, r.name_key.as_deref()))
                .unwrap_or("Rang inconnu");
            let kind = if s.minimum {
                "Minimum connu"
            } else {
                "Estimation"
            };
            row = row.child(
                div()
                    .flex()
                    .justify_between()
                    .gap_2()
                    .child(label.to_owned())
                    .child(
                        div()
                            .text_color(rgb(0xf4bc65))
                            .child(format!("{kind} · {points} REP")),
                    ),
            );
            let (reached, total) = milestones(points, &s.ranks);
            if total > 0 {
                let progress = next
                    .filter(|(target, _)| target.min_reputation > 0)
                    .map_or(0., |(_, fraction)| fraction);
                row = row.child(milestone_bar(reached, total, progress));
            }
            if let Some((target, fraction)) = next {
                row = row.child(muted(format!(
                    "{} % vers {} · {} REP restantes",
                    (fraction * 100.).floor() as i32,
                    labels.localized(&target.name, &s.scope, target.name_key.as_deref()),
                    target.min_reputation - points,
                )));
            }
        } else {
            row = row.child(muted(
                "Rang inconnu · activité détectée sans gain chiffré exploitable",
            ));
        }
        row.child(muted(format!(
            "Dernière activité le {}{}",
            date(&s.at),
            if s.uncertain {
                " · données partielles"
            } else {
                ""
            }
        )))
    }
}

impl Render for Reputations {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let data = self.data.read(cx);
        let members = data
            .members
            .as_ref()
            .map(|m| m.rows.as_slice())
            .unwrap_or_default();
        let filter = self.member_filter.read(cx).value().trim().to_lowercase();
        let query = self.org_filter.read(cx).value().trim().to_lowercase();
        let selected = members.iter().find(|m| m.id == self.selected);
        let profile = data
            .reputations
            .as_ref()
            .and_then(|r| r.rows.iter().find(|p| p.member_id == self.selected));
        let now = jiff::Timestamp::now();
        let mut list = div()
            .id("rep-members")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        let mut found = false;
        for (i, m) in members.iter().enumerate().filter(|(_, m)| {
            m.display_name.to_lowercase().contains(&filter)
                || m.handle.to_lowercase().contains(&filter)
        }) {
            found = true;
            let id = m.id.clone();
            list = list.child(
                div()
                    .id(("rep-member", i))
                    .flex()
                    .items_center()
                    .p_3()
                    .gap_2()
                    .rounded_md()
                    .cursor_pointer()
                    .when(id == self.selected, |row| row.bg(rgb(TABLE_HEAD)))
                    .hover(|row| row.bg(rgb(0x243751)))
                    .child(
                        div()
                            .size(px(8.))
                            .rounded_full()
                            .bg(rgb(presence_color(&m.presence_at, now))),
                    )
                    .child(div().truncate().child(m.display_name.clone()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected = id.clone();
                        cx.notify();
                    })),
            );
        }
        if !found {
            list = list.child(muted("Aucun membre trouvé"));
        }
        let mut details = div()
            .id("rep-detail")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::BOLD)
                    .child(selected.map(|m| m.display_name.clone()).unwrap_or_default()),
            );
        if let Some(p) = profile {
            details = details.child(muted(
                "Les réputations sont estimées à partir des missions trouvées dans les journaux du jeu. Cette estimation peut être imprécise.",
            ));
            for guild in [true, false] {
                let labels = &data.reputation_labels;
                let groups = organizations(&p.scores, labels, guild, &query);
                let mut group = div().flex().flex_col().gap_2().mt_4().child(
                    div()
                        .text_color(rgb(0x51d4ca))
                        .font_weight(FontWeight::BOLD)
                        .child(format!(
                            "{} · {}",
                            if guild { "Guildes" } else { "Factions" },
                            groups.len()
                        )),
                );
                if groups.is_empty() {
                    group = group.child(muted(if query.is_empty() {
                        "Aucune activité détectée"
                    } else {
                        "Aucun résultat"
                    }));
                }
                details = details.child(
                    group.children(
                        groups
                            .into_iter()
                            .map(|org| Self::organization(labels, org)),
                    ),
                );
            }
        } else {
            details = details.child(muted(if data.reading {
                "Chargement des réputations…"
            } else if data.reputations.is_none() || data.error.is_some() {
                "Les réputations sont momentanément indisponibles."
            } else if self.selected == self.owner {
                "Aucun historique reçu par le serveur pour ton compte. Consulte l’état de l’analyse sous la liste des membres."
            } else {
                "Ce membre n’a pas encore synchronisé de missions depuis son poste. Son profil apparaîtra automatiquement après son premier envoi."
            }));
        }
        div()
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .gap_3()
            .children(
                data.error
                    .iter()
                    .map(|e| data_error("reputations-error", e.clone())),
            )
            .child(
                div()
                    .flex()
                    .gap_3()
                    .flex_1()
                    .min_h_0()
                    .child(
                        card()
                            .w(relative(0.30))
                            .min_w(px(190.))
                            .child(Input::new(&self.member_filter).w_full())
                            .child(list)
                            .child(muted(format!("Mon poste · {}", self.status)).text_sm()),
                    )
                    .child(
                        card()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.org_filter).w_full())
                            .child(details),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Labels, Rank, Score, milestones, organizations, position, segment_fill};

    #[test]
    fn groups_visible_progress_by_organization_and_searches_localized_names() {
        let root = tempfile::tempdir().unwrap();
        let locale = root.path().join("LIVE/data/Localization/english");
        std::fs::create_dir_all(&locale).unwrap();
        std::fs::write(
            locale.join("global.ini"),
            "HURSTON_RepUI_Name=Transport local\n",
        )
        .unwrap();
        let mut labels = Labels::default();
        assert!(labels.refresh(root.path()));
        let score = |org: &str, scope: &str| Score {
            organization: org.into(),
            name_key: (scope == "Hauling").then(|| "@Hurston_RepUI_Name".into()),
            name: "Transport".into(),
            scope: scope.into(),
            guild: scope == "Guild",
            points: Some(50),
            minimum: false,
            uncertain: false,
            ranks: vec![],
            at: String::new(),
        };
        let scores = [
            score("one", "Hauling"),
            score("one", "Affinity"),
            score("two", "Affinity"),
            score("one", "FactionReputation"),
            score("three", "Guild"),
        ];
        for query in ["local", "hauling"] {
            let groups = organizations(&scores, &labels, false, query);
            assert_eq!(groups.len(), 1);
            assert_eq!(groups[0].name, "Transport local");
            let scopes: Vec<_> = groups[0].scores.iter().map(|s| s.scope.as_str()).collect();
            assert_eq!(scopes, ["Affinity", "FactionReputation", "Hauling"]);
        }
        for query in ["", "transport", "affinity"] {
            let groups = organizations(&scores, &labels, false, query);
            assert_eq!(groups.len(), 2);
            assert_eq!(groups[0].scores.len(), 1);
            assert_eq!(groups[0].scores[0].scope, "Affinity");
        }
        assert_eq!(organizations(&scores, &labels, true, "").len(), 1);
    }

    #[test]
    fn segments_count_distinct_positive_thresholds_including_the_last() {
        let ranks = [-100, 0, 350, 750, 750, 1650, 4800, 10250, 21150].map(|n| Rank {
            name_key: None,
            name: n.to_string(),
            min_reputation: n,
        });
        assert_eq!(milestones(0, &[]), (0, 0));
        assert_eq!(milestones(100, &ranks[..2]), (0, 0));
        assert_eq!(milestones(-50, &ranks), (0, 6));
        assert_eq!(milestones(0, &ranks), (0, 6));
        assert_eq!(milestones(349, &ranks), (0, 6));
        assert_eq!(milestones(350, &ranks), (1, 6));
        assert_eq!(milestones(4800, &ranks), (4, 6));
        assert_eq!(milestones(21150, &ranks), (6, 6));
        assert_eq!(milestones(30000, &ranks), (6, 6));
    }

    #[test]
    fn only_the_current_segment_uses_progress_between_thresholds() {
        let ranks = [0, 200, 500, 950].map(|n| Rank {
            name_key: None,
            name: n.to_string(),
            min_reputation: n,
        });
        let fills = |points| {
            let (reached, total) = milestones(points, &ranks);
            let progress = position(points, &ranks)
                .1
                .map_or(0., |(_, fraction)| fraction);
            (0..total)
                .map(|index| segment_fill(index, reached, progress))
                .collect::<Vec<_>>()
        };
        assert_eq!(fills(50), [0.25, 0., 0.]);
        assert_eq!(fills(200), [1., 0., 0.]);
        assert_eq!(fills(350), [1., 0.5, 0.]);
        assert_eq!(fills(950), [1., 1., 1.]);
    }

    #[test]
    fn rank_uses_ladder_thresholds() {
        let ranks = [-1000, 0, 9000, 27000].map(|n| Rank {
            name_key: None,
            name: n.to_string(),
            min_reputation: n,
        });
        assert_eq!(position(12600, &ranks).1.unwrap().1, 0.2);
        assert!(position(-1001, &ranks).0.is_none());
        assert!(position(27000, &ranks).1.is_none());
        assert_eq!(position(0, &ranks).0.unwrap().min_reputation, 0);
    }
}
