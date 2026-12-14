use std::{
    collections::HashMap,
    io::{Cursor, Read},
    sync::{Arc, LazyLock, Mutex, OnceLock},
    time::Duration,
};

use gpui_kit::{App, ImageFormat, RenderImage};
use image::{
    AnimationDecoder, DynamicImage, Frame, ImageDecoder, ImageReader, Rgba,
    codecs::{gif::GifDecoder, webp::WebPDecoder},
    imageops::FilterType,
};
use reqwest::{Url, blocking::Client};

const DOWNLOAD_LIMIT_BYTES: u64 = 32 * 1024 * 1024;
const CACHE_BUDGET_BYTES: usize = 24 * 1024 * 1024;

static IMAGE_CLIENT: OnceLock<Result<Client, String>> = OnceLock::new();

fn image_client() -> Result<Client, String> {
    IMAGE_CLIENT
        .get_or_init(|| {
            Client::builder()
                .https_only(true)
                .timeout(Duration::from_secs(30))
                .pool_idle_timeout(Duration::from_secs(30))
                .pool_max_idle_per_host(4)
                .build()
                .map_err(|_| "Impossible d’initialiser le client d’images.".into())
        })
        .clone()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ImageSpec {
    pub max_width: u32,
    pub max_height: u32,
}

impl ImageSpec {
    pub const ICON: Self = Self {
        max_width: 128,
        max_height: 128,
    };
    pub const THUMBNAIL: Self = Self {
        max_width: 256,
        max_height: 256,
    };
    pub const SHIP_PREVIEW: Self = Self {
        max_width: 960,
        max_height: 480,
    };
    pub const NEWS_MEDIA: Self = Self {
        max_width: 1280,
        max_height: 800,
    };
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct CacheKey {
    url: String,
    spec: ImageSpec,
}

struct CacheEntry {
    image: Arc<RenderImage>,
    bytes: usize,
    last_used: u64,
}

struct LruImageCache {
    budget: usize,
    total_bytes: usize,
    tick: u64,
    entries: HashMap<CacheKey, CacheEntry>,
    pending_gpu_drops: Vec<Arc<RenderImage>>,
}

impl LruImageCache {
    fn new(budget: usize) -> Self {
        Self {
            budget,
            total_bytes: 0,
            tick: 0,
            entries: HashMap::new(),
            pending_gpu_drops: Vec::new(),
        }
    }

    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }

    fn get(&mut self, key: &CacheKey) -> Option<Arc<RenderImage>> {
        let tick = self.next_tick();
        let entry = self.entries.get_mut(key)?;
        entry.last_used = tick;
        Some(entry.image.clone())
    }

    fn insert(&mut self, key: CacheKey, image: Arc<RenderImage>, bytes: usize) {
        if bytes > self.budget {
            return;
        }
        let tick = self.next_tick();
        if let Some(previous) = self.entries.insert(
            key,
            CacheEntry {
                image,
                bytes,
                last_used: tick,
            },
        ) {
            self.total_bytes = self.total_bytes.saturating_sub(previous.bytes);
            self.pending_gpu_drops.push(previous.image);
        }
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        self.evict_over_budget();
    }

    fn evict_over_budget(&mut self) {
        while self.total_bytes > self.budget && self.entries.len() > 1 {
            // Prefer evicting images no longer held by any open view.
            let candidate = self
                .entries
                .iter()
                .filter(|(_, entry)| Arc::strong_count(&entry.image) == 1)
                .min_by_key(|(_, entry)| entry.last_used)
                .or_else(|| self.entries.iter().min_by_key(|(_, entry)| entry.last_used))
                .map(|(key, _)| key.clone());
            let Some(victim) = candidate else {
                break;
            };
            if let Some(removed) = self.entries.remove(&victim) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.bytes);
                self.pending_gpu_drops.push(removed.image);
            }
        }
    }

    fn take_pending_drops(&mut self) -> Vec<Arc<RenderImage>> {
        std::mem::take(&mut self.pending_gpu_drops)
    }

    fn clear(&mut self) -> Vec<Arc<RenderImage>> {
        let mut drops = std::mem::take(&mut self.pending_gpu_drops);
        for (_, entry) in self.entries.drain() {
            drops.push(entry.image);
        }
        self.total_bytes = 0;
        drops
    }
}

static CACHE: LazyLock<Mutex<LruImageCache>> =
    LazyLock::new(|| Mutex::new(LruImageCache::new(CACHE_BUDGET_BYTES)));

pub(crate) fn load(url: Url, spec: ImageSpec) -> Option<Arc<RenderImage>> {
    let key = CacheKey {
        url: url.as_str().to_owned(),
        spec,
    };
    if let Ok(mut cache) = CACHE.lock()
        && let Some(cached) = cache.get(&key)
    {
        return Some(cached);
    }

    let (mime_hint, bytes) = download_image(url)?;
    let (image, decoded_bytes) = decode_and_resize(&bytes, mime_hint, spec)?;

    if let Ok(mut cache) = CACHE.lock() {
        cache.insert(key, image.clone(), decoded_bytes);
    }
    Some(image)
}

