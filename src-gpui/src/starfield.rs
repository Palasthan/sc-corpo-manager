use std::{
    cell::Cell,
    f32::consts::TAU,
    hash::{BuildHasher, RandomState},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui_kit::*;
use image::{Frame, Rgba, RgbaImage};

use crate::theme::BACKGROUND;

const STAR_COUNT: usize = 240;

pub struct Starfield {
    clock: Rc<Cell<AnimationClock>>,
    random: RandomState,
    stars: Rc<[Star; STAR_COUNT]>,
    backdrop: Option<(Size<Pixels>, Arc<RenderImage>)>,
}

#[derive(Clone, Copy, Default)]
struct AnimationClock {
    elapsed: Duration,
    resumed_at: Option<Instant>,
}

impl AnimationClock {
    fn elapsed(self, now: Instant) -> Duration {
        self.elapsed + self.resumed_at.map_or(Duration::ZERO, |start| now - start)
    }

    fn set_running(&mut self, running: bool, now: Instant) -> bool {
        if running == self.resumed_at.is_some() {
            return false;
        }
        self.elapsed = self.elapsed(now);
        self.resumed_at = running.then_some(now);
        true
    }
}

impl Starfield {
    pub fn new() -> Self {
        let random = RandomState::new();
        let stars = Rc::new(std::array::from_fn(|index| Star::new(&random, index)));
        Self {
            clock: Rc::new(Cell::new(AnimationClock::default())),
            random,
            stars,
            backdrop: None,
        }
    }

    pub fn sync_animation(&self, window: &Window, enabled: bool) -> bool {
        let mut clock = self.clock.get();
        let changed = clock.set_running(enabled && can_animate(window), Instant::now());
        self.clock.set(clock);
        changed
    }

    pub fn render(&mut self, window: &mut Window, enabled: bool) -> impl IntoElement + use<> {
        self.sync_animation(window, enabled);
        let viewport = window.viewport_size();
        if viewport.width > px(0.0)
            && viewport.height > px(0.0)
            && self
                .backdrop
                .as_ref()
                .is_none_or(|(size, _)| *size != viewport)
        {
            if let Some((_, image)) = self.backdrop.take() {
                let _ = window.drop_image(image);
            }
            self.backdrop = Some((viewport, Arc::new(render_backdrop(viewport))));
        }

        let backdrop = self.backdrop.as_ref().map(|(_, image)| image.clone());
        let stars = self.stars.clone();
        let random = self.random.clone();
        let clock = self.clock.clone();
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                if let Some(image) = backdrop {
                    let _ = window.paint_image(bounds, bounds, 0.0.into(), image, 0, false);
                }
                let elapsed = clock.get().elapsed(Instant::now()).as_secs_f32();
                for (index, star) in stars.iter().enumerate() {
                    star.paint(index, &random, bounds, elapsed, window);
                }
                if clock.get().resumed_at.is_some() {
                    window.request_animation_frame();
                }
            },
        )
        .absolute()
        .inset_0()
        .size_full()
    }
}

#[cfg(windows)]
fn can_animate(window: &Window) -> bool {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, IsIconic};

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return false;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return false;
    };
    let hwnd = handle.hwnd.get() as _;
    // Both Win32 calls only query the state of the main window.
    unsafe { GetForegroundWindow() == hwnd && IsIconic(hwnd) == 0 }
}

#[cfg(not(windows))]
fn can_animate(window: &Window) -> bool {
    window.is_window_active() && window.is_visible()
}

struct Star {
    x: f32,
    y: f32,
    radius: f32,
    phase: f32,
    twinkle: f32,
    drift: f32,
    color: u32,
}

impl Star {
    fn new(random: &RandomState, index: usize) -> Self {
        let sample = |channel| unit_sample(random.hash_one((index, channel)));
        let radius = 0.2 + 1.4 * sample(2);
        let color = if sample(6) > 0.85 {
            0xffd9a0
        } else if radius > 1.1 {
            0xd8f1ff
        } else {
            0x7fb8ff
        };
        Self {
            x: sample(0),
            y: sample(1),
            radius,
            phase: sample(3) * TAU,
            // Convert the animation's per-frame movement at 60 Hz to seconds.
            twinkle: (0.004 + 0.02 * sample(4)) * 60.0,
            drift: (0.015 + 0.06 * sample(5)) * 60.0,
            color,
        }
    }

