use std::{
    fs, io,
    path::{Path, PathBuf},
    ptr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use gpui_kit::*;
use image::{Frame, RgbaImage};
use rand::seq::IndexedRandom;
use windows::{
    Win32::{
        Foundation::RPC_E_CHANGED_MODE,
        Media::MediaFoundation::{
            IMF2DBuffer, IMFAttributes, IMFMediaBuffer, IMFMediaType, IMFSample, IMFSourceReader,
            MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MF_MT_GEOMETRIC_APERTURE, MF_MT_MAJOR_TYPE,
            MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_SUBTYPE, MF_SOURCE_READER_ALL_STREAMS,
            MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
            MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED, MF_SOURCE_READERF_ENDOFSTREAM, MF_VERSION,
            MFCreateAttributes, MFCreateMediaType, MFCreateSourceReaderFromURL, MFMediaType_Video,
            MFSTARTUP_LITE, MFShutdown, MFStartup, MFVideoFormat_RGB32,
        },
        System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize},
    },
    core::{GUID, HSTRING, Interface},
};

use crate::Shell;

const PLAYBACK_DEADLINE: Duration = Duration::from_secs(20);
const SLEEP_SLICE: Duration = Duration::from_millis(10);
const MAX_LAST_FRAME_HOLD: Duration = Duration::from_millis(150);

pub(crate) struct Intro {
    pub(crate) view: Entity<IntroView>,
}

pub(crate) struct IntroView {
    frame: Option<Arc<RenderImage>>,
    stop: Arc<AtomicBool>,
}

impl IntroView {
    fn set_frame(&mut self, frame: Arc<RenderImage>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(previous) = self.frame.replace(frame) {
            let _ = window.drop_image(previous);
        }
        cx.notify();
    }

    fn release(&mut self, window: &mut Window) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(frame) = self.frame.take() {
            let _ = window.drop_image(frame);
        }
    }
}

impl Drop for IntroView {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Render for IntroView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let frame = self.frame.clone();
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                if let Some(image) = frame {
                    let size = image.size(0);
                    let fitted = contain_bounds(
                        bounds,
                        size.width.0.max(0) as u32,
                        size.height.0.max(0) as u32,
                    );
                    if fitted.size.width > px(0.0) && fitted.size.height > px(0.0) {
                        let _ = window.paint_image(fitted, fitted, 0.0.into(), image, 0, false);
                    }
                }
            },
        )
        .size_full()
        .bg(rgb(0x000000))
    }
}

impl Intro {
    pub(crate) fn start(window: &mut Window, cx: &mut Context<Shell>) -> Option<Self> {
        let videos = discover_intro_videos();
        let video = videos.choose(&mut rand::rng())?.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let (frames_tx, frames_rx) = async_channel::bounded::<Arc<RenderImage>>(1);
        let deadline = Instant::now() + PLAYBACK_DEADLINE;

        let decoder_stop = stop.clone();
        let spawn_result = thread::Builder::new()
            .name("corpo-intro-decoder".into())
            .spawn(move || {
                if let Err(error) = decode_video(&video, &decoder_stop, deadline, &frames_tx) {
                    eprintln!("Impossible de lancer la vidéo d’introduction. {error}");
                }
            });
        if let Err(error) = spawn_result {
            eprintln!("Impossible de démarrer le lecteur d’introduction. {error}");
            return None;
        }

        let view = cx.new(|_| IntroView {
            frame: None,
            stop: stop.clone(),
        });
        let view_handle = view.clone();
        let timeout_stop = stop.clone();
        let timeout_rx = frames_rx.clone();
        let timer = cx.background_executor().timer(PLAYBACK_DEADLINE);

        cx.spawn_in(window, async move |shell, cx| {
            let _timeout = cx.background_spawn(async move {
                timer.await;
                timeout_stop.store(true, Ordering::Relaxed);
                timeout_rx.close();
            });
            while let Ok(frame) = frames_rx.recv().await {
                let updated = cx.update(|window, cx| {
                    view_handle.update(cx, |view, cx| view.set_frame(frame, window, cx));
                });
                if updated.is_err() {
                    stop.store(true, Ordering::Relaxed);
                    frames_rx.close();
                    return;
                }
            }
            stop.store(true, Ordering::Relaxed);
            frames_rx.close();
            let _ = cx.update(|window, cx| {
                let _ = shell.update(cx, |shell, cx| {
                    if let Some(intro) = shell.intro.take() {
                        intro.view.update(cx, |view, _| view.release(window));
                    }
                    shell.focus_app(window, cx);
                    cx.notify();
                });
            });
        })
        .detach();

        Some(Self { view })
    }
}

