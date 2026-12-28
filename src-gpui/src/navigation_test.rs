use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use gpui_kit::{
    AppContext, WindowOptions,
    component::theme::{Theme, ThemeMode},
};
use serde_json::json;

use super::{Page, Shell};
use crate::{
    backend::tests::{MockResponse, fixture_by_path},
    theme::{self, Preferences},
};

#[cfg(windows)]
fn request_accessibility_tree(window: &gpui_kit::Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::UI::WindowsAndMessaging::{OBJID_CLIENT, PostMessageW, WM_GETOBJECT};

    let RawWindowHandle::Win32(handle) = HasWindowHandle::window_handle(window).unwrap().as_raw()
    else {
        unreachable!()
    };
    // AccessKit only builds the tree after a Windows accessibility request.
    // Queue it for this test window, outside GPUI's current render/update pass.
    let queued = unsafe {
        PostMessageW(
            handle.hwnd.get() as _,
            WM_GETOBJECT,
            0,
            OBJID_CLIENT as isize,
        )
    };
    assert_ne!(queued, 0);
}

#[test]
#[ignore = "requires the Windows desktop and a temporary LOCALAPPDATA directory"]
fn renders_every_tab_with_an_authenticated_session() {
    assert!(Preferences::load().unwrap().endpoint.is_empty());
    let root = corpo_core::storage::app_data_dir().unwrap();
    assert!(root.starts_with(std::env::temp_dir()));
    let game = tempfile::tempdir().unwrap();
    std::fs::write(
        game.path().join("Game.log"),
        "<time> [Notice] <SHUDEvent_OnNotification> Added notification \"Received Blueprint: Surveyor: \" [42] to queue.\n",
    ).unwrap();
    corpo_core::storage::write_json(
        &root.join("blueprint-categories.json"),
        &corpo_core::blueprint_monitor::Catalog {
            names: [("surveyor".into(), "Surveyor".into())].into(),
            ..Default::default()
        },
    )
    .unwrap();
    let profile = json!({ "id": "pilot-1", "handle": "Ada", "display_name": "Ada" });
    let other = json!({ "id": "pilot-2", "handle": "Lin", "display_name": "Lin" });
    // Notification setup, dashboard and hangar requests run concurrently.
    let mut profile_reads = 0;
    let (api, server) = fixture_by_path(11, Duration::from_secs(12), move |path| {
        let data = match path.split('?').next().unwrap() {
            "/v1/me" => profile.clone(),
            "/v1/notifications/types" => json!({"types":[]}),
            "/v1/ws-ticket" => {
                return MockResponse::status(404, json!({"error":{"code":"not_found"}}));
            }
            "/v1/bootstrap" => json!({
                "members": [profile, other], "ships": [], "operations": [], "participants": [],
                "expenses": [], "refinery": [], "reputations": []
            }),
            "/v1/blueprints" => json!([{
                "name":"Surveyor", "category":"Radar", "count":1,
                "holders":"OldName", "holder_ids":["pilot-1"]
            }]),
            "/v1/stock" | "/v1/salvage" => json!([]),
            "/v1/reputations" if profile_reads == 0 => {
                profile_reads += 1;
                json!([])
            }
            "/v1/reputations" => json!([{
                "member_id":"pilot-1","updated_at":"2026-01-03T00:00:00.000Z",
                "total":2,"counted":1,"unresolved":1,"approximate":0,"ignored":0,
                "scores":[
                    {"organization":"transport","name":"Transport","scope":"Hauling","guild":false,"points":350,
                    "minimum":false,"uncertain":false,"at":"2026-01-03T00:00:00.000Z",
                    "ranks":[{"name":"Trainee","min_reputation":0},{"name":"Rookie","min_reputation":200},
                        {"name":"Junior","min_reputation":500},{"name":"Member","min_reputation":950}]},
                    {"organization":"transport","name":"Transport","scope":"FactionReputation","guild":false,"points":300,
                    "minimum":false,"uncertain":false,"at":"2026-01-03T00:00:00.000Z",
                    "ranks":[{"name":"Applicant","min_reputation":0},{"name":"Contractor","min_reputation":300}]},
                    {"organization":"transport","name":"Transport","scope":"Affinity","guild":false,"points":20,
                    "minimum":false,"uncertain":false,"at":"2026-01-03T00:00:00.000Z","ranks":[]},
                    {"organization":"example","name":"Mercenary Guild","scope":"Guild","guild":true,"points":null,
                    "minimum":false,"uncertain":true,"at":"2026-01-03T00:00:00.000Z","ranks":[]}
                ]
            }]),
            _ => panic!("Unexpected request {path}"),
        };
        MockResponse::ok(data)
    });
    let member = api.member().ok().unwrap();
    let finished = Arc::new(AtomicBool::new(false));
    let completed = finished.clone();
    gpui_kit::application()
        .with_assets(super::navigation::AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            Theme::change(ThemeMode::Dark, None, cx);
            theme::load_fonts(cx).unwrap();
            let mut shell = None;
            let (window, _) = gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                let view = cx.new(|cx| Shell::new(window, cx));
                #[cfg(windows)]
                request_accessibility_tree(window);
                shell = Some(view.clone());
                view
            })
            .unwrap();
            let shell = shell.unwrap();
            let account = shell.read(cx).account.clone();
            account.update(cx, |account, cx| {
                account.install_test_session(api, member, cx)
            });
            // Close the native window before AccessKit's thread-local state is dropped.
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            let executor = cx.background_executor().clone();
            cx.spawn(async move |cx| {
                executor.timer(Duration::from_millis(250)).await;
                cx.update(|cx| {
                    assert!(account.read(cx).needs_game_setup());
                    assert!(shell.read(cx).corporation.is_none());
                    account.update(cx, |account, cx| account.defer_game_folder(cx));
                    assert!(!account.read(cx).needs_game_setup());
                    cx.update_window(window, |_, window, cx| {
                        account.update(cx, |a, cx| a.set_test_game_folder(game.path(), window, cx));
                    })
                    .unwrap();
                });
                for _ in 0..100 {
                    executor.timer(Duration::from_millis(50)).await;
                    if cx.update(|cx| account.read(cx).journal_status.is_some()) {
                        break;
                    }
                }
                cx.update(|cx| {
                    cx.update_window(window, |_, window, cx| {
                        shell.update(cx, |shell, cx| {
                            shell.open_blueprint_import(window, cx);
                            assert!(shell.page == Page::Blueprints);
                            assert!(shell.catalog.as_ref().unwrap().read(cx).import_selected());
                        });
                    })
                    .unwrap();
                });
                // Simulate a missed invalidation while the member directory is live.
                for _ in 0..100 {
                    if cx.update(|cx| {
                        shell
                            .read(cx)
                            .corporation
                            .as_ref()
                            .unwrap()
                            .read(cx)
                            .reputations
                            .is_some()
                    }) {
                        break;
                    }
                    executor.timer(Duration::from_millis(50)).await;
                }
                cx.update(|cx| {
                    let data = shell.read(cx).corporation.as_ref().unwrap().clone();
                    data.update(cx, |data, cx| {
                        assert!(data.reputations.as_ref().unwrap().rows.is_empty());
                        data.presence_synced = true;
                        data.refresh_directory(cx);
                    });
                });
                let pages = Page::dock_entries().map(|(page, _, _)| page).chain([
                    Page::Dashboard,
                    Page::Fleet,
                    Page::Dashboard,
                ]);
                for page in pages {
                    let label = page.title();
                    executor.timer(Duration::from_millis(250)).await;
                    cx.update(|cx| {
                        cx.update_window(window, |_, window, cx| {
                            #[cfg(windows)]
                            assert!(window.is_a11y_active(), "Accessibility inactive on {label}");
                            shell.update(cx, |shell, cx| {
                                assert!(shell.corporation.is_some(), "Lost the session on {label}");
                                if page == Page::Hangar {
                                    shell.hangar_member = Some("pilot-2".into());
                                    if !Page::REFINERY_ENABLED {
                                        shell.navigate(Page::Refinery, window, cx);
                                        assert!(shell.page != Page::Refinery);
                                        assert!(shell.refinery.is_none());
                                    }
                                }
                                shell.navigate(page, window, cx);
                                assert!(shell.page == page, "Could not open {label}");
                                if page == Page::Tricount {
                                    assert_eq!(shell.hangar_member.as_deref(), Some("pilot-2"));
                                    assert_eq!(
                                        shell.account.read(cx).member().unwrap().id,
                                        "pilot-1"
                                    );
                                }
                            });
                        })
                        .unwrap();
                    });
                    for _ in 0..100 {
                        if !cx.update(|cx| {
                            shell
                                .read(cx)
                                .corporation
                                .as_ref()
                                .unwrap()
                                .read(cx)
                                .reading
                        }) {
                            break;
                        }
                        executor.timer(Duration::from_millis(50)).await;
                    }
                }
                executor.timer(Duration::from_millis(250)).await;
                cx.update(|cx| {
                    let shell = shell.read(cx);
                    let data = shell.corporation.as_ref().unwrap().read(cx);
                    assert!(!data.reading);
                    assert!(data.error.is_none(), "{:?}", data.error);
                    assert!(
                        data.members.is_some() && data.ships.is_some() && data.operations.is_some()
                    );
                    assert!(data.tricount.is_some() && data.refinery.is_some());
                    assert!(data.stock.is_some() && data.salvage.is_some());
                    assert_eq!(data.reputations.as_ref().unwrap().rows.len(), 1);
                    let catalog = shell.catalog.as_ref().unwrap().read(cx);
                    assert_eq!(
                        catalog.recipes_for("pilot-1", "Ada").unwrap(),
                        [("Surveyor", "Radar")]
                    );
                    assert!(
                        catalog
                            .recipes_for("pilot-2", "OldName")
                            .unwrap()
                            .is_empty()
                    );
                    completed.store(true, Ordering::Relaxed);
                    cx.update_window(window, |_, window, _| window.remove_window())
                        .unwrap();
                });
            })
            .detach();
        });
    assert!(finished.load(Ordering::Relaxed));
    let calls = server.join().unwrap();
    assert_eq!(calls[0].path, "/v1/me");
    for path in [
        "/v1/blueprints",
        "/v1/stock",
        "/v1/salvage",
        "/v1/reputations",
    ] {
        assert!(calls.iter().any(|call| call.path == path));
    }
}

