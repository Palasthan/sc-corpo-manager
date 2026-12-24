use std::sync::Arc;

use gpui_kit::{
    component::{
        Placement, WindowExt,
        button::{Button, ButtonVariants},
    },
    prelude::FluentBuilder,
    *,
};
use reqwest::Url;

use crate::{
    corporation::Ship,
    dashboard::{data_error, muted},
    image_cache,
    theme::heading,
    vehicles::{self, Vehicle},
};

const MYFLEET: &str = "https://myfleet.gg/";

struct ShipDetail {
    vehicle: Option<Vehicle>,
    thumbnail: Option<Arc<RenderImage>>,
    loading: bool,
    error: Option<String>,
}

pub fn open(ship: &Ship, window: &mut Window, cx: &mut App) {
    let title = format!("{} — {}", ship.name, ship.model);
    let model = ship.model.clone();
    let detail = cx.new(|cx| {
        let request = cx.background_spawn(async move {
            vehicles::find(&model).map(|vehicle| {
                let thumbnail = vehicle.as_ref().and_then(vehicles::thumbnail);
                (vehicle, thumbnail)
            })
        });
        cx.spawn(async move |detail: WeakEntity<ShipDetail>, cx| {
            let result = request.await;
            let _ = detail.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok((vehicle, thumbnail)) => {
                        this.vehicle = vehicle;
                        this.thumbnail = thumbnail;
                    }
                    Err(error) => this.error = Some(error),
                }
                image_cache::flush_gpu_drops(cx);
                cx.notify();
            });
        })
        .detach();
        ShipDetail {
            vehicle: None,
            thumbnail: None,
            loading: true,
            error: None,
        }
    });
    cx.observe_release(&detail, |detail, cx| {
        if let Some(thumbnail) = detail.thumbnail.take() {
            image_cache::release_images([thumbnail], cx);
        }
    })
    .detach();
    window.open_sheet_at(Placement::Right, cx, move |sheet, _, _| {
        sheet
            .size(px(480.0))
            .title(heading(title.clone()))
            .child(detail.clone())
    });
}

impl Render for ShipDetail {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_3()
            .when(self.loading, |view| {
                view.child(muted("Recherche du vaisseau…"))
            })
            .children(
                self.error
                    .iter()
                    .map(|error| data_error("ship-detail-error", error.clone())),
            )
            .when(
                !self.loading && self.vehicle.is_none() && self.error.is_none(),
                |view| view.child(muted("Vaisseau introuvable sur le Wiki Star Citizen.")),
            )
            .when_some(self.thumbnail.clone(), |view, thumbnail| {
                view.child(
                    img(thumbnail)
                        .w_full()
                        .h(px(180.0))
                        .object_fit(ObjectFit::Contain)
                        .rounded_lg(),
                )
            })
            .when_some(self.vehicle.as_ref(), |view, vehicle| {
                view.children(
                    [
                        ("Fabricant", &vehicle.manufacturer),
                        ("Taille", &vehicle.size),
                        ("Équipage", &vehicle.crew),
                        ("Cargo", &vehicle.cargo),
                        ("Prix pledge", &vehicle.msrp),
                    ]
                    .map(|(name, value)| {
                        div()
                            .flex()
                            .justify_between()
                            .gap_3()
                            .child(muted(name))
                            .child(value.clone())
                    }),
                )
            })
            .child(heading("Modèle 3D"))
            .when_some(
                self.vehicle
                    .as_ref()
                    .and_then(|vehicle| vehicle.rsi.clone()),
                |view, rsi| {
                    let external = rsi.clone();
                    view.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                Button::new("open-rsi-viewer")
                                    .primary()
                                    .label("Voir la fiche 3D RSI")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Err(error) = open_rsi(&rsi, cx) {
                                            this.error = Some(error);
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(open_link(
                                "open-rsi-browser",
                                "RSI (navigateur)",
                                external.as_str(),
                            )),
                    )
                },
            )
            .child(open_link(
                "open-myfleet",
                "Voir en 3D sur myfleet.gg",
                MYFLEET,
            ))
            .children(
                self.vehicle
                    .as_ref()
                    .and_then(|vehicle| vehicle.wiki.as_ref())
                    .map(|url| open_link("open-ship-wiki", "Fiche Wiki du vaisseau", url.as_str())),
            )
    }
}

fn open_link(id: &'static str, label: &'static str, address: &str) -> Button {
    let address = address.to_owned();
    Button::new(id)
        .ghost()
        .label(label)
        .on_click(move |_, _, cx| cx.open_url(&address))
}

#[cfg(windows)]
fn open_rsi(url: &Url, _: &App) -> Result<(), String> {
    use std::{os::windows::process::CommandExt, process::Command};

    let executable =
        std::env::current_exe().map_err(|_| "Impossible de trouver le lanceur RSI.")?;
    // WebView2 needs the non-composited GPUI renderer in its host process.
    // Keep the main application's graphics mode independent from that window.
    let child = Command::new(executable)
        .arg("--rsi-viewer")
        .arg(url.as_str())
        .env("GPUI_DISABLE_DIRECT_COMPOSITION", "true")
        .creation_flags(0x08000000) // CREATE_NO_WINDOW suppresses only the console.
        .spawn()
        .map_err(|error| format!("Impossible d’ouvrir la fenêtre RSI. {error}"))?;
    viewers_active();
    VIEWERS.lock().unwrap().push(child);
    Ok(())
}

