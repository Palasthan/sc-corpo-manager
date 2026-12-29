use std::{borrow::Cow, io, path::PathBuf};

use corpo_core::storage::{read_json, write_json};
use gpui_kit::{
    assets::IconName,
    component::button::{Button, ButtonVariants},
    *,
};
use serde::{Deserialize, Serialize};

pub const BACKGROUND: u32 = 0x090f18;
pub const CARD: u32 = 0x141e2bf5;
pub const BORDER: u32 = 0xa3c4e42e;
pub const TEXT: u32 = 0xd3deeb;
pub const HEADING: u32 = 0xf5f9ff;
pub const MUTED: u32 = 0x9dafc5;

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Accent {
    #[default]
    Cyan,
    Amber,
    Violet,
    Green,
    Pink,
    Red,
}

impl Accent {
    pub const ALL: [Self; 6] = [
        Self::Cyan,
        Self::Amber,
        Self::Violet,
        Self::Green,
        Self::Pink,
        Self::Red,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Cyan => "Cyan (défaut)",
            Self::Amber => "Ambre",
            Self::Violet => "Violet",
            Self::Green => "Vert",
            Self::Pink => "Rose",
            Self::Red => "Rouge",
        }
    }

    pub fn color(self) -> u32 {
        match self {
            Self::Cyan => 0x51d8e6,
            Self::Amber => 0xffb020,
            Self::Violet => 0xae95ff,
            Self::Green => 0x3ddc97,
            Self::Pink => 0xff5da2,
            Self::Red => 0xff5d6c,
        }
    }

    pub fn complementary_color(self) -> u32 {
        let color = self.color();
        let red = (color >> 16) & 0xff;
        let green = (color >> 8) & 0xff;
        let blue = color & 0xff;
        // Rotate the hue by 180° while keeping saturation and brightness.
        let sum = red.max(green).max(blue) + red.min(green).min(blue);
        ((sum - red) << 16) | ((sum - green) << 8) | (sum - blue)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationPosition {
    #[default]
    TopRight,
    BottomRight,
    TopLeft,
    BottomLeft,
}

impl NotificationPosition {
    pub const ALL: [Self; 4] = [
        Self::TopRight,
        Self::BottomRight,
        Self::TopLeft,
        Self::BottomLeft,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::TopRight => "Haut droite",
            Self::BottomRight => "Bas droite",
            Self::TopLeft => "Haut gauche",
            Self::BottomLeft => "Bas gauche",
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotificationSettings {
    pub popup_enabled: bool,
    pub sound_enabled: bool,
    pub position: NotificationPosition,
    pub duration_secs: u8,
    pub disabled_types: Vec<String>,
}

impl Default for NotificationSettings {
    fn default() -> Self {
        Self {
            popup_enabled: true,
            sound_enabled: true,
            position: NotificationPosition::TopRight,
            duration_secs: 6,
            disabled_types: Vec::new(),
        }
    }
}

impl NotificationSettings {
    pub const DURATIONS: [u8; 6] = [3, 5, 6, 8, 10, 12];

    pub fn clamped_duration_secs(&self) -> u8 {
        self.duration_secs.clamp(3, 12)
    }

    pub fn is_type_enabled(&self, category: &str) -> bool {
        !self.disabled_types.iter().any(|item| item == category)
    }

    pub fn set_type_enabled(&mut self, category: &str, enabled: bool) {
        if enabled {
            self.disabled_types.retain(|item| item != category);
        } else if !self.disabled_types.iter().any(|item| item == category) {
            self.disabled_types.push(category.to_owned());
        }
    }
}

// Increment only when all members need a new full scan, independently of app releases.
const BLUEPRINT_HISTORY_GENERATION: u32 = 1;

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub accent: Accent,
    pub endpoint: String,
    pub detect_blueprints: bool,
    pub blueprint_history_generation: u32,
    pub blueprint_history_scanned:
        std::collections::BTreeMap<String, std::collections::BTreeSet<String>>,
    pub use_telemetry: bool,
    pub share_incapacitation: bool,
    pub share_death: bool,
    pub show_intro_videos: bool,
    pub download_updates: bool,
    pub install_on_exit: bool,
    pub animate_background: bool,
    pub notifications: NotificationSettings,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            accent: Accent::default(),
            endpoint: String::new(),
            detect_blueprints: true,
            blueprint_history_generation: 0,
            blueprint_history_scanned: Default::default(),
            use_telemetry: true,
            share_incapacitation: true,
            share_death: true,
            show_intro_videos: false,
            download_updates: true,
            install_on_exit: true,
            animate_background: true,
            notifications: NotificationSettings::default(),
        }
    }
}