#[test]
#[ignore = "requires the Windows desktop and a temporary LOCALAPPDATA directory"]
fn startup_invitations_defer_retry_and_follow_the_authenticated_session() {
    use crate::{
        InvitationDialog,
        corporation::{OperationChange, ParticipationStatus},
    };
    use gpui_kit::{Keystroke, component::WindowExt};

    assert!(Preferences::load().unwrap().endpoint.is_empty());
    let game = tempfile::tempdir().unwrap();
    assert!(
        corpo_core::storage::app_data_dir()
            .unwrap()
            .starts_with(std::env::temp_dir())
    );
    std::fs::write(game.path().join("Game.log"), "").unwrap();
    corpo_core::blueprint_import::save_blueprint_folder(game.path().to_str().unwrap()).unwrap();
    Preferences {
        detect_blueprints: false,
        ..Preferences::default()
    }
    .save()
    .unwrap();
    let member = json!({"id":"pilot", "handle":"Ada", "display_name":"Ada"});
    let tables = json!({
        "members":[member], "ships":[],
        "operations":[{"id":"op_test","status":"planned","start_time":"2099-01-01T10:00:00Z","title":"Sortie"}],
        "participants":[{"operation_id":"op_test","member_id":"pilot","status":"registered"}]
    });
    let (api, first) =
        crate::backend::tests::fixture_with_timeout(vec![tables.clone()], Duration::from_secs(30));
    let (next_api, second) = crate::backend::tests::fixture_with_timeout(
        vec![
            crate::backend::tests::MockResponse::ok(tables),
            crate::backend::tests::MockResponse::status(
                503,
                json!({"error":{"code":"busy","message":"Connexion interrompue"}}),
            ),
            crate::backend::tests::MockResponse::ok(
                json!({"conflict":false,"item":{"operation_id":"op_test","member_id":"pilot","status":"confirmed"}}),
            ),
            crate::backend::tests::MockResponse::ok(
                json!([{"operation_id":"op_test","member_id":"pilot","status":"confirmed"}]),
            ),
        ],
        Duration::from_secs(30),
    );
    gpui_kit::application()
        .with_assets(super::navigation::AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            let mut shell = None;
            let (window, _) = gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                let view = cx.new(|cx| Shell::new(window, cx));
                shell = Some(view.clone());
                view
            })
            .unwrap();
            let shell = shell.unwrap();
            let account = shell.read(cx).account.clone();
            let profile: crate::backend::Member = serde_json::from_value(member).unwrap();
            account.update(cx, |a, cx| a.install_test_session(api, profile.clone(), cx));
            let executor = cx.background_executor().clone();
            cx.spawn(async move |cx| {
                let mut next_api = Some(next_api);
                for step in 0..5 {
                    let mut ready = false;
                    for _ in 0..100 {
                        executor.timer(Duration::from_millis(50)).await;
                        ready = cx.update(|cx| {
                            cx.update_window(window, |_, window, cx| {
                                let dialog_open = window.has_active_dialog(cx);
                                let state = shell.read(cx);
                                let Some(entity) = state.corporation.clone() else {
                                    return false;
                                };
                                let data = entity.read(cx);
                                if data.reading || data.saving || data.operations.is_none() {
                                    return false;
                                }
                                match step {
                                    0 => {
                                        assert!(dialog_open);
                                        window.dispatch_keystroke(
                                            Keystroke::parse("escape").unwrap(),
                                            cx,
                                        );
                                    }
                                    1 => {
                                        assert!(
                                            shell.read(cx).invitations
                                                == InvitationDialog::Finished
                                        );
                                        assert!(!dialog_open);
                                        account.update(cx, |a, cx| {
                                            a.install_test_session(
                                                next_api.take().unwrap(),
                                                profile.clone(),
                                                cx,
                                            )
                                        });
                                    }
                                    2 | 3 => {
                                        assert!(dialog_open);
                                        if step == 3 {
                                            assert!(data.error.is_some());
                                        }
                                        entity.update(cx, |data, cx| {
                                            data.change_operation(
                                                OperationChange::Participation {
                                                    id: "op_test".into(),
                                                    member: None,
                                                    expected: Some(ParticipationStatus::Invited),
                                                    status: Some(ParticipationStatus::Confirmed),
                                                },
                                                |_| {},
                                                cx,
                                            )
                                        });
                                    }
                                    _ => {
                                        assert!(
                                            shell.read(cx).invitations
                                                == InvitationDialog::Finished
                                        );
                                        assert!(!dialog_open);
                                        assert!(
                                            data.participants.as_ref().unwrap().rows[0].status
                                                == ParticipationStatus::Confirmed
                                        );
                                    }
                                }
                                true
                            })
                            .unwrap()
                        });
                        if ready {
                            break;
                        }
                    }
                    assert!(ready, "Invitation step {step} timed out");
                }
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    assert_eq!(first.join().unwrap().len(), 1);
    assert_eq!(second.join().unwrap().len(), 4);
}