    fn paint(
        &self,
        index: usize,
        random: &RandomState,
        bounds: Bounds<Pixels>,
        elapsed: f32,
        window: &mut Window,
    ) {
        let height = f32::from(bounds.size.height);
        let travel = height + 4.0;
        let distance = self.y * height + self.drift * elapsed + 2.0;
        let pass = (distance / travel) as u64;
        let y = distance % travel - 2.0;
        let x = if pass == 0 {
            self.x
        } else {
            unit_sample(random.hash_one((index, pass)))
        };
        let alpha = 0.08 + 0.36 * (self.phase + self.twinkle * elapsed).sin().abs();
        let radius = px(self.radius);
        let center = bounds.origin + point(bounds.size.width * x, px(y));
        let bounds = Bounds::new(
            center - point(radius, radius),
            size(radius * 2.0, radius * 2.0),
        );
        window.paint_quad(
            fill(
                bounds,
                rgba((self.color << 8) | (alpha * 255.0).round() as u32),
            )
            .corner_radii(radius),
        );
    }
}

fn unit_sample(hash: u64) -> f32 {
    (hash >> 40) as f32 / 16_777_216.0
}

struct Glow {
    center: (f32, f32),
    radius: (f32, f32),
    color: [f32; 3],
    opacity: f32,
}

// Paint the four radial glows from back to front. Each radius marks where
// that layer becomes transparent.
const GLOWS: [Glow; 4] = [
    Glow {
        center: (0.50, 0.50),
        radius: (840.0, 560.0),
        color: [10.0, 20.0, 45.0],
        opacity: 0.40,
    },
    Glow {
        center: (0.50, 1.15),
        radius: (480.0, 360.0),
        color: [255.0, 157.0, 46.0],
        opacity: 0.07,
    },
    Glow {
        center: (-0.10, 0.30),
        radius: (385.0, 275.0),
        color: [53.0, 200.0, 255.0],
        opacity: 0.10,
    },
    Glow {
        center: (0.85, -0.10),
        radius: (540.0, 300.0),
        color: [124.0, 92.0, 255.0],
        opacity: 0.14,
    },
];

fn render_backdrop(viewport: Size<Pixels>) -> RenderImage {
    let width = f32::from(viewport.width);
    let height = f32::from(viewport.height);
    // A low-resolution texture is interpolated over the full canvas on the GPU.
    let columns = (width / 6.0).ceil() as u32;
    let rows = (height / 6.0).ceil() as u32;
    let image = RgbaImage::from_fn(columns, rows, |column, row| {
        let x = (column as f32 + 0.5) * width / columns as f32;
        let y = (row as f32 + 0.5) * height / rows as f32;
        let mut color = [
            (BACKGROUND >> 16) as u8 as f32,
            (BACKGROUND >> 8) as u8 as f32,
            BACKGROUND as u8 as f32,
        ];
        for glow in &GLOWS {
            let dx = (x - glow.center.0 * width) / glow.radius.0;
            let dy = (y - glow.center.1 * height) / glow.radius.1;
            let alpha = glow.opacity * (1.0 - (dx * dx + dy * dy).sqrt()).max(0.0);
            for (channel, glow_channel) in color.iter_mut().zip(glow.color) {
                *channel += (glow_channel - *channel) * alpha;
            }
        }
        let [red, green, blue] = color.map(|channel| channel.round() as u8);
        // GPUI's sprite atlas takes BGRA pixels.
        Rgba([blue, green, red, 255])
    });
    RenderImage::new([Frame::new(image)])
}

#[cfg(test)]
mod tests {
    use super::{AnimationClock, Duration, Instant};

    #[test]
    fn animation_resumes_from_the_frozen_position() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut clock = AnimationClock::default();
        assert!(clock.set_running(true, at(1)));
        assert!(!clock.set_running(true, at(2)));
        assert!(clock.set_running(false, at(3)));
        assert!(!clock.set_running(false, at(5)));
        assert_eq!(clock.elapsed(at(8)), Duration::from_secs(2));
        assert!(clock.set_running(true, at(10)));
        assert_eq!(clock.elapsed(at(11)), Duration::from_secs(3));
    }
}