impl Preferences {
    pub fn needs_blueprint_history(&self, member_id: &str) -> bool {
        self.blueprint_history_generation < BLUEPRINT_HISTORY_GENERATION
            || !self
                .blueprint_history_scanned
                .get(&self.endpoint)
                .is_some_and(|members| members.contains(member_id))
    }

    pub fn mark_blueprint_history(&mut self, member_id: &str) {
        if self.blueprint_history_generation < BLUEPRINT_HISTORY_GENERATION {
            self.blueprint_history_scanned.clear();
            self.blueprint_history_generation = BLUEPRINT_HISTORY_GENERATION;
        }
        self.blueprint_history_scanned
            .entry(self.endpoint.clone())
            .or_default()
            .insert(member_id.to_owned());
    }

    pub fn directory() -> io::Result<PathBuf> {
        std::env::var_os("LOCALAPPDATA")
            .filter(|path| !path.is_empty())
            .map(|path| PathBuf::from(path).join("CorpoManagerGPUI"))
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "LOCALAPPDATA est introuvable."))
    }

    fn path() -> io::Result<PathBuf> {
        Ok(Self::directory()?.join("preferences.json"))
    }

    pub fn load() -> io::Result<Self> {
        Ok(read_json(&Self::path()?)?.unwrap_or_default())
    }

    pub fn save(&self) -> io::Result<()> {
        write_json(&Self::path()?, self)
    }
}

#[cfg(test)]
mod tests {
    use super::Preferences;

    #[test]
    fn previous_scan_does_not_skip_the_new_scan_for_any_member() {
        let mut prefs: Preferences = serde_json::from_value(serde_json::json!({
            "endpoint": "first",
            "blueprint_history_scanned": {"first": ["pilot", "other"], "second": ["pilot"]}
        }))
        .unwrap();
        assert!(prefs.needs_blueprint_history("pilot"));
        prefs.mark_blueprint_history("pilot");

        let mut restored: Preferences =
            serde_json::from_value(serde_json::to_value(prefs).unwrap()).unwrap();
        assert!(!restored.needs_blueprint_history("pilot"));
        assert!(restored.needs_blueprint_history("other"));
        restored.mark_blueprint_history("other");
        assert!(!restored.needs_blueprint_history("pilot"));
        assert!(!restored.needs_blueprint_history("other"));
        restored.endpoint = "second".into();
        assert!(restored.needs_blueprint_history("pilot"));
    }

    #[test]
    fn full_blueprint_scan_is_once_per_backend_and_member() {
        for mut prefs in [
            Preferences::default(),
            serde_json::from_str(r#"{"detect_blueprints":true}"#).unwrap(),
        ] {
            assert!(prefs.needs_blueprint_history("pilot"));
            prefs.mark_blueprint_history("pilot");
            let mut restored: Preferences =
                serde_json::from_value(serde_json::to_value(prefs).unwrap()).unwrap();
            assert!(!restored.needs_blueprint_history("pilot"));
            assert!(restored.needs_blueprint_history("other"));
            restored.endpoint = "other".into();
            assert!(restored.needs_blueprint_history("pilot"));
        }
    }

    #[test]
    fn animation_preferences_default_for_new_and_existing_profiles_and_round_trip() {
        let previous: Preferences = serde_json::from_str(r#"{"detect_blueprints":false}"#).unwrap();
        for prefs in [Preferences::default(), previous.clone()] {
            assert!(!prefs.show_intro_videos);
            assert!(prefs.download_updates && prefs.install_on_exit);
            assert!(prefs.animate_background);
            assert!(prefs.use_telemetry);
            assert!(prefs.share_incapacitation);
            assert!(prefs.share_death);
            assert!(prefs.notifications.popup_enabled);
            assert!(prefs.notifications.sound_enabled);
            assert_eq!(prefs.notifications.duration_secs, 6);
            assert!(prefs.notifications.is_type_enabled("planning_invite"));
        }
        let mut notifications = previous.notifications.clone();
        notifications.popup_enabled = false;
        notifications.position = super::NotificationPosition::BottomLeft;
        notifications.duration_secs = 10;
        notifications.set_type_enabled("tricount_entry", false);
        let changed = Preferences {
            share_incapacitation: false,
            show_intro_videos: true,
            animate_background: false,
            use_telemetry: false,
            notifications,
            ..previous
        };
        let restored: Preferences =
            serde_json::from_slice(&serde_json::to_vec(&changed).unwrap()).unwrap();
        assert!(restored.show_intro_videos);
        assert!(!restored.animate_background);
        assert!(!restored.use_telemetry);
        assert!(!restored.detect_blueprints);
        assert!(!restored.share_incapacitation);
        assert!(restored.share_death);
        assert!(!restored.notifications.popup_enabled);
        assert_eq!(
            restored.notifications.position,
            super::NotificationPosition::BottomLeft
        );
        assert_eq!(restored.notifications.duration_secs, 10);
        assert!(!restored.notifications.is_type_enabled("tricount_entry"));
        assert!(restored.notifications.is_type_enabled("planning_invite"));
    }
}

pub fn load_fonts(cx: &App) -> Result<()> {
    let fonts: [&[u8]; 3] = [
        include_bytes!("../assets/fonts/Orbitron.ttf"),
        include_bytes!("../assets/fonts/Rajdhani-Medium.ttf"),
        include_bytes!("../assets/fonts/Rajdhani-Bold.ttf"),
    ];
    cx.text_system()
        .add_fonts(fonts.into_iter().map(Cow::Borrowed).collect())
}

pub fn style_controls(accent: Accent, cx: &mut App) {
    use gpui_kit::component::theme::Theme;
    Theme::update(cx, |theme| {
        theme.font_family = "Segoe UI".into();
        theme.radius = px(8.);
        let colors = &mut theme.colors;
        colors.background = rgb(0x101925).into();
        colors.foreground = rgb(TEXT).into();
        colors.muted_foreground = rgb(MUTED).into();
        colors.border = rgb(0x304052).into();
        colors.input = rgb(0x415469).into();
        colors.popover = rgb(0x192534).into();
        colors.popover_foreground = rgb(HEADING).into();
        colors.secondary = rgb(0x243447).into();
        colors.secondary_hover = rgb(0x30465c).into();
        colors.secondary_active = rgb(0x384f68).into();
        colors.secondary_foreground = rgb(HEADING).into();
        colors.primary = rgb(accent.color()).into();
        colors.ring = colors.primary;
        colors.primary_foreground = rgb(BACKGROUND).into();
        colors.primary_hover = colors.primary;
        colors.primary_hover.l += 0.07;
        colors.primary_active = colors.primary;
        colors.primary_active.l -= 0.05;
        colors.button_primary = colors.primary;
        colors.button_primary_foreground = colors.primary_foreground;
        colors.button_primary_hover = colors.primary_hover;
        colors.button_primary_active = colors.primary_active;
    });
}

pub fn heading(label: impl Into<SharedString>) -> Div {
    div()
        .font_family("Segoe UI")
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(HEADING))
        .child(label.into())
}

pub const TABLE_HEAD: u32 = 0x1e2d40;

pub fn delete_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    let label = label.into();
    Button::new(id)
        .danger()
        .icon(IconName::Delete)
        .accessibility_label(label.clone())
        .tooltip(label)
}

