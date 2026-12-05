use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use gpui_kit::{
    base::text::TextView,
    component::{
        WindowExt,
        button::{Button, ButtonVariants},
    },
    *,
};
use reqwest::{StatusCode, Url};
use serde::Deserialize;

use super::{REPO, Release, StartupGate, VERSION, client, read_small};
use crate::{
    Shell,
    theme::{Preferences, heading},
};

#[derive(Clone)]
pub(crate) struct ReleaseNotes {
    markdown: SharedString,
    marker: PathBuf,
}

pub(crate) enum ReleaseNotesState {
    Idle,
    Pending(ReleaseNotes),
    Ready(ReleaseNotes),
    Empty,
    Unavailable,
}

#[derive(Deserialize)]
struct PublishedNotes {
    #[serde(flatten)]
    release: Release,
    body: Option<String>,
}

fn marker_path(directory: &Path, version: &str) -> PathBuf {
    directory
        .join("release-notes")
        .join(format!("{version}.json"))
}

fn load_notes(
    marker: PathBuf,
    manual: bool,
    fetch: impl FnOnce() -> Result<Option<String>, ()>,
) -> Result<Option<ReleaseNotes>, ()> {
    if !manual && marker.try_exists().map_err(|_| ())? {
        return Ok(None);
    }
    Ok(fetch()?.map(|markdown| ReleaseNotes {
        markdown: markdown.into(),
        marker,
    }))
}

fn fetch_notes() -> Result<Option<String>, ()> {
    let tag = format!("v{VERSION}");
    let response = client()
        .map_err(|_| ())?
        .get(format!(
            "https://api.github.com/repos/{REPO}/releases/tags/{tag}"
        ))
        .timeout(Duration::from_secs(8))
        .send()
        .map_err(|_| ())?;
    if response.status() == StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let bytes = read_small(response, 512 * 1024)?;
    Ok(parse_notes(&bytes, &tag))
}

fn parse_notes(bytes: &[u8], tag: &str) -> Option<String> {
    let notes: PublishedNotes = serde_json::from_slice(bytes).ok()?;
    if notes.release.draft || notes.release.prerelease || notes.release.tag_name != tag {
        return None;
    }
    let body = notes.body.filter(|text| text.len() <= 64 * 1024)?;
    let compare_footer = format!("**Full Changelog**: https://github.com/{REPO}/compare/");
    let markdown = body
        .lines()
        .filter(|line| !line.trim_start().starts_with(&compare_footer))
        .collect::<Vec<_>>()
        .join("\n");
    (!markdown.trim().is_empty()).then_some(markdown)
}

fn mark_seen(marker: &Path) {
    if let Err(error) = corpo_core::storage::write_json(marker, &true) {
        eprintln!("Impossible de mémoriser la lecture des nouveautés. {error}");
    }
}