pub(crate) fn flush_gpu_drops(cx: &mut App) {
    let drops = CACHE
        .lock()
        .map(|mut cache| cache.take_pending_drops())
        .unwrap_or_default();
    schedule_gpu_drops(drops, cx);
}

pub(crate) fn release_images(images: impl IntoIterator<Item = Arc<RenderImage>>, cx: &mut App) {
    let mut drops = CACHE
        .lock()
        .map(|mut cache| cache.take_pending_drops())
        .unwrap_or_default();
    for image in images {
        // Drop from GPU immediately if this image was already evicted from the LRU cache.
        if Arc::strong_count(&image) == 1 {
            drops.push(image);
        }
    }
    schedule_gpu_drops(drops, cx);
}

pub(crate) fn clear(cx: &mut App) {
    let drops = CACHE
        .lock()
        .map(|mut cache| cache.clear())
        .unwrap_or_default();
    schedule_gpu_drops(drops, cx);
}

fn schedule_gpu_drops(drops: Vec<Arc<RenderImage>>, cx: &mut App) {
    if drops.is_empty() {
        return;
    }
    // Schedule on the next foreground turn so no window is currently borrowed
    // and App::drop_image reaches every live window's GPU sprite atlas.
    cx.spawn(async move |cx| {
        let _ = cx.update(|cx| {
            for image in drops {
                cx.drop_image(image, None);
            }
        });
    })
    .detach();
}

fn download_image(url: Url) -> Option<(Option<image::ImageFormat>, Vec<u8>)> {
    let response = image_client()
        .ok()?
        .get(url)
        .send()
        .ok()?
        .error_for_status()
        .ok()?;
    if response
        .content_length()
        .is_some_and(|length| length > DOWNLOAD_LIMIT_BYTES)
    {
        return None;
    }
    let mime = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(str::trim);
    let mime_hint = match mime {
        Some(m) if m.eq_ignore_ascii_case("image/jpg") => Some(image::ImageFormat::Jpeg),
        Some(m) => match ImageFormat::from_mime_type(m) {
            Some(ImageFormat::Png) => Some(image::ImageFormat::Png),
            Some(ImageFormat::Jpeg) => Some(image::ImageFormat::Jpeg),
            Some(ImageFormat::Webp) => Some(image::ImageFormat::WebP),
            Some(ImageFormat::Gif) => Some(image::ImageFormat::Gif),
            Some(_) => return None,
            None if m.eq_ignore_ascii_case("application/octet-stream") => None,
            None => return None,
        },
        None => None,
    };
    let mut bytes = Vec::new();
    response
        .take(DOWNLOAD_LIMIT_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= DOWNLOAD_LIMIT_BYTES).then_some((mime_hint, bytes))
}

fn decode_and_resize(
    bytes: &[u8],
    mime_hint: Option<image::ImageFormat>,
    spec: ImageSpec,
) -> Option<(Arc<RenderImage>, usize)> {
    let guessed = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()
        .and_then(|reader| reader.format());
    let format = guessed.or(mime_hint)?;
    if !matches!(
        format,
        image::ImageFormat::Png
            | image::ImageFormat::Jpeg
            | image::ImageFormat::WebP
            | image::ImageFormat::Gif
    ) {
        return None;
    }

    let mut dynamic = match format {
        image::ImageFormat::WebP => decode_webp_first_frame(bytes)?,
        image::ImageFormat::Gif => decode_gif_first_frame(bytes)?,
        other => {
            let mut decoder = ImageReader::with_format(Cursor::new(bytes), other)
                .into_decoder()
                .ok()?;
            let orientation = decoder.orientation().ok();
            let mut img = DynamicImage::from_decoder(decoder).ok()?;
            if let Some(orientation) = orientation {
                img.apply_orientation(orientation);
            }
            img
        }
    };
    if dynamic.width() == 0 || dynamic.height() == 0 {
        return None;
    }
    if dynamic.width() > spec.max_width || dynamic.height() > spec.max_height {
        dynamic = dynamic.resize(spec.max_width, spec.max_height, FilterType::Triangle);
    }
    let mut rgba = dynamic.into_rgba8();
    let decoded_bytes = rgba.as_raw().len();
    // GPUI's DirectX sprite atlas expects BGRA pixels.
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    Some((
        Arc::new(RenderImage::new([Frame::new(rgba)])),
        decoded_bytes,
    ))
}