fn discover_intro_videos() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        candidates.push(exe_dir.join("assets"));
        if let Some(crate_dir) = exe_dir.parent().and_then(Path::parent) {
            candidates.push(crate_dir.join("assets"));
        }
    }
    #[cfg(debug_assertions)]
    candidates.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets"));

    for directory in candidates {
        let videos = intro_videos_in(&directory);
        if !videos.is_empty() {
            return videos;
        }
    }
    Vec::new()
}

fn intro_videos_in(directory: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut videos = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if name.starts_with("intro")
            && name.ends_with(".mp4")
            && entry.file_type().is_ok_and(|kind| kind.is_file())
        {
            videos.push(entry.path());
        }
    }
    videos.sort();
    videos
}

fn contain_bounds(viewport: Bounds<Pixels>, image_width: u32, image_height: u32) -> Bounds<Pixels> {
    let vw = f32::from(viewport.size.width);
    let vh = f32::from(viewport.size.height);
    if vw <= 0.0 || vh <= 0.0 || image_width == 0 || image_height == 0 {
        return Bounds::new(viewport.origin, size(px(0.0), px(0.0)));
    }
    let iw = image_width as f32;
    let ih = image_height as f32;
    let scale = (vw / iw).min(vh / ih);
    let draw_w = iw * scale;
    let draw_h = ih * scale;
    let origin = point(
        viewport.origin.x + px((vw - draw_w) * 0.5),
        viewport.origin.y + px((vh - draw_h) * 0.5),
    );
    Bounds::new(origin, size(px(draw_w), px(draw_h)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DisplayRect {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

impl DisplayRect {
    fn clamp_to(self, coded_width: u32, coded_height: u32) -> Self {
        let x = self.x.min(coded_width.saturating_sub(1));
        let y = self.y.min(coded_height.saturating_sub(1));
        let max_w = coded_width.saturating_sub(x);
        let max_h = coded_height.saturating_sub(y);
        let width = self.width.min(max_w);
        let height = self.height.min(max_h);
        if width == 0 || height == 0 {
            Self {
                x: 0,
                y: 0,
                width: coded_width,
                height: coded_height,
            }
        } else {
            Self {
                x,
                y,
                width,
                height,
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct VideoFormat {
    coded_width: u32,
    coded_height: u32,
    display: DisplayRect,
    default_stride: i32,
}

struct ComGuard {
    uninitialize: bool,
}

impl ComGuard {
    fn init() -> windows::core::Result<Self> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr == RPC_E_CHANGED_MODE {
            Ok(Self {
                uninitialize: false,
            })
        } else {
            hr.ok()?;
            Ok(Self { uninitialize: true })
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.uninitialize {
            unsafe { CoUninitialize() };
        }
    }
}

struct MfGuard;

impl MfGuard {
    fn startup() -> windows::core::Result<Self> {
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE)? };
        Ok(Self)
    }
}

impl Drop for MfGuard {
    fn drop(&mut self) {
        let _ = unsafe { MFShutdown() };
    }
}

fn decode_video(
    path: &Path,
    stop: &AtomicBool,
    deadline: Instant,
    frames: &async_channel::Sender<Arc<RenderImage>>,
) -> Result<()> {
    let _com = ComGuard::init()?;
    let _mf = MfGuard::startup()?;
    // Keep all COM interfaces in an inner scope so they release before MFShutdown/CoUninitialize.
    stream_video(path, stop, deadline, frames)
}

fn open_source_reader(path: &Path) -> Result<(IMFSourceReader, VideoFormat)> {
    let mut attrs: Option<IMFAttributes> = None;
    unsafe { MFCreateAttributes(&mut attrs, 1)? };
    let attrs =
        attrs.ok_or_else(|| io::Error::other("Attributs Media Foundation indisponibles."))?;
    unsafe { attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)? };

    let wide_path = HSTRING::from(path.as_os_str());
    let reader = unsafe { MFCreateSourceReaderFromURL(&wide_path, &attrs)? };

    let all_streams = MF_SOURCE_READER_ALL_STREAMS.0 as u32;
    let video_stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    unsafe {
        reader.SetStreamSelection(all_streams, false)?;
        reader.SetStreamSelection(video_stream, true)?;
    }

    let output_type: IMFMediaType = unsafe { MFCreateMediaType()? };
    unsafe {
        output_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        output_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
        reader.SetCurrentMediaType(video_stream, None, &output_type)?;
    }

    let format = query_video_format(&reader, video_stream)?;
    Ok((reader, format))
}

fn query_video_format(reader: &IMFSourceReader, stream: u32) -> Result<VideoFormat> {
    let current = unsafe { reader.GetCurrentMediaType(stream)? };
    let (coded_width, coded_height) = read_frame_size(&current)?;
    let default_stride = unsafe { current.GetUINT32(&MF_MT_DEFAULT_STRIDE) }
        .map(|value| value as i32)
        .unwrap_or_else(|_| (coded_width * 4) as i32);

    let native = unsafe { reader.GetNativeMediaType(stream, 0) }.ok();
    let display = read_display_rect(&current, native.as_ref(), coded_width, coded_height);

    Ok(VideoFormat {
        coded_width,
        coded_height,
        display,
        default_stride,
    })
}

fn read_frame_size(media_type: &IMFMediaType) -> Result<(u32, u32)> {
    let frame_size = unsafe { media_type.GetUINT64(&MF_MT_FRAME_SIZE)? };
    let width = (frame_size >> 32) as u32;
    let height = (frame_size & 0xFFFF_FFFF) as u32;
    if width == 0 || height == 0 {
        return Err(io::Error::other("Dimensions vidéo invalides.").into());
    }
    Ok((width, height))
}

fn read_display_rect(
    current: &IMFMediaType,
    native: Option<&IMFMediaType>,
    coded_width: u32,
    coded_height: u32,
) -> DisplayRect {
    if let Some(rect) = read_aperture(current, &MF_MT_MINIMUM_DISPLAY_APERTURE)
        .or_else(|| read_aperture(current, &MF_MT_GEOMETRIC_APERTURE))
    {
        return rect.clamp_to(coded_width, coded_height);
    }
    if let Some(native) = native {
        if let Some(rect) = read_aperture(native, &MF_MT_MINIMUM_DISPLAY_APERTURE)
            .or_else(|| read_aperture(native, &MF_MT_GEOMETRIC_APERTURE))
        {
            return rect.clamp_to(coded_width, coded_height);
        }
        if let Ok((native_w, native_h)) = read_frame_size(native)
            && native_w <= coded_width
            && native_h <= coded_height
        {
            return DisplayRect {
                x: 0,
                y: 0,
                width: native_w,
                height: native_h,
            };
        }
    }
    DisplayRect {
        x: 0,
        y: 0,
        width: coded_width,
        height: coded_height,
    }
}

fn read_aperture(media_type: &IMFMediaType, key: &GUID) -> Option<DisplayRect> {
    let mut raw = [0u8; 16];
    let mut written = 0u32;
    unsafe { media_type.GetBlob(key, &mut raw, Some(&mut written)) }.ok()?;
    if written as usize != raw.len() {
        return None;
    }
    parse_mf_video_area(&raw)
}

fn parse_mf_video_area(raw: &[u8; 16]) -> Option<DisplayRect> {
    // MFVideoArea layout: OffsetX { fract: u16, value: i16 }, OffsetY { fract: u16, value: i16 },
    // Area { cx: i32, cy: i32 }.
    let x = i16::from_le_bytes([raw[2], raw[3]]);
    let y = i16::from_le_bytes([raw[6], raw[7]]);
    let width = i32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]);
    let height = i32::from_le_bytes([raw[12], raw[13], raw[14], raw[15]]);
    if x < 0 || y < 0 || width <= 0 || height <= 0 {
        return None;
    }
    Some(DisplayRect {
        x: x as u32,
        y: y as u32,
        width: width as u32,
        height: height as u32,
    })
}

fn stream_video(
    path: &Path,
    stop: &AtomicBool,
    deadline: Instant,
    frames: &async_channel::Sender<Arc<RenderImage>>,
) -> Result<()> {
    let (reader, mut format) = open_source_reader(path)?;
    let video_stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    let mut first_pts: Option<i64> = None;
    let mut started_at: Option<Instant> = None;
    let mut last_frame_end: Option<Instant> = None;

    while !stop.load(Ordering::Relaxed) && Instant::now() < deadline {
        let mut flags = 0u32;
        let mut timestamp = 0i64;
        let mut sample: Option<IMFSample> = None;
        unsafe {
            reader.ReadSample(
                video_stream,
                0,
                None,
                Some(&mut flags),
                Some(&mut timestamp),
                Some(&mut sample),
            )?;
        }
        if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
            if let Some(end) = last_frame_end {
                wait_until(end.min(deadline), stop);
            }
            break;
        }
        if (flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32) != 0 {
            format = query_video_format(&reader, video_stream)?;
        }
        let Some(sample) = sample else {
            continue;
        };

        let image = sample_to_render_image(&sample, format)?;
        let now = Instant::now();
        let origin_pts = *first_pts.get_or_insert(timestamp);
        let origin_time = *started_at.get_or_insert(now);
        let target = origin_time + ticks_to_duration(timestamp.saturating_sub(origin_pts));
        if !wait_until(target.min(deadline), stop) {
            break;
        }
        if Instant::now() >= deadline {
            break;
        }

        let sample_duration = unsafe { sample.GetSampleDuration() }
            .ok()
            .map(ticks_to_duration)
            .unwrap_or(Duration::ZERO)
            .min(MAX_LAST_FRAME_HOLD);
        last_frame_end = Some(Instant::now() + sample_duration);

        if frames.send_blocking(Arc::new(image)).is_err() {
            break;
        }
    }

    Ok(())
}

fn ticks_to_duration(ticks_100ns: i64) -> Duration {
    if ticks_100ns <= 0 {
        Duration::ZERO
    } else {
        Duration::from_nanos((ticks_100ns as u64).saturating_mul(100))
    }
}

fn wait_until(target: Instant, stop: &AtomicBool) -> bool {
    loop {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        let now = Instant::now();
        if now >= target {
            return true;
        }
        thread::sleep((target - now).min(SLEEP_SLICE));
    }
}

fn sample_to_render_image(sample: &IMFSample, format: VideoFormat) -> Result<RenderImage> {
    let buffer: IMFMediaBuffer = unsafe { sample.ConvertToContiguousBuffer()? };
    let pixels = if let Ok(buffer_2d) = buffer.cast::<IMF2DBuffer>() {
        extract_2d_buffer(&buffer_2d, format)?
    } else {
        extract_1d_buffer(&buffer, format)?
    };
    let rgba = RgbaImage::from_raw(format.display.width, format.display.height, pixels)
        .ok_or_else(|| io::Error::other("Tampon d’image vidéo invalide."))?;
    Ok(RenderImage::new([Frame::new(rgba)]))
}

struct Lock2DGuard<'a>(&'a IMF2DBuffer);

impl Drop for Lock2DGuard<'_> {
    fn drop(&mut self) {
        let _ = unsafe { self.0.Unlock2D() };
    }
}