#[cfg(windows)]
static VIEWERS: std::sync::Mutex<Vec<std::process::Child>> = std::sync::Mutex::new(Vec::new());
#[cfg(windows)]
pub fn viewers_active() -> bool {
    let mut children = VIEWERS.lock().unwrap();
    children.retain_mut(|p| !matches!(p.try_wait(), Ok(Some(_))));
    !children.is_empty()
}

#[cfg(windows)]
pub fn close_viewers() {
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM},
        UI::WindowsAndMessaging::*,
    };
    unsafe extern "system" fn close(hwnd: HWND, _: LPARAM) -> i32 {
        let mut pid = 0;
        // SAFETY: EnumWindows supplies the handle and pid is a valid out parameter.
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if VIEWERS
            .lock()
            .unwrap()
            .iter_mut()
            .any(|child| child.id() == pid && matches!(child.try_wait(), Ok(None)))
        {
            // SAFETY: WM_CLOSE has no pointer arguments and permits a graceful shutdown.
            unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) };
        }
        1
    }
    if viewers_active() {
        // SAFETY: the callback borrows no external data.
        unsafe { EnumWindows(Some(close), 0) };
    }
}

#[cfg(not(windows))]
fn open_rsi(url: &Url, cx: &App) -> Result<(), String> {
    cx.open_url(url.as_str());
    Ok(())
}

#[cfg(windows)]
pub fn run_rsi_viewer(address: &str) {
    let Ok(address) = Url::parse(address) else {
        return;
    };
    if !crate::wiki::is_rsi_url(&address) {
        return;
    }
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1024.0), px(720.0)),
                    cx,
                ))),
                window_min_size: Some(size(px(500.0), px(380.0))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Corpo Manager — Fiche 3D RSI".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            let _ = gpui_kit::open_window(options, cx, |window, cx| {
                let builder = wry::WebViewBuilder::new()
                    .with_url(address.as_str())
                    .with_incognito(true)
                    .with_navigation_handler(|candidate| {
                        Url::parse(&candidate).is_ok_and(|url| crate::wiki::is_rsi_url(&url))
                    })
                    .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny);
                let webview = gpui_webview::WebView::build(builder, window, cx)
                    .map(|webview| cx.new(|_| webview))
                    .map_err(|error| {
                        format!("Impossible d’afficher RSI dans cette fenêtre. {error}")
                    });
                cx.new(|_| RsiViewer { webview, address })
            });
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
        });
}

#[cfg(windows)]
struct RsiViewer {
    webview: Result<Entity<gpui_webview::WebView>, String>,
    address: Url,
}

#[cfg(windows)]
impl Render for RsiViewer {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .child(open_link(
                "open-rsi-external",
                "Ouvrir dans le navigateur",
                self.address.as_str(),
            ))
            .child(match &self.webview {
                Ok(webview) => div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(webview.clone())
                    .into_any_element(),
                Err(error) => data_error("rsi-viewer-error", error.clone()).into_any_element(),
            })
    }
}

#[cfg(all(test, windows))]
mod tests {
    use std::{
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        time::Duration,
    };

    use gpui_kit::{AppContext, WindowOptions};
    use reqwest::Url;

    use super::RsiViewer;

    #[test]
    #[ignore = "requires the Windows desktop, WebView2 and GPUI_DISABLE_DIRECT_COMPOSITION=true"]
    fn webview2_loads_local_content_in_the_viewer_window() {
        let loaded = Arc::new(AtomicBool::new(false));
        let page_ready = loaded.clone();
        gpui_kit::application()
            .with_assets(gpui_kit::assets::Assets)
            .run(move |cx| {
                gpui_kit::init(cx);
                let result = gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                    let builder = wry::WebViewBuilder::new()
                        .with_html("<title>Corpo Manager WebView2</title><p>Local test page</p>")
                        .with_incognito(true)
                        .with_on_page_load_handler(move |event, _| {
                            if matches!(event, wry::PageLoadEvent::Finished) {
                                page_ready.store(true, Ordering::Relaxed);
                            }
                        });
                    let webview = gpui_webview::WebView::build(builder, window, cx)
                        .map(|view| cx.new(|_| view))
                        .map_err(|error| error.to_string());
                    cx.new(|_| RsiViewer {
                        webview,
                        address: Url::parse("https://robertsspaceindustries.com/").unwrap(),
                    })
                });
                let Ok((window, _)) = result else {
                    cx.quit();
                    return;
                };
                cx.on_window_closed(|cx, _| {
                    if cx.windows().is_empty() {
                        cx.quit();
                    }
                })
                .detach();
                let timer = cx.background_executor().timer(Duration::from_secs(4));
                cx.spawn(async move |cx| {
                    timer.await;
                    cx.update(|cx| {
                        let _ = cx.update_window(window, |_, window, _| window.remove_window());
                    });
                })
                .detach();
            });
        assert!(
            loaded.load(Ordering::Relaxed),
            "WebView2 did not load the local page"
        );
    }
}
