use std::{fs, io, time::Duration};

use gpui_kit::*;
use gpui_webview::WebView;
use rand::seq::IndexedRandom;
use reqwest::Url;
use tempfile::TempDir;

use crate::Shell;

include!(concat!(env!("OUT_DIR"), "/intro_videos.rs"));

const PLAYBACK_DEADLINE: Duration = Duration::from_secs(20);
const FINISHED_URL: &str = "https://corpo-intro.invalid/finished";

const PLAYER: &str = r#"<!doctype html>
<meta charset="utf-8">
<style>
    html, body { width: 100%; height: 100%; margin: 0; background: black; overflow: hidden; }
    video { display: block; width: 100%; height: 100%; object-fit: contain; }
</style>
<video muted playsinline disablepictureinpicture></video>
<script>
    const video = document.querySelector('video');
    const finish = () => window.location.replace('https://corpo-intro.invalid/finished');
    video.addEventListener('ended', finish, { once: true });
    video.addEventListener('error', finish, { once: true });
    video.src = 'intro.mp4';
    video.play().catch(finish);
</script>
"#;

pub(crate) struct Intro {
    pub(crate) view: Entity<WebView>,
    _files: TempDir,
}

impl Intro {
    pub(crate) fn start(window: &mut Window, cx: &mut Context<Shell>) -> Option<Self> {
        let video = VIDEOS.choose(&mut rand::rng())?;
        match Self::open(video, window, cx) {
            Ok(intro) => Some(intro),
            Err(error) => {
                eprintln!("Impossible de lancer la vidéo d’introduction. {error}");
                None
            }
        }
    }

    fn open(video: &[u8], window: &mut Window, cx: &mut Context<Shell>) -> Result<Self> {
        let files = tempfile::Builder::new().prefix("corpo-intro-").tempdir()?;
        let page = files.path().join("index.html");
        fs::write(&page, PLAYER)?;
        fs::write(files.path().join("intro.mp4"), video)?;
        let url = Url::from_file_path(page)
            .map_err(|_| io::Error::other("L’adresse du lecteur d’introduction est invalide."))?;

        let (finished, events) = async_channel::bounded(1);
        let navigation_finished = finished.clone();
        let builder = wry::WebViewBuilder::new()
            .with_url(url.as_str())
            .with_incognito(true)
            .with_autoplay(true)
            .with_background_color((0, 0, 0, 255))
            .with_navigation_handler(move |address| {
                // Wry's Windows IPC adapter cannot parse a file URL as a message origin.
                if address == FINISHED_URL {
                    let _ = navigation_finished.try_send(());
                }
                address == url.as_str()
            })
            .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny);
        let webview = WebView::build(builder, window, cx)?;
        let view = cx.new(|_| webview);
        let timer = cx.background_executor().timer(PLAYBACK_DEADLINE);
        cx.spawn_in(window, async move |shell, cx| {
            let _timeout = cx.background_spawn(async move {
                timer.await;
                let _ = finished.try_send(());
            });
            let _ = events.recv().await;
            let _ = cx.update(|window, cx| {
                let _ = shell.update(cx, |shell, cx| {
                    if let Some(intro) = shell.intro.take() {
                        intro.view.update(cx, |view, _| view.hide());
                    }
                    shell.focused.focus(window, cx);
                    shell.account.update(cx, |account, cx| {
                        if account.member().is_none() {
                            account.focus_token(window, cx);
                        }
                    });
                    cx.notify();
                });
            });
        })
        .detach();

        Ok(Self {
            view,
            _files: files,
        })
    }
}