pub fn edit_button(id: impl Into<ElementId>, label: &'static str) -> Button {
    Button::new(id)
        .ghost()
        .icon(IconName::SquarePen)
        .accessibility_label(label)
        .tooltip(label)
}

pub fn tab(id: &'static str, label: &'static str, active: bool, accent: u32) -> Button {
    use gpui_kit::prelude::FluentBuilder;
    Button::new(id)
        .ghost()
        .accessibility_label(label)
        .toggled(active)
        .h(px(36.))
        .px_3()
        .py_0()
        .rounded(px(9.))
        .border_1()
        .border_color(rgba(BORDER))
        .bg(rgba(CARD))
        .when(active, |button| {
            button
                .bg(rgba((accent << 8) | 0x22))
                .border_color(rgba((accent << 8) | 0x70))
        })
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(if active { accent } else { TEXT }))
                .child(label),
        )
}

pub fn card() -> Div {
    div()
        .flex()
        .flex_col()
        .gap_3()
        .p_4()
        .rounded(px(14.))
        .border_1()
        .border_color(rgba(BORDER))
        .bg(rgba(CARD))
}

pub const COMPACT_RAIL: f32 = 64.;

pub fn navigation_width(viewport: Pixels) -> Pixels {
    if viewport >= px(1240.) {
        px(220.)
    } else {
        px(COMPACT_RAIL)
    }
}

pub fn workspace_padding(viewport: Pixels) -> Pixels {
    if viewport - navigation_width(viewport) < px(1050.) {
        px(14.)
    } else {
        px(24.)
    }
}

pub fn workspace_width(viewport: Pixels) -> Pixels {
    viewport - navigation_width(viewport) - workspace_padding(viewport) * 2.
}

pub fn panel_columns(width: Pixels, panels: impl IntoIterator<Item = Div>) -> Div {
    let column = || div().flex().flex_col().min_w_0().gap_3();
    let panels = panels.into_iter().map(|panel| panel.flex_shrink_0());
    if width < px(980.) {
        return column().flex_shrink_0().children(panels);
    }

    let mut left = column().flex_1();
    let mut right = column().flex_1();
    for (index, panel) in panels.enumerate() {
        if index % 2 == 0 {
            left = left.child(panel);
        } else {
            right = right.child(panel);
        }
    }
    div()
        .flex()
        .flex_shrink_0()
        .items_start()
        .gap_3()
        .child(left)
        .child(right)
}
