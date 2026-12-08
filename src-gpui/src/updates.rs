use std::{
    fs,
    io::{Read, Write},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

use async_channel::Sender;
use gpui_kit::{
    base::Disableable,
    component::button::{Button, ButtonVariants},
    *,
};
use reqwest::{StatusCode, blocking::Client, redirect::Policy};
use ring::{digest, signature};
use semver::Version;
use serde::Deserialize;
use tempfile::NamedTempFile;

use crate::{
    Shell,
    theme::{card, heading},
};

mod release_notes;
pub(crate) use release_notes::ReleaseNotesState;

const REPO: &str = "Palasthan/sc-corpo-manager";
const VERSION: &str = env!("CARGO_PKG_VERSION");
const MANIFEST: &str = "corpo-manager-update.json";
const SIGNATURE: &str = "corpo-manager-update.sig";
const MAX_INSTALLER: u64 = 256 * 1024 * 1024;
static WRITES: AtomicUsize = AtomicUsize::new(0);

pub(crate) struct PendingWrite;

impl PendingWrite {
    pub(crate) fn new() -> Self {
        WRITES.fetch_add(1, Ordering::Relaxed);
        Self
    }
}

impl Drop for PendingWrite {
    fn drop(&mut self) {
        WRITES.fetch_sub(1, Ordering::Relaxed);
    }
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Package {
    version: String,
    installer: String,
    sha256: String,
    size: u64,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
}

pub(crate) enum State {
    Idle,
    Checking,
    Current,
    CheckFailed,
    Available(Package),
    ReleasePage(String),
    Downloading(u8),
    DownloadFailed(Package, &'static str),
    Installing,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum StartupGate {
    Open,
    Update,
    Warning,
}

pub(crate) fn automatic_updates_enabled() -> bool {
    public_key().is_some()
}

fn public_key() -> Option<&'static str> {
    option_env!("CORPO_UPDATE_PUBLIC_KEY").filter(|key| !key.is_empty())
}

fn client() -> reqwest::Result<Client> {
    Client::builder()
        .user_agent(concat!("CorpoManager/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .redirect(Policy::custom(|redirect| {
            if redirect.previous().len() < 5
                && redirect.url().scheme() == "https"
                && matches!(
                    redirect.url().host_str(),
                    Some(
                        "github.com"
                            | "release-assets.githubusercontent.com"
                            | "objects.githubusercontent.com"
                    )
                )
            {
                redirect.follow()
            } else {
                redirect.error("Destination de téléchargement inattendue")
            }
        }))
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(20))
        .build()
}

fn asset(version: &str, name: &str) -> String {
    format!("https://github.com/{REPO}/releases/download/v{version}/{name}")
}

enum UpdateOffer {
    Signed(Package),
    ReleasePage(String),
}

fn check() -> Result<Option<UpdateOffer>, ()> {
    let client = client().map_err(|_| ())?;
    let response = client
        .get(format!(
            "https://api.github.com/repos/{REPO}/releases/latest"
        ))
        .send()
        .map_err(|_| ())?;
    if response.status() == StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let release: Release =
        serde_json::from_slice(&read_small(response, 512 * 1024)?).map_err(|_| ())?;
    let version = release.tag_name.strip_prefix('v').ok_or(())?;
    if release.draft || release.prerelease || !is_newer(VERSION, version)? {
        return Ok(None);
    }
    let Some(key) = public_key() else {
        return Ok(Some(UpdateOffer::ReleasePage(version.to_owned())));
    };
    let key = hex::decode(key).map_err(|_| ())?;
    let manifest = read_small(
        client
            .get(asset(version, MANIFEST))
            .send()
            .map_err(|_| ())?,
        4096,
    )?;
    let signature = read_small(
        client
            .get(asset(version, SIGNATURE))
            .send()
            .map_err(|_| ())?,
        64,
    )?;
    verify_package(&key, &manifest, &signature, version)
        .map(|package| Some(UpdateOffer::Signed(package)))
}

fn read_small(response: reqwest::blocking::Response, limit: u64) -> Result<Vec<u8>, ()> {
    let mut bytes = Vec::new();
    response
        .error_for_status()
        .map_err(|_| ())?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| ())?;
    if bytes.len() as u64 > limit {
        return Err(());
    }
    Ok(bytes)
}

