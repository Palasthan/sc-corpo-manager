use std::borrow::Cow;

use gpui_kit::{
    assets::{AllAssets, Assets, IconName, icon_assets},
    component::{
        Icon,
        button::{Button, ButtonVariants},
    },
    prelude::FluentBuilder,
    *,
};

use crate::{Page, Shell, corporation::Corporation, theme};

icon_assets!(
    AppIcons,
    [
        LayoutGrid,
        House,
        Users,
        Award,
        Rocket,
        CalendarDays,
        Newspaper,
        Coins,
        Factory,
        Boxes,
        Recycle,
        Cpu,
        Shield,
        Settings,
        SquarePen,
    ]
);

pub(super) const MONITOR_ACTIVITY: &str = "icons/monitor-activity.svg";
pub(super) struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == MONITOR_ACTIVITY {
            return Ok(Some(Cow::Borrowed(include_bytes!(
                "../assets/monitor-activity.svg"
            ))));
        }
        if let Some(icon) = AppIcons.load(path)? {
            return Ok(Some(icon));
        }
        if let Ok(Some(asset)) = Assets.load(path) {
            return Ok(Some(asset));
        }
        AllAssets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = Assets.list(path)?;
        paths.extend(AppIcons.list(path)?);
        paths.extend(AllAssets.list(path)?);
        if MONITOR_ACTIVITY.starts_with(path) {
            paths.push(MONITOR_ACTIVITY.into());
        }
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

impl Page {
    const DOCK: [(Self, &'static str, IconName); 14] = [
        (Self::Dashboard, "Tableau de bord", IconName::LayoutGrid),
        (Self::Hangar, "Mon hangar", IconName::House),
        (Self::Members, "Membres", IconName::Users),
        (Self::Reputations, "Réputations", IconName::Award),
        (Self::Fleet, "Flotte", IconName::Rocket),
        (Self::Planning, "Planning", IconName::CalendarDays),
        (Self::News, "News", IconName::Newspaper),
        (Self::Tricount, "Tricount", IconName::Coins),
        (Self::Refinery, "Fonderie", IconName::Factory),
        (Self::Stock, "Stockage", IconName::Boxes),
        (Self::Salvage, "Salvage", IconName::Recycle),
        (Self::Blueprints, "Blueprints", IconName::Cpu),
        (Self::Moderation, "Modération", IconName::Shield),
        (Self::Settings, "Paramètres", IconName::Settings),
    ];

    pub(super) fn dock_entries() -> impl Iterator<Item = (Self, &'static str, IconName)> {
        Self::dock_entries_for(false)
    }

    pub(super) fn dock_entries_for(
        can_moderate: bool,
    ) -> impl Iterator<Item = (Self, &'static str, IconName)> {
        Self::DOCK
            .into_iter()
            .filter(move |(page, _, _)| page.is_available_for(can_moderate))
    }

    pub(super) fn title(self) -> &'static str {
        Self::DOCK
            .iter()
            .find(|(page, _, _)| *page == self)
            .unwrap()
            .1
    }

    fn count(self, data: &Corporation) -> Option<usize> {
        match self {
            Self::Members => Some(data.members.as_ref()?.rows.len()),
            Self::Fleet => Some(data.ships.as_ref()?.rows.len()),
            Self::Planning => {
                let now = jiff::Timestamp::now();
                Some(
                    data.operations
                        .as_ref()?
                        .rows
                        .iter()
                        .filter(|op| op.upcoming(now))
                        .count(),
                )
            }
            _ => None,
        }
    }
}

fn logo(expanded: bool, accent: u32) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .gap_2()
        .h(px(48.))
        .flex_shrink_0()
        .child(
            div()
                .font_family("Orbitron")
                .font_weight(FontWeight::BOLD)
                .text_color(rgb(accent))
                .text_size(px(18.))
                .child(if expanded { "CORPO" } else { "CM" }),
        )
        .when(expanded, |brand| {
            brand.child(theme::heading("Manager").text_sm())
        })
}