fn extract_2d_buffer(buffer: &IMF2DBuffer, format: VideoFormat) -> Result<Vec<u8>> {
    let mut scanline0 = ptr::null_mut();
    let mut pitch = 0i32;
    unsafe { buffer.Lock2D(&mut scanline0, &mut pitch)? };
    let _guard = Lock2DGuard(buffer);

    let coded_row_bytes = (format.coded_width as usize) * 4;
    let x_offset_bytes = (format.display.x as usize) * 4;
    let row_bytes = (format.display.width as usize) * 4;
    let min_pitch = coded_row_bytes.max(x_offset_bytes + row_bytes);
    if scanline0.is_null() || (pitch.unsigned_abs() as usize) < min_pitch {
        return Err(io::Error::other("Stride vidéo 2D invalide.").into());
    }
    let display_height = format.display.height as usize;
    let mut pixels = vec![0u8; row_bytes * display_height];
    for row in 0..display_height {
        let coded_row = (format.display.y as usize) + row;
        // SAFETY: IMF2DBuffer::Lock2D guarantees scanline0 points to row 0 and
        // each subsequent coded row is at offset coded_row * pitch with at least min_pitch readable.
        let src_row = unsafe {
            let ptr = scanline0
                .offset((coded_row as isize) * (pitch as isize))
                .add(x_offset_bytes);
            std::slice::from_raw_parts(ptr, row_bytes)
        };
        let dst_row = &mut pixels[row * row_bytes..(row + 1) * row_bytes];
        copy_bgrx_row_opaque(src_row, dst_row);
    }
    Ok(pixels)
}

