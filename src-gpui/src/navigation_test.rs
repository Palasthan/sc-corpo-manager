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
    backend::tests::fixture,
    theme::{self, Preferences},
};

#[test]
#[ignore = "requires the Windows desktop and a temporary LOCALAPPDATA directory"]
fn renders_every_tab_with_an_authenticated_session() {
    assert!(Preferences::load().unwrap().endpoint.is_empty());
    let profile = json!({ "id": "pilot-1", "handle": "Ada", "display_name": "Ada" });
    let (api, server) = fixture(vec![
        json!({ "ok": true, "member": profile }),
        json!({ "ok": true, "tables": {
            "members": [profile], "ships": [], "operations": [], "participants": []
        } }),
        // Hangar reads the corporation tables and the catalogue concurrently.
        json!({ "ok": true, "tables": { "expenses": [], "refinery": [] }, "blueprints": [] }),
        json!({ "ok": true, "tables": { "expenses": [], "refinery": [] }, "blueprints": [] }),
        json!({ "ok": true, "items": [] }),
        json!({ "ok": true, "items": [] }),
    ]);
    let member = api.member().ok().unwrap();
    let finished = Arc::new(AtomicBool::new(false));
    let completed = finished.clone();
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            Theme::change(ThemeMode::Dark, None, cx);
            theme::load_fonts(cx).unwrap();
            let mut shell = None;
            let (window, _) = gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                let view = cx.new(|cx| Shell::new(window, cx));
                shell = Some(view.clone());
                view
            })
            .unwrap();
            let shell = shell.unwrap();
            let account = shell.read(cx).account.clone();
            account.update(cx, |account, cx| {
                account.install_test_session(api, member, cx)
            });
            let executor = cx.background_executor().clone();
            cx.spawn(async move |cx| {
                for (page, label, _) in Page::DOCK {
                    executor.timer(Duration::from_millis(250)).await;
                    cx.update(|cx| {
                        cx.update_window(window, |_, window, cx| {
                            shell.update(cx, |shell, cx| {
                                assert!(shell.corporation.is_some(), "Lost the session on {label}");
                                shell.navigate(page, window, cx);
                                assert!(shell.page == page, "Could not open {label}");
                            });
                        })
                        .unwrap();
                    });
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
                    assert!(
                        shell
                            .catalog
                            .as_ref()
                            .unwrap()
                            .read(cx)
                            .recipes_for("Ada")
                            .is_some()
                    );
                    completed.store(true, Ordering::Relaxed);
                    cx.quit();
                });
            })
            .detach();
        });
    assert!(finished.load(Ordering::Relaxed));
    let calls = server.join().unwrap();
    assert_eq!(calls[0]["action"], "me");
    assert_eq!(calls[4]["table"], "stock");
    assert_eq!(calls[5]["table"], "salvage");
}