impl Shell {
    pub(crate) fn load_release_notes(
        &mut self,
        manual: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.checking_release_notes {
            return;
        }
        if manual && let ReleaseNotesState::Ready(notes) = &self.release_notes {
            self.open_release_notes(notes.clone(), window, cx);
            return;
        }
        self.checking_release_notes = true;
        let task = cx.background_spawn(async move {
            let directory = Preferences::directory().map_err(|_| ())?;
            load_notes(marker_path(&directory, VERSION), manual, fetch_notes)
        });
        cx.spawn_in(window, async move |view, cx| {
            let notes = task.await;
            let _ = cx.update(|window, cx| {
                let _ = view.update(cx, |shell, cx| {
                    shell.checking_release_notes = false;
                    shell.release_notes = match notes {
                        Ok(Some(notes)) => ReleaseNotesState::Pending(notes),
                        Ok(None) if manual => ReleaseNotesState::Empty,
                        Err(()) if manual => ReleaseNotesState::Unavailable,
                        _ => ReleaseNotesState::Idle,
                    };
                    shell.show_release_notes(window, cx);
                    shell.sync_invitations(window, cx);
                    cx.notify();
                });
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn release_notes_feedback(&self) -> Option<&'static str> {
        if self.checking_release_notes {
            return Some("Chargement des nouveautés…");
        }
        match self.release_notes {
            ReleaseNotesState::Empty => Some("Aucune note de publication pour cette version."),
            ReleaseNotesState::Unavailable => Some("Nouveautés indisponibles. Réessaie."),
            _ => None,
        }
    }

    pub(crate) fn show_release_notes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.intro.is_some() || self.startup_update != StartupGate::Open {
            return;
        }
        let ReleaseNotesState::Pending(notes) = &self.release_notes else {
            return;
        };
        let notes = notes.clone();
        self.release_notes = ReleaseNotesState::Ready(notes.clone());
        self.open_release_notes(notes, window, cx);
    }

    fn open_release_notes(&self, notes: ReleaseNotes, window: &mut Window, cx: &mut Context<Self>) {
        let shell = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let after_close = shell.clone();
            let after_button = shell.clone();
            let marker = notes.marker.clone();
            let close_marker = marker.clone();
            dialog
                .title(heading(format!("Nouveautés de la version {VERSION}")))
                .width(px(640.))
                .overlay_closable(false)
                .on_close(move |_, window, cx| {
                    mark_seen(&close_marker);
                    let _ = after_close
                        .update(cx, |_, cx| cx.defer_in(window, Shell::sync_invitations));
                })
                .child(
                    div()
                        .id("release-notes-scroll")
                        .w_full()
                        .max_h(px(320.))
                        .overflow_y_scroll()
                        .child(
                            TextView::markdown("release-notes-markdown", notes.markdown.clone())
                                .markdown_raw_html(false)
                                .image_source(|_| ImageSource::Custom(Arc::new(|_, _| None)))
                                .link(|link, _| {
                                    Url::parse(link.url.as_ref())
                                        .is_ok_and(|url| url.scheme() == "https")
                                        .then(|| link.clone())
                                }),
                        ),
                )
                .footer(
                    div().flex().justify_end().child(
                        Button::new("dismiss-release-notes")
                            .primary()
                            .label("Fermer")
                            .on_click(move |_, window, cx| {
                                mark_seen(&marker);
                                window.close_dialog(cx);
                                let _ = after_button
                                    .update(cx, |shell, cx| shell.sync_invitations(window, cx));
                            }),
                    ),
                )
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{load_notes, mark_seen, marker_path, parse_notes};
    use serde_json::json;

    #[test]
    fn uses_nonempty_notes_from_the_installed_stable_release() {
        let mut release = json!({
            "tag_name": "v0.3.0", "draft": false, "prerelease": false, "body": "## Nouveautés"
        });
        let notes =
            |release: &serde_json::Value| parse_notes(release.to_string().as_bytes(), "v0.3.0");
        assert_eq!(notes(&release).as_deref(), Some("## Nouveautés"));
        release["draft"] = true.into();
        assert_eq!(notes(&release), None);
        release["draft"] = false.into();
        release["tag_name"] = "v0.3.1".into();
        assert_eq!(notes(&release), None);
        release["tag_name"] = "v0.3.0".into();
        release["body"] = "  ".into();
        assert_eq!(notes(&release), None);
    }

    #[test]
    fn skips_compare_only_releases_and_preserves_written_notes() {
        let compare = "**Full Changelog**: https://github.com/Palasthan/sc-corpo-manager/compare/v0.2.1...v0.3.0";
        let notes = |body: String| {
            let release = json!({
                "tag_name": "v0.3.0", "draft": false, "prerelease": false, "body": body
            });
            parse_notes(release.to_string().as_bytes(), "v0.3.0")
        };
        assert_eq!(notes(format!("\r\n{compare}\r\n ")), None);

        let written =
            "## Nouveautés\n\n- [Documentation](https://github.com/Palasthan/sc-corpo-manager)";
        let body = notes(format!("{written}\n{compare}\n"));
        assert_eq!(body.as_deref(), Some(written));
    }

    #[test]
    fn dismissal_persists_for_one_version_and_missing_notes_are_retried() {
        let directory = tempfile::tempdir().unwrap();
        let marker = marker_path(directory.path(), "0.3.0");
        assert!(
            load_notes(marker.clone(), false, || Ok(None))
                .unwrap()
                .is_none()
        );
        let notes = load_notes(marker.clone(), false, || Ok(Some("Nouveautés".into())))
            .unwrap()
            .unwrap();
        mark_seen(&notes.marker);
        assert!(
            load_notes(marker.clone(), false, || panic!("notes already read"))
                .unwrap()
                .is_none()
        );
        assert!(
            load_notes(marker, true, || Ok(Some("Nouveautés".into())))
                .unwrap()
                .is_some()
        );
        let next = marker_path(directory.path(), "0.3.1");
        assert!(
            load_notes(next, false, || Ok(Some("Correction".into())))
                .unwrap()
                .is_some()
        );
    }

    #[test]
    #[ignore = "requires the Windows desktop and a temporary LOCALAPPDATA directory"]
    fn notes_wait_for_startup_and_escape_records_the_version() {
        use super::{ReleaseNotes, ReleaseNotesState, StartupGate};
        use crate::Shell;
        use gpui_kit::{AppContext, Keystroke, WindowOptions, component::WindowExt};
        use std::{
            sync::{
                Arc,
                atomic::{AtomicBool, Ordering},
            },
            time::Duration,
        };

        let directory = tempfile::tempdir().unwrap();
        let marker = marker_path(directory.path(), "0.3.0");
        let complete = Arc::new(AtomicBool::new(false));
        let completed = complete.clone();
        gpui_kit::application().run(move |cx| {
            gpui_kit::init(cx);
            let mut view = None;
            let notes = ReleaseNotes {
                markdown: "# Nouveautés\n\n- Une amélioration.".into(),
                marker: marker.clone(),
            };
            let (window, _) = gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                let shell = cx.new(|cx| {
                    let mut shell = Shell::new(window, cx);
                    shell.startup_update = StartupGate::Update;
                    shell.release_notes = ReleaseNotesState::Pending(notes);
                    shell
                });
                view = Some(shell.clone());
                shell
            })
            .unwrap();
            let shell = view.unwrap();
            cx.update_window(window, |_, window, cx| {
                shell.update(cx, |shell, cx| {
                    shell.show_release_notes(window, cx);
                    assert!(!window.has_active_dialog(cx));
                    shell.startup_update = StartupGate::Open;
                    shell.focus_app(window, cx);
                    assert!(window.has_active_dialog(cx));
                });
            })
            .unwrap();
            cx.spawn(async move |cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                cx.update(|cx| {
                    cx.update_window(window, |_, window, cx| {
                        window.dispatch_keystroke(Keystroke::parse("escape").unwrap(), cx);
                        assert!(!window.has_active_dialog(cx));
                        assert!(marker.is_file());
                        shell.update(cx, |shell, cx| {
                            shell.load_release_notes(true, window, cx);
                            assert!(window.has_active_dialog(cx));
                        });
                    })
                    .unwrap();
                    completed.store(true, Ordering::Relaxed);
                    cx.quit();
                });
            })
            .detach();
        });
        assert!(complete.load(Ordering::Relaxed));
    }
}
