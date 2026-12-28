use gpui_kit::*;
use std::sync::{Arc, LazyLock};

const LIGHT: u32 = 0xd9e4ed;
const DARK: u32 = 0x0d1520;

struct Logo {
    name: &'static str,
    image: Arc<Image>,
    background: u32,
}

// The Wiki and SCMDB use different UUIDs for some organizations. Match the
// catalogue name before localization, and let GPUI cache the decoded image.
static LOGOS: LazyLock<Vec<Logo>> = LazyLock::new(|| {
    macro_rules! logo {
        ($name:literal, $format:ident, $file:literal, $background:expr) => {
            Logo {
                name: $name,
                image: Arc::new(Image::from_bytes(
                    ImageFormat::$format,
                    include_bytes!(concat!("../../assets/reputations/", $file)).to_vec(),
                )),
                background: $background,
            }
        };
    }
    vec![
        logo!(
            "Aciedo Communications",
            Svg,
            "aciedo-communications.svg",
            LIGHT
        ),
        logo!("Adagio Holdings", Png, "adagio.png", DARK),
        logo!("ArcCorp", Svg, "arccorp.svg", LIGHT),
        logo!(
            "Bounty Hunters Guild",
            Png,
            "bounty-hunters-guild.png",
            DARK
        ),
        logo!(
            "Civilian Defense Force",
            Svg,
            "civilian-defense-force.svg",
            LIGHT
        ),
        logo!("Covalex", Webp, "covalex.webp", DARK),
        logo!("Crusader Industries", Svg, "crusader-industries.svg", LIGHT),
        logo!("Eckhart Security", Png, "eckart.png", DARK),
        logo!("Foxwell Enforcement", Png, "foxwell-enforcement.png", LIGHT),
        logo!("FTL Courier", Webp, "ftl-courier.webp", LIGHT),
        logo!("Headhunters", Png, "headhunters.png", DARK),
        logo!("Hurston Dynamics", Svg, "hurston-dynamics.svg", DARK),
        logo!("InterSec Defense Solutions", Png, "intersec.png", DARK),
        logo!(
            "Interstellar Transport Guild",
            Png,
            "interstellar-transport-guild.png",
            DARK
        ),
        logo!(
            "Klescher Rehabilitation Facilities",
            Svg,
            "klescher-rehabilitation-facilities.svg",
            LIGHT
        ),
        logo!("Ling Family Hauling", Png, "ling-family-hauling.png", DARK),
        logo!("Mercenary Guild", Png, "mercenary-guild.png", LIGHT),
        logo!("microTech", Svg, "microtech.svg", LIGHT),
        logo!(
            "Northrock Service Group",
            Png,
            "northrock-service-group.png",
            LIGHT
        ),
        logo!(
            "Rayari Incorporated",
            Webp,
            "rayari-incorporated.webp",
            DARK
        ),
        logo!("Recco Battaglia", Png, "battaglia.png", DARK),
        logo!("Red Wind Linehaul", Png, "red-wind-linehaul.png", DARK),
        logo!(
            "Shubin Interstellar",
            Webp,
            "shubin-interstellar.webp",
            DARK
        ),
        logo!(
            "Unified Distribution Management",
            Png,
            "unified-distribution-management.png",
            DARK
        ),
        logo!(
            "United Resource Workers",
            Webp,
            "united-resource-workers.webp",
            DARK
        ),
        logo!(
            "United Wayfarers Club",
            Png,
            "united-wayfarers-club.png",
            DARK
        ),
        logo!("Vaughn", Png, "Vaughn.png", DARK),
        logo!("Wikelo Emporium", Png, "wikelo.png", DARK),
        logo!("Wildstar Racing", Svg, "wildstar-racing.svg", LIGHT),
    ]
});

fn find(name: &str) -> Option<&'static Logo> {
    LOGOS
        .iter()
        .find(|logo| logo.name.eq_ignore_ascii_case(name.trim()))
}

fn initials(name: &str) -> String {
    let mut letters = name
        .split_whitespace()
        .filter_map(|word| word.chars().find(|c| c.is_alphanumeric()))
        .take(2)
        .flat_map(char::to_uppercase)
        .take(2)
        .collect::<String>();
    if letters.is_empty() {
        letters.push('?');
    }
    letters
}

fn placeholder(letters: String) -> Div {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgb(crate::theme::TABLE_HEAD))
        .text_color(rgb(0x51d4ca))
        .text_sm()
        .font_weight(FontWeight::BOLD)
        .child(letters)
}

pub(super) fn badge(catalogue_name: &str, display_name: &str) -> Div {
    let frame = div()
        .size(px(42.))
        .flex_shrink_0()
        .rounded_md()
        .overflow_hidden();
    let letters = initials(display_name);
    let Some(logo) = find(catalogue_name) else {
        return frame.child(placeholder(letters));
    };
    frame.bg(rgb(logo.background)).p(px(3.)).child(
        img(logo.image.clone())
            .size_full()
            .object_fit(ObjectFit::Contain)
            .with_fallback(move || placeholder(letters.clone()).into_any_element()),
    )
}

#[cfg(test)]
mod tests {
    use super::{LOGOS, find, initials};
    use gpui_kit::SvgRenderer;
    use std::sync::Arc;

    #[test]
    fn embedded_logos_decode_with_gpui() {
        let renderer = SvgRenderer::new(Arc::new(crate::navigation::AppAssets));
        for logo in LOGOS.iter() {
            assert!(
                logo.image.to_image_data(renderer.clone()).is_ok(),
                "{}",
                logo.name
            );
        }
    }

    #[test]
    fn matches_only_known_organizations_and_uses_local_initials() {
        assert!(find("SHUBIN INTERSTELLAR").is_some());
        assert!(find("Red Wind Linehaul").is_some());
        assert!(find("Bounty Hunters Guild").is_some());
        assert!(find("Vaughn").is_some());
        assert!(find("Headhunters").is_some());
        assert!(find("Wikelo Emporium").is_some());
        assert!(find("Eckhart Security").is_some());
        assert!(find("Recco Battaglia").is_some());
        assert!(find("Adagio Holdings").is_some());
        assert!(find("InterSec Defense Solutions").is_some());
        assert!(find("Shubin").is_none());
        assert_eq!(initials("Équipe du Nord"), "ÉD");
        assert_eq!(initials("  Recco   Battaglia "), "RB");
        assert_eq!(initials(""), "?");
    }
}