fn is_newer(current: &str, candidate: &str) -> Result<bool, ()> {
    let version = Version::parse(candidate).map_err(|_| ())?;
    let current = Version::parse(current).map_err(|_| ())?;
    Ok(version.pre.is_empty() && version.build.is_empty() && version > current)
}

fn verify_package(
    key: &[u8],
    manifest: &[u8],
    signed: &[u8],
    version: &str,
) -> Result<Package, ()> {
    signature::UnparsedPublicKey::new(&signature::ED25519, key)
        .verify(manifest, signed)
        .map_err(|_| ())?;
    let package: Package = serde_json::from_slice(manifest).map_err(|_| ())?;
    if package.version != version
        || package.installer != format!("CorpoManager-{version}-windows-x64-setup.exe")
        || package.size == 0
        || package.size > MAX_INSTALLER
        || hex::decode(&package.sha256).map_err(|_| ())?.len() != 32
    {
        return Err(());
    }
    Ok(package)
}

fn download(package: &Package, progress: Sender<u8>) -> Result<NamedTempFile, &'static str> {
    const NETWORK: &str = "Téléchargement interrompu.";
    let response = client()
        .map_err(|_| NETWORK)?
        .get(asset(&package.version, &package.installer))
        .timeout(Duration::from_secs(180))
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .map_err(|_| NETWORK)?;
    stage_installer(package, response, progress)
}

fn stage_installer(
    package: &Package,
    mut response: impl Read,
    progress: Sender<u8>,
) -> Result<NamedTempFile, &'static str> {
    const NETWORK: &str = "Téléchargement interrompu.";
    const INVALID: &str = "L’intégrité de l’installateur n’a pas pu être vérifiée.";
    const DISK: &str = "Impossible d’enregistrer l’installateur.";
    let mut file = tempfile::Builder::new()
        .prefix("corpo-manager-update-")
        .suffix(".exe")
        .tempfile()
        .map_err(|_| DISK)?;
    let mut hash = digest::Context::new(&digest::SHA256);
    let mut downloaded = 0;
    let mut percent = 0;
    let mut buffer = [0; 32 * 1024];
    loop {
        let count = response.read(&mut buffer).map_err(|_| NETWORK)?;
        if count == 0 {
            break;
        }
        downloaded += count as u64;
        if downloaded > package.size {
            return Err(INVALID);
        }
        let bytes = &buffer[..count];
        file.write_all(bytes).map_err(|_| DISK)?;
        hash.update(bytes);
        let next = (downloaded * 100 / package.size) as u8;
        if next > percent {
            percent = next;
            let _ = progress.try_send(percent);
        }
    }
    if downloaded != package.size
        || hex::encode(hash.finish()) != package.sha256.to_ascii_lowercase()
    {
        return Err(INVALID);
    }
    file.as_file().sync_all().map_err(|_| DISK)?;
    Ok(file)
}

fn launch(file: NamedTempFile) -> std::io::Result<()> {
    let path = file.into_temp_path().keep().map_err(|error| error.error)?;
    let installer = Command::new(&path)
        .arg(format!("/CORPOUPDATEPID={}", std::process::id()))
        .args(["/SILENT", "/NORESTART", "/NOCANCEL"])
        .spawn();
    if installer.is_err() {
        let _ = fs::remove_file(path);
    }
    installer.map(|_| ())
}

pub(crate) fn clean_downloads() {
    let Ok(files) = fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    for file in files.flatten() {
        let name = file.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("corpo-manager-update-")
            && name.ends_with(".exe")
            && file.file_type().is_ok_and(|kind| kind.is_file())
            && file
                .metadata()
                .and_then(|metadata| metadata.modified())
                .is_ok_and(|time| {
                    time.elapsed()
                        .is_ok_and(|age| age > Duration::from_secs(86400))
                })
        {
            let _ = fs::remove_file(file.path());
        }
    }
}