impl Shell {
    pub(super) fn dock(&self, rail: Pixels, cx: &mut Context<Self>) -> impl IntoElement {
        let expanded = rail > px(theme::COMPACT_RAIL);
        let accent = self.account.read(cx).accent().color();
        let can_moderate = self.can_moderate(cx);
        let data = self.corporation.as_ref().map(|entity| entity.read(cx));
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .h_full()
            .w(rail)
            .bg(rgba(0x0a1020eb))
            .border_r_1()
            .border_color(rgba(theme::BORDER))
            .p_2()
            .gap_1()
            .child(logo(expanded, accent))
            .children(
                Page::dock_entries_for(can_moderate).flat_map(|(page, label, icon)| {
                    let active = self.page == page;
                    let settings = page == Page::Settings;
                    let count = data.filter(|_| expanded).and_then(|data| page.count(data));
                    let row = div()
                        .flex()
                        .w_full()
                        .items_center()
                        .when(expanded && !settings, |row| row.px_3().gap_3())
                        .when(!expanded || settings, |row| row.justify_center().gap_2())
                        .child(Icon::new(icon).size(px(19.)).text_color(rgb(if active {
                            accent
                        } else {
                            0x879dbc
                        })))
                        .when(expanded, |row| {
                            row.child(
                                div()
                                    .font_family("Rajdhani")
                                    .font_weight(FontWeight::BOLD)
                                    .text_size(px(16.))
                                    .text_color(rgb(if active {
                                        theme::HEADING
                                    } else {
                                        theme::TEXT
                                    }))
                                    .child(label),
                            )
                        })
                        .when_some(count, |row, count| {
                            row.child(
                                div()
                                    .ml_auto()
                                    .min_w(px(25.))
                                    .px_1()
                                    .rounded_full()
                                    .text_center()
                                    .text_size(px(12.))
                                    .line_height(px(19.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .bg(rgba(if active {
                                        (accent << 8) | 0x24
                                    } else {
                                        0x859ec21c
                                    }))
                                    .text_color(rgb(if active { accent } else { theme::MUTED }))
                                    .child(count.to_string()),
                            )
                        });
                    let item = div()
                        .when(!settings, |item| item.flex_1().min_h_0())
                        .when(settings, |item| {
                            item.h(px(40.)).flex_shrink_0().my_2().mx(px(if expanded {
                                12.
                            } else {
                                3.
                            }))
                        })
                        .child(
                            Button::new(("dock", page as usize))
                                .ghost()
                                .toggled(active)
                                .accessibility_label(label)
                                .when(!expanded, |button| button.tooltip(label))
                                .size_full()
                                .p_0()
                                .rounded(px(11.))
                                .when(settings, |button| {
                                    button
                                        .rounded_full()
                                        .border_1()
                                        .border_color(rgba(theme::BORDER))
                                        .bg(rgb(0x192438))
                                })
                                .when(active, |button| {
                                    button
                                        .bg(rgba((accent << 8) | 0x1e))
                                        .border_1()
                                        .border_color(rgba((accent << 8) | 0x52))
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.navigate(page, window, cx)
                                }))
                                .child(row),
                        );
                    #[cfg(windows)]
                    let update = settings
                        .then(|| self.update_dock(expanded, cx))
                        .flatten()
                        .map(|b| div().flex_shrink_0().child(b));
                    #[cfg(not(windows))]
                    let update: Option<Div> = None;
                    update.into_iter().chain(std::iter::once(item))
                }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{AppAssets, AssetSource, IconName, Page};
    #[test]
    fn navigation_icons_are_bundled_alongside_component_icons() {
        assert!(AppAssets.load(super::MONITOR_ACTIVITY).unwrap().is_some());
        for (_, label, icon) in Page::DOCK {
            assert!(AppAssets.load(&icon.path()).unwrap().is_some(), "{label}");
        }
        for icon in [IconName::Check, IconName::Delete, IconName::SquarePen] {
            assert!(AppAssets.load(&icon.path()).unwrap().is_some(), "{icon:?}");
        }
        for name in ["megaphone", "swords", "skull", "flame", "crown"] {
            let path = format!("icons/{name}.svg");
            assert!(AppAssets.load(&path).unwrap().is_some(), "{path}");
        }
    }
}