struct Lock1DGuard<'a>(&'a IMFMediaBuffer);

impl Drop for Lock1DGuard<'_> {
    fn drop(&mut self) {
        let _ = unsafe { self.0.Unlock() };
    }
}

fn extract_1d_buffer(buffer: &IMFMediaBuffer, format: VideoFormat) -> Result<Vec<u8>> {
    let mut data = ptr::null_mut();
    let mut current_len = 0u32;
    unsafe { buffer.Lock(&mut data, None, Some(&mut current_len))? };
    let _guard = Lock1DGuard(buffer);

    if data.is_null() {
        return Err(io::Error::other("Tampon vidéo vide.").into());
    }
    // SAFETY: IMFMediaBuffer::Lock guarantees data is valid for current_len bytes until Unlock.
    let src = unsafe { std::slice::from_raw_parts(data, current_len as usize) };
    copy_rgb32_buffer(src, format)
        .ok_or_else(|| io::Error::other("Taille de tampon vidéo insuffisante.").into())
}

fn copy_rgb32_buffer(src: &[u8], format: VideoFormat) -> Option<Vec<u8>> {
    let coded_row_bytes = (format.coded_width as usize).checked_mul(4)?;
    let x_offset_bytes = (format.display.x as usize).checked_mul(4)?;
    let row_bytes = (format.display.width as usize).checked_mul(4)?;
    let abs_stride = format.default_stride.unsigned_abs() as usize;
    if abs_stride < coded_row_bytes || x_offset_bytes.checked_add(row_bytes)? > abs_stride {
        return None;
    }
    let coded_height = format.coded_height as usize;
    let display_y = format.display.y as usize;
    let display_height = format.display.height as usize;
    if display_y.checked_add(display_height)? > coded_height {
        return None;
    }
    let required = abs_stride.checked_mul(coded_height)?;
    if src.len() < required {
        return None;
    }
    let mut pixels = vec![0u8; row_bytes.checked_mul(display_height)?];
    let bottom_up = format.default_stride < 0;
    for row in 0..display_height {
        let coded_row = display_y + row;
        let src_index = if bottom_up {
            coded_height - 1 - coded_row
        } else {
            coded_row
        };
        let src_start = src_index * abs_stride + x_offset_bytes;
        let src_row = &src[src_start..src_start + row_bytes];
        let dst_row = &mut pixels[row * row_bytes..(row + 1) * row_bytes];
        copy_bgrx_row_opaque(src_row, dst_row);
    }
    Some(pixels)
}