impl Shell {
    pub(crate) fn check_for_update(
        &mut self,
        manual: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if (!manual && !automatic_updates_enabled())
            || !matches!(
                self.update,
                State::Idle | State::Current | State::CheckFailed
            )
        {
            return;
        }
        if !manual {
            self.startup_update = StartupGate::Update;
            self.focus_app(window, cx);
        }
        self.update = State::Checking;
        let check = cx.background_spawn(async { check() });
        cx.spawn_in(window, async move |view, cx| {
            let result = check.await;
            let _ = cx.update(|window, cx| {
                let _ = view.update(cx, |shell, cx| {
                    shell.update = match result {
                        Ok(Some(UpdateOffer::Signed(package))) => State::Available(package),
                        Ok(Some(UpdateOffer::ReleasePage(version))) => State::ReleasePage(version),
                        Ok(None) if manual => State::Current,
                        Err(()) if manual => State::CheckFailed,
                        _ => State::Idle,
                    };
                    if !manual && !matches!(shell.update, State::Available(_)) {
                        shell.startup_update = StartupGate::Open;
                        if shell.intro.is_none() {
                            shell.focus_app(window, cx);
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
        cx.notify();
    }

    fn download_update(&mut self, cx: &mut Context<Self>) {
        let (State::Available(package) | State::DownloadFailed(package, _)) = &self.update else {
            return;
        };
        let package = package.clone();
        let download_package = package.clone();
        self.update = State::Downloading(0);
        let (send, receive) = async_channel::unbounded();
        let download = cx.background_spawn(async move { download(&download_package, send) });
        cx.spawn(async move |view, cx| {
            while let Ok(percent) = receive.recv().await {
                if view
                    .update(cx, |shell, cx| {
                        shell.update = State::Downloading(percent);
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
            }
            let result = download.await;
            let Ok(file) = result else {
                let _ = view.update(cx, |shell, cx| {
                    shell.update = State::DownloadFailed(package, result.unwrap_err());
                    cx.notify();
                });
                return;
            };
            if view
                .update(cx, |shell, cx| {
                    shell.update = State::Installing;
                    cx.notify();
                })
                .is_err()
            {
                return;
            }
            loop {
                let Ok(done) = view.update(cx, |_, _| {
                    WRITES.load(Ordering::Relaxed) == 0 && !crate::stock_ocr::capture_active()
                }) else {
                    return;
                };
                if done {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
            }
            let _ = view.update(cx, |shell, cx| {
                if launch(file).is_ok() {
                    cx.quit();
                } else {
                    shell.update =
                        State::DownloadFailed(package, "Impossible de lancer l’installateur.");
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn startup_update_screen(&self, cx: &Context<Self>) -> Option<Div> {
        let panel = match (self.startup_update, &self.update) {
            (_, State::Installing) if crate::stock_ocr::capture_active() => {
                progress_card("Mise à jour prête. Termine la capture OCR pour continuer.")
            }
            (_, State::Installing) => progress_card("Mise à jour prête. Fin des opérations en cours…"),
            (StartupGate::Open, _) => return None,
            (StartupGate::Warning, _) => card()
                .child(heading("Continuer avec la version actuelle"))
                .child(
                    div().id("startup-update-warning").role(Role::Alert).child(
                        "Certaines fonctionnalités peuvent ne pas fonctionner correctement avec cette version.",
                    ),
                )
                .child("Tu peux effectuer la mise à jour à tout moment depuis l’onglet Paramètres.")
                .child(
                    div().flex().justify_end().child(
                        Button::new("startup-update-continue")
                            .primary()
                            .label("Ouvrir Corpo Manager")
                            .on_click(cx.listener(|shell, _, window, cx| {
                                shell.startup_update = StartupGate::Open;
                                shell.focus_app(window, cx);
                                cx.notify();
                            })),
                    ),
                ),
            (StartupGate::Update, State::Checking) => progress_card("Recherche de mises à jour…"),
            (StartupGate::Update, State::Downloading(percent)) => {
                progress_card(format!("Téléchargement de la mise à jour · {percent} %"))
            }
            (StartupGate::Update, State::Available(package)) => Self::update_choice(
                format!("Version {} disponible · Version installée {VERSION}", package.version),
                "Mettre à jour",
                cx,
            ),
            (StartupGate::Update, State::DownloadFailed(_, error)) => {
                Self::update_choice(error.to_string(), "Réessayer", cx)
            }
            _ => return None,
        };
        Some(
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .px_6()
                .child(panel.w_full().max_w(px(520.)).gap_4().p_6()),
        )
    }

    fn update_choice(message: String, action: &'static str, cx: &Context<Self>) -> Div {
        card()
            .child(heading("Mise à jour de Corpo Manager"))
            .child(message)
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("startup-update-later")
                            .ghost()
                            .label("Plus tard")
                            .on_click(cx.listener(|shell, _, window, cx| {
                                shell.startup_update = StartupGate::Warning;
                                shell.focus_app(window, cx);
                                cx.notify();
                            })),
                    )
                    .child(update_button("startup-update-install", action, cx)),
            )
    }

    pub(crate) fn update_settings(&self, cx: &Context<Self>) -> Div {
        let (message, button) = match &self.update {
            State::Available(package) => (
                format!("Version {} disponible", package.version),
                Some(update_button("app-update", "Mettre à jour", cx)),
            ),
            State::ReleasePage(version) => {
                let url = format!("https://github.com/{REPO}/releases/tag/v{version}");
                (
                    format!("Version {version} disponible sur GitHub"),
                    Some(
                        Button::new("app-update-release")
                            .primary()
                            .label("Voir la version sur GitHub")
                            .on_click(move |_, _, cx| cx.open_url(&url)),
                    ),
                )
            }
            State::Downloading(percent) => (
                format!("Téléchargement de la mise à jour · {percent} %"),
                None,
            ),
            State::DownloadFailed(_, error) => (
                error.to_string(),
                Some(update_button("app-update", "Réessayer", cx)),
            ),
            State::Checking => ("Recherche de mises à jour…".into(), None),
            State::Current => (
                "À jour".into(),
                Some(check_button("Vérifier les mises à jour", cx)),
            ),
            State::CheckFailed => (
                "Vérification indisponible.".into(),
                Some(check_button("Réessayer", cx)),
            ),
            _ => (
                String::new(),
                Some(check_button("Vérifier les mises à jour", cx)),
            ),
        };
        card()
            .flex_shrink_0()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .child(heading("Mises à jour"))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(format!("Version {VERSION}"))
                            .child(
                                Button::new("app-release-notes")
                                    .ghost()
                                    .label("Nouveautés")
                                    .disabled(self.checking_release_notes)
                                    .on_click(cx.listener(|shell, _, window, cx| {
                                        shell.load_release_notes(true, window, cx);
                                    })),
                            ),
                    )
                    .children((!message.is_empty()).then_some(message))
                    .children(self.release_notes_feedback().map(|message| {
                        div()
                            .id("release-notes-status")
                            .role(Role::Status)
                            .child(message)
                    })),
            )
            .children(button)
    }
}

fn progress_card(message: impl Into<SharedString>) -> Div {
    card().child(heading("Mise à jour de Corpo Manager")).child(
        div()
            .id("update-progress")
            .role(Role::Status)
            .child(message.into()),
    )
}

fn update_button(id: &'static str, label: &'static str, cx: &Context<Shell>) -> Button {
    Button::new(id)
        .primary()
        .label(label)
        .on_click(cx.listener(|shell, _, _, cx| shell.download_update(cx)))
}

fn check_button(label: &'static str, cx: &Context<Shell>) -> Button {
    Button::new("app-update-check")
        .primary()
        .label(label)
        .on_click(cx.listener(|shell, _, window, cx| shell.check_for_update(true, window, cx)))
}

#[cfg(test)]
mod tests {
    use super::{Package, is_newer, stage_installer, verify_package};
    use ring::{
        digest,
        rand::SystemRandom,
        signature::{Ed25519KeyPair, KeyPair},
    };

    #[test]
    #[ignore = "requires the Windows desktop and a temporary LOCALAPPDATA directory"]
    fn deferring_at_startup_requires_acknowledgement_and_keeps_the_update() {
        use super::{StartupGate, State};
        use crate::{Shell, theme::Preferences};
        use gpui_kit::{
            AppContext, KeyUpEvent, Keystroke, PlatformInput, WindowOptions,
            component::theme::{Theme, ThemeMode},
        };
        use std::{
            sync::{
                Arc,
                atomic::{AtomicBool, Ordering},
            },
            time::Duration,
        };

        assert!(Preferences::load().unwrap().endpoint.is_empty());
        let finished = Arc::new(AtomicBool::new(false));
        let completed = finished.clone();
        gpui_kit::application()
            .with_assets(gpui_kit::assets::Assets)
            .run(move |cx| {
                gpui_kit::init(cx);
                Theme::change(ThemeMode::Dark, None, cx);
                let mut view = None;
                let (window, _) =
                    gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                        let shell = cx.new(|cx| {
                            let mut shell = Shell::new(window, cx);
                            shell.startup_update = StartupGate::Update;
                            shell.update = State::Available(Package {
                                version: "999.0.0".into(),
                                installer: String::new(),
                                sha256: String::new(),
                                size: 0,
                            });
                            shell
                        });
                        view = Some(shell.clone());
                        shell
                    })
                    .unwrap();
                let shell = view.unwrap();
                let executor = cx.background_executor().clone();
                cx.spawn(async move |cx| {
                    for (before, after) in [
                        (StartupGate::Update, StartupGate::Warning),
                        (StartupGate::Warning, StartupGate::Open),
                    ] {
                        executor.timer(Duration::from_millis(250)).await;
                        cx.update(|cx| {
                            cx.update_window(window, |_, window, cx| {
                                assert!(shell.read(cx).startup_update == before);
                                window.focus_next(cx);
                                let keystroke = Keystroke::parse("enter").unwrap();
                                window.dispatch_keystroke(keystroke.clone(), cx);
                                window.dispatch_event(
                                    PlatformInput::KeyUp(KeyUpEvent { keystroke }),
                                    cx,
                                );
                                assert!(shell.read(cx).startup_update == after);
                                assert!(matches!(shell.read(cx).update, State::Available(_)));
                            })
                            .unwrap()
                        });
                    }
                    cx.update(|cx| {
                        completed.store(true, Ordering::Relaxed);
                        cx.quit();
                    });
                })
                .detach();
            });
        assert!(finished.load(Ordering::Relaxed));
    }

    #[test]
    fn only_a_newer_stable_version_is_offered() {
        assert_eq!(is_newer("0.9.9", "0.10.0"), Ok(true));
        assert_eq!(is_newer("0.9.9", "0.9.9"), Ok(false));
        assert_eq!(is_newer("0.9.9", "0.9.8"), Ok(false));
        assert_eq!(is_newer("0.9.9", "0.10.0-beta.1"), Ok(false));
        assert_eq!(is_newer("0.9.9", "0.10.0+build"), Ok(false));
        assert_eq!(is_newer("0.9.9", "../0.10.0"), Err(()));
    }

    #[test]
    fn release_requires_a_valid_signature_and_matching_installer_metadata() {
        let rng = SystemRandom::new();
        let secret = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let key = Ed25519KeyPair::from_pkcs8(secret.as_ref()).unwrap();
        let public = key.public_key().as_ref();
        let mut package = serde_json::json!({
            "version": "0.10.0",
            "installer": "CorpoManager-0.10.0-windows-x64-setup.exe",
            "sha256": "cd".repeat(32),
            "size": 1024,
        });
        let manifest = serde_json::to_vec(&package).unwrap();
        let signed = key.sign(&manifest);
        assert!(verify_package(public, &manifest, signed.as_ref(), "0.10.0").is_ok());
        assert!(verify_package(public, &manifest, signed.as_ref(), "0.11.0").is_err());
        assert!(verify_package(&[0; 32], &manifest, signed.as_ref(), "0.10.0").is_err());

        package["size"] = 1025.into();
        let tampered = serde_json::to_vec(&package).unwrap();
        assert!(verify_package(public, &tampered, signed.as_ref(), "0.10.0").is_err());

        package["installer"] = "other.exe".into();
        let unexpected = serde_json::to_vec(&package).unwrap();
        let signed = key.sign(&unexpected);
        assert!(verify_package(public, &unexpected, signed.as_ref(), "0.10.0").is_err());
    }

    #[test]
    fn only_a_complete_unmodified_installer_is_staged() {
        let payload = b"installer";
        let package = Package {
            version: "0.10.0".into(),
            installer: "CorpoManager-0.10.0-windows-x64-setup.exe".into(),
            sha256: hex::encode(digest::digest(&digest::SHA256, payload)),
            size: payload.len() as u64,
        };
        let (send, receive) = async_channel::unbounded();
        let file = stage_installer(&package, &payload[..], send.clone()).unwrap();
        assert_eq!(std::fs::read(file.path()).unwrap(), payload);
        assert_eq!(receive.try_recv(), Ok(100));
        assert!(stage_installer(&package, &payload[..4], send.clone()).is_err());
        assert!(stage_installer(&package, &b"installer!"[..], send.clone()).is_err());
        assert!(stage_installer(&package, &b"Installer"[..], send).is_err());
    }
}
