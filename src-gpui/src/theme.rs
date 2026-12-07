use std::{borrow::Cow, io, path::PathBuf};

use corpo_core::storage::{read_json, write_json};
use gpui_kit::*;
use serde::{Deserialize, Serialize};

pub const BACKGROUND: u32 = 0x04070f;
pub const CARD: u32 = 0x0d162aab;
pub const BORDER: u32 = 0x5aaaff29;
pub const TEXT: u32 = 0xb8c7e0;
pub const HEADING: u32 = 0xeaf3ff;
pub const MUTED: u32 = 0x8296ba;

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
            Self::Cyan => 0x35c8ff,
            Self::Amber => 0xffb020,
            Self::Violet => 0x7c5cff,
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

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub accent: Accent,
    pub endpoint: String,
    pub detect_blueprints: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            accent: Accent::default(),
            endpoint: String::new(),
            detect_blueprints: true,
        }
    }
}

impl Preferences {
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

pub fn load_fonts(cx: &App) -> Result<()> {
    let fonts: [&[u8]; 3] = [
        include_bytes!("../assets/fonts/Orbitron.ttf"),
        include_bytes!("../assets/fonts/Rajdhani-Medium.ttf"),
        include_bytes!("../assets/fonts/Rajdhani-Bold.ttf"),
    ];
    cx.text_system()
        .add_fonts(fonts.into_iter().map(Cow::Borrowed).collect())
}

pub fn heading(label: impl Into<SharedString>) -> Div {
    div()
        .font_family("Orbitron")
        .font_weight(FontWeight::BOLD)
        .text_color(rgb(HEADING))
        .child(label.into())
}

pub fn card() -> Div {
    div()
        .flex()
        .flex_col()
        .gap_3()
        .p_4()
        .rounded_lg()
        .border_1()
        .border_color(rgba(BORDER))
        .bg(rgba(CARD))
}

pub fn panel_columns(width: Pixels, panels: impl IntoIterator<Item = Div>) -> Div {
    let column = || div().flex().flex_col().min_w_0().gap_3();
    let panels = panels.into_iter().map(|panel| panel.flex_shrink_0());
    if width < px(1050.0) {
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