fn copy_bgrx_row_opaque(src: &[u8], dst: &mut [u8]) {
    dst.copy_from_slice(src);
    // GPUI's DirectX sprite atlas expects BGRA pixels with an explicit alpha channel.
    // Media Foundation MFVideoFormat_RGB32 produces BGRX where the 4th byte may be 0.
    for pixel in dst.chunks_exact_mut(4) {
        pixel[3] = 255;
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, path::PathBuf};

    use gpui_kit::{Bounds, point, px, size};
    use windows::Win32::Media::MediaFoundation::{
        IMFSample, MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED,
    };

    use super::{
        ComGuard, DisplayRect, MfGuard, VideoFormat, contain_bounds, copy_rgb32_buffer,
        intro_videos_in, open_source_reader, parse_mf_video_area, query_video_format,
        sample_to_render_image,
    };

    #[test]
    fn discovers_intro_mp4_files_case_insensitively() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("intro_3.mp4"), b"3").unwrap();
        fs::write(dir.path().join("Intro.mp4"), b"1").unwrap();
        fs::write(dir.path().join("Intro_2.mp4"), b"2").unwrap();
        fs::write(dir.path().join("intro_4.mp4"), b"4").unwrap();
        fs::write(dir.path().join("other.mp4"), b"x").unwrap();
        fs::write(dir.path().join("intro.txt"), b"x").unwrap();
        fs::create_dir(dir.path().join("intro_dir.mp4")).unwrap();

        let names: Vec<String> = intro_videos_in(dir.path())
            .into_iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            vec!["Intro.mp4", "Intro_2.mp4", "intro_3.mp4", "intro_4.mp4"]
        );
    }

    #[test]
    fn contain_bounds_preserves_aspect_ratio_and_centers() {
        let viewport = Bounds::new(point(px(0.0), px(0.0)), size(px(1280.0), px(800.0)));
        let wide = contain_bounds(viewport, 1920, 1080);
        assert!((f32::from(wide.size.width) - 1280.0).abs() < 0.01);
        assert!((f32::from(wide.size.height) - 720.0).abs() < 0.01);
        assert!((f32::from(wide.origin.x) - 0.0).abs() < 0.01);
        assert!((f32::from(wide.origin.y) - 40.0).abs() < 0.01);

        let tall = contain_bounds(viewport, 800, 1600);
        assert!((f32::from(tall.size.width) - 400.0).abs() < 0.01);
        assert!((f32::from(tall.size.height) - 800.0).abs() < 0.01);
        assert!((f32::from(tall.origin.x) - 440.0).abs() < 0.01);
        assert!((f32::from(tall.origin.y) - 0.0).abs() < 0.01);
    }

    #[test]
    fn parses_mf_video_area_aperture() {
        let mut raw = [0u8; 16];
        raw[2..4].copy_from_slice(&0i16.to_le_bytes());
        raw[6..8].copy_from_slice(&0i16.to_le_bytes());
        raw[8..12].copy_from_slice(&1920i32.to_le_bytes());
        raw[12..16].copy_from_slice(&1080i32.to_le_bytes());
        assert_eq!(
            parse_mf_video_area(&raw),
            Some(DisplayRect {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            })
        );
    }

    #[test]
    fn copy_rgb32_buffer_handles_top_down_bottom_up_and_crop_with_opaque_alpha() {
        // 2x3 coded BGRX image with 4 bytes of row padding (stride = 12) and a padded bottom row.
        let row0 = [10, 20, 30, 0, 40, 50, 60, 0, 99, 99, 99, 99];
        let row1 = [70, 80, 90, 0, 100, 110, 120, 0, 88, 88, 88, 88];
        let pad_row = [0, 255, 0, 0, 0, 255, 0, 0, 77, 77, 77, 77];
        let src: Vec<u8> = row0.into_iter().chain(row1).chain(pad_row).collect();

        let top_down_fmt = VideoFormat {
            coded_width: 2,
            coded_height: 3,
            display: DisplayRect {
                x: 0,
                y: 0,
                width: 2,
                height: 2,
            },
            default_stride: 12,
        };
        let top_down = copy_rgb32_buffer(&src, top_down_fmt).expect("top-down");
        assert_eq!(
            top_down,
            vec![
                10, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255, 100, 110, 120, 255,
            ]
        );

        // In bottom-up memory layout, coded row 0 is at the end (row 2 of buffer).
        let bottom_up_src: Vec<u8> = pad_row.into_iter().chain(row1).chain(row0).collect();
        let bottom_up_fmt = VideoFormat {
            default_stride: -12,
            ..top_down_fmt
        };
        let bottom_up = copy_rgb32_buffer(&bottom_up_src, bottom_up_fmt).expect("bottom-up");
        assert_eq!(
            bottom_up,
            vec![
                10, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255, 100, 110, 120, 255,
            ]
        );
    }

    #[test]
    fn media_foundation_decodes_bundled_intro_videos() {
        let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");
        let videos = intro_videos_in(&assets);
        assert!(
            !videos.is_empty(),
            "Aucune vidéo d’introduction trouvée dans {}",
            assets.display()
        );

        let _com = ComGuard::init().expect("CoInitializeEx");
        let _mf = MfGuard::startup().expect("MFStartup");
        for video in videos {
            let (reader, mut format) = open_source_reader(&video)
                .unwrap_or_else(|e| panic!("Impossible d’ouvrir {}: {e}", video.display()));
            let video_stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
            let mut decoded = None;
            for _ in 0..8 {
                let mut flags = 0u32;
                let mut sample: Option<IMFSample> = None;
                unsafe {
                    reader
                        .ReadSample(
                            video_stream,
                            0,
                            None,
                            Some(&mut flags),
                            None,
                            Some(&mut sample),
                        )
                        .expect("ReadSample");
                }
                if (flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32) != 0 {
                    format = query_video_format(&reader, video_stream).expect("format");
                }
                if let Some(sample) = sample {
                    decoded = Some(sample_to_render_image(&sample, format).expect("frame"));
                    break;
                }
            }
            let image = decoded.unwrap_or_else(|| {
                panic!("Aucune trame décodée pour {}", video.display());
            });
            let size = image.size(0);
            assert_eq!(size.width.0 as u32, format.display.width);
            assert_eq!(size.height.0 as u32, format.display.height);
            let bytes = image.as_bytes(0).expect("frame bytes");
            assert_eq!(bytes.len(), (size.width.0 * size.height.0 * 4) as usize);
            assert!(bytes.chunks_exact(4).all(|px| px[3] == 255));
            // Check bottom row isn't H.264 zeroed-YUV green padding (BGRA ~= [0, 135, 0, 255]).
            let row_bytes = (size.width.0 as usize) * 4;
            let last_row = &bytes[bytes.len() - row_bytes..];
            let green_padding_pixels = last_row
                .chunks_exact(4)
                .filter(|px| px[0] < 15 && px[1] > 100 && px[2] < 15)
                .count();
            assert!(
                green_padding_pixels < (size.width.0 as usize) / 2,
                "Barre verte détectée en bas de {} ({}x{} codé {}x{})",
                video.display(),
                format.display.width,
                format.display.height,
                format.coded_width,
                format.coded_height,
            );
        }
    }
}