fn decode_webp_first_frame(bytes: &[u8]) -> Option<DynamicImage> {
    let mut decoder = WebPDecoder::new(Cursor::new(bytes)).ok()?;
    if decoder.has_animation() {
        let _ = decoder.set_background_color(Rgba([0, 0, 0, 0]));
        let frame = decoder.into_frames().next()?.ok()?;
        Some(DynamicImage::ImageRgba8(frame.into_buffer()))
    } else {
        let orientation = decoder.orientation().ok();
        let mut img = DynamicImage::from_decoder(decoder).ok()?;
        if let Some(orientation) = orientation {
            img.apply_orientation(orientation);
        }
        Some(img)
    }
}

fn decode_gif_first_frame(bytes: &[u8]) -> Option<DynamicImage> {
    let decoder = GifDecoder::new(Cursor::new(bytes)).ok()?;
    let frame = decoder.into_frames().next()?.ok()?;
    Some(DynamicImage::ImageRgba8(frame.into_buffer()))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use image::{ImageFormat, Rgba, RgbaImage};

    use super::{CacheKey, ImageSpec, LruImageCache, decode_and_resize};

    fn encode_png(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
        let img = RgbaImage::from_pixel(width, height, Rgba(color));
        let mut buf = Vec::new();
        img.write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
            .expect("encode png");
        buf
    }

    #[test]
    fn decode_and_resize_downscales_and_swizzles_rgba_to_bgra() {
        // Red pixel [200, 40, 10, 255] in RGBA must become [10, 40, 200, 255] in BGRA.
        let raw = encode_png(400, 200, [200, 40, 10, 255]);
        let (render, bytes) =
            decode_and_resize(&raw, Some(ImageFormat::Png), ImageSpec::ICON).expect("decode");
        let size = render.size(0);
        assert_eq!((size.width.0, size.height.0), (128, 64));
        assert_eq!(bytes, 128 * 64 * 4);
        let pixels = render.as_bytes(0).expect("bytes");
        assert_eq!(&pixels[..4], &[10, 40, 200, 255]);
    }

    #[test]
    fn decode_and_resize_recovers_from_mismatched_mime_using_magic_bytes() {
        // PNG bytes declared as JPEG by a CDN must still decode cleanly.
        let raw = encode_png(64, 32, [10, 20, 30, 255]);
        let (render, bytes) =
            decode_and_resize(&raw, Some(ImageFormat::Jpeg), ImageSpec::THUMBNAIL)
                .expect("decode with wrong mime");
        assert_eq!((render.size(0).width.0, render.size(0).height.0), (64, 32));
        assert_eq!(bytes, 64 * 32 * 4);
    }

    #[test]
    fn decode_and_resize_never_upscales_small_images() {
        let raw = encode_png(32, 24, [1, 2, 3, 255]);
        let (render, bytes) =
            decode_and_resize(&raw, Some(ImageFormat::Png), ImageSpec::THUMBNAIL).expect("decode");
        let size = render.size(0);
        assert_eq!((size.width.0, size.height.0), (32, 24));
        assert_eq!(bytes, 32 * 24 * 4);
    }

    #[test]
    fn lru_cache_respects_budget_and_prefers_evicting_unreferenced_entries() {
        let raw = encode_png(16, 16, [10, 20, 30, 255]); // 1024 bytes decoded
        let (img1, bytes) =
            decode_and_resize(&raw, Some(ImageFormat::Png), ImageSpec::ICON).unwrap();
        let (img2, _) = decode_and_resize(&raw, Some(ImageFormat::Png), ImageSpec::ICON).unwrap();
        let (img3, _) = decode_and_resize(&raw, Some(ImageFormat::Png), ImageSpec::ICON).unwrap();

        let mut cache = LruImageCache::new(bytes * 2);
        let k1 = CacheKey {
            url: "https://example.invalid/1.png".into(),
            spec: ImageSpec::ICON,
        };
        let k2 = CacheKey {
            url: "https://example.invalid/2.png".into(),
            spec: ImageSpec::ICON,
        };
        let k3 = CacheKey {
            url: "https://example.invalid/3.png".into(),
            spec: ImageSpec::ICON,
        };

        // Keep an external reference to img1 (simulating an open view).
        let _held_by_view = img1.clone();
        cache.insert(k1.clone(), img1, bytes);
        cache.insert(k2.clone(), img2, bytes);
        // Inserting k3 exceeds budget: k2 (strong_count == 1) should be evicted before k1.
        cache.insert(k3.clone(), img3, bytes);

        assert!(cache.get(&k1).is_some());
        assert!(cache.get(&k2).is_none());
        assert!(cache.get(&k3).is_some());
        let drops = cache.take_pending_drops();
        assert_eq!(drops.len(), 1);
        assert!(cache.total_bytes <= cache.budget);

        let cleared = cache.clear();
        assert_eq!(cleared.len(), 2);
        assert_eq!(cache.total_bytes, 0);
    }
}
