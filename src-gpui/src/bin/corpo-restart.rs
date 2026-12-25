#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    let mut args = std::env::args().skip(1);
    let Some(id) = args.next().and_then(|s| uuid::Uuid::parse_str(&s).ok()) else {
        return;
    };
    let Some(version) = args.next().filter(|s| semver::Version::parse(s).is_ok()) else {
        return;
    };
    let color = args
        .next()
        .and_then(|s| u32::from_str_radix(&s, 16).ok())
        .unwrap_or(0x51d8e6);
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let marker = exe.with_file_name(id.to_string());
    if marker.is_file() {
        splash::run(&marker, color, &version);
        let _ = std::fs::remove_file(marker);
    }
}

#[cfg(windows)]
mod splash {
    use std::{
        f32::consts::TAU,
        path::Path,
        ptr::{null, null_mut},
        time::{Duration, Instant},
    };
    use windows_sys::{
        Win32::{
            Foundation::{HWND, LPARAM, LRESULT, WPARAM},
            Graphics::Gdi::*,
            System::LibraryLoader::GetModuleHandleW,
            UI::WindowsAndMessaging::*,
        },
        w,
    };

    const BACKGROUND: u32 = 0x101b2a;

    // The orbit is drawn into a small top-down 32-bit bitmap, independently
    // of the app's GPU context and frame rate.
    fn orbit(pixels: &mut [u32], side: i32, color: u32, seconds: f32) {
        let scale = side as f32 / 80.;
        let phase = seconds * TAU / 1.25;
        for (i, pixel) in pixels.iter_mut().enumerate() {
            let x = (i as i32 % side) as f32 + 0.5 - side as f32 / 2.;
            let y = (i as i32 / side) as f32 + 0.5 - side as f32 / 2.;
            let r = (x * x + y * y).sqrt() / scale;
            let edge = (0.5 + (1.55 - (r - 35.).abs()) * scale).clamp(0., 1.);
            if edge == 0. {
                *pixel = BACKGROUND;
                continue;
            }
            let trail = (phase - y.atan2(x)).rem_euclid(TAU) / TAU;
            let t = edge * (0.13 + 0.87 * (1. - trail).powi(3));
            let mix = |shift: u32| {
                let a = ((BACKGROUND >> shift) & 255) as f32;
                let b = ((color >> shift) & 255) as f32;
                ((a + (b - a) * t) as u32) << shift
            };
            *pixel = mix(16) | mix(8) | mix(0);
        }
    }

    unsafe extern "system" fn procedure(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        unsafe {
            if message == WM_DESTROY {
                PostQuitMessage(0);
                return 0;
            }
            DefWindowProcW(hwnd, message, w, l)
        }
    }

    pub fn run(marker: &Path, color: u32, version: &str) {
        let started = Instant::now();
        // All window handles and drawing resources stay on this helper's only
        // thread. The window never activates or takes focus from the desktop.
        unsafe {
            SetProcessDPIAware();
            let instance = GetModuleHandleW(null());
            let class = WNDCLASSW {
                hInstance: instance,
                lpszClassName: w!("CorpoManagerRestart"),
                lpfnWndProc: Some(procedure),
                ..Default::default()
            };
            let mut monitor = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if RegisterClassW(&class) == 0
                || GetMonitorInfoW(
                    MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY),
                    &mut monitor,
                ) == 0
            {
                return;
            }
            let work = monitor.rcWork;
            let screen = GetDC(null_mut());
            let dpi = GetDeviceCaps(screen, LOGPIXELSX as i32).clamp(96, 384);
            let px = |n: i32| (n * dpi + 48) / 96;
            let (width, height) = (px(360), px(116));
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class.lpszClassName,
                w!("Mise à jour de Corpo Manager"),
                WS_POPUP,
                (work.left + work.right - width) / 2,
                (work.top + work.bottom - height) / 2,
                width,
                height,
                null_mut(),
                null_mut(),
                instance,
                null(),
            );
            if hwnd.is_null() || SetTimer(hwnd, 1, 33, None) == 0 {
                return;
            }
            SetWindowRgn(
                hwnd,
                CreateRoundRectRgn(0, 0, width + 1, height + 1, px(24), px(24)),
                0,
            );
            let dc = CreateCompatibleDC(screen);
            let bitmap = CreateCompatibleBitmap(screen, width, height);
            ReleaseDC(null_mut(), screen);
            if dc.is_null() || bitmap.is_null() {
                return;
            }
            let old = SelectObject(dc, bitmap);
            let brush = CreateSolidBrush(BACKGROUND.swap_bytes() >> 8);
            let pen = CreatePen(PS_SOLID, px(1), 0x58412b);
            let old_brush = SelectObject(dc, brush);
            let old_pen = SelectObject(dc, pen);
            RoundRect(dc, 0, 0, width, height, px(24), px(24));
            SelectObject(dc, old_brush);
            SelectObject(dc, old_pen);
            DeleteObject(brush);
            DeleteObject(pen);
            SetBkMode(dc, TRANSPARENT as i32);
            let subtitle = format!("Mise à jour vers la v{version}…");
            for (text, top, size, weight, rgb) in [
                ("Corpo Manager", 30, 22, FW_SEMIBOLD, 0xf5f9ffu32),
                (subtitle.as_str(), 64, 15, FW_NORMAL, 0xb3c6dcu32),
            ] {
                let font = CreateFontW(
                    -px(size),
                    0,
                    0,
                    0,
                    weight as i32,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    CLEARTYPE_QUALITY as u32,
                    0,
                    w!("Segoe UI"),
                );
                let prev = SelectObject(dc, font);
                SetTextColor(dc, rgb.swap_bytes() >> 8);
                let text: Vec<_> = text.encode_utf16().collect();
                TextOutW(dc, px(114), px(top), text.as_ptr(), text.len() as i32);
                SelectObject(dc, prev);
                DeleteObject(font);
            }
            let icon = LoadImageW(
                instance,
                1 as *const u16,
                IMAGE_ICON,
                px(44),
                px(44),
                LR_DEFAULTCOLOR,
            );
            let side = px(80);
            let mut pixels = vec![0u32; (side * side) as usize];
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: side,
                    biHeight: -side,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut msg = MSG::default();
            let mut visible = false;
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                if msg.message != WM_TIMER {
                    DispatchMessageW(&msg);
                    continue;
                }
                if started.elapsed() >= Duration::from_secs(60) || !marker.is_file() {
                    break;
                }
                orbit(&mut pixels, side, color, started.elapsed().as_secs_f32());
                SetDIBitsToDevice(
                    dc,
                    px(20),
                    px(18),
                    side as u32,
                    side as u32,
                    0,
                    0,
                    0,
                    side as u32,
                    pixels.as_ptr().cast(),
                    &info,
                    DIB_RGB_COLORS,
                );
                DrawIconEx(
                    dc,
                    px(38),
                    px(36),
                    icon,
                    px(44),
                    px(44),
                    0,
                    null_mut(),
                    DI_NORMAL,
                );
                if !visible {
                    ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    visible = true;
                }
                let target = GetDC(hwnd);
                BitBlt(target, 0, 0, width, height, dc, 0, 0, SRCCOPY);
                ReleaseDC(hwnd, target);
            }
            DestroyIcon(icon);
            SelectObject(dc, old);
            DeleteObject(bitmap);
            DeleteDC(dc);
            DestroyWindow(hwnd);
        }
    }
}
