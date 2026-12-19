use gpui_kit::{
    component::{
        WindowExt,
        button::{Button, ButtonVariants},
    },
    prelude::FluentBuilder,
    *,
};

use crate::theme::{BORDER, CARD, TEXT, heading};

#[derive(Clone, Copy)]
pub(crate) enum Action {
    Delete,
    Move,
}

pub(crate) fn confirm(
    window: &mut Window,
    cx: &mut App,
    title: impl Into<SharedString>,
    detail: Option<&str>,
    action: Action,
) -> async_channel::Receiver<()> {
    let title = title.into();
    let detail = detail
        .filter(|text| !text.trim().is_empty())
        .map(SharedString::from);
    let (confirmed, answer) = async_channel::bounded(1);
    let submit_focus = cx.focus_handle();
    window.open_dialog(cx, move |dialog, _, _| {
        let confirmed_by_button = confirmed.clone();
        let confirmed_by_keyboard = confirmed.clone();
        let submit = match action {
            Action::Delete => crate::theme::delete_button("confirm-action", "Supprimer"),
            Action::Move => Button::new("confirm-action").primary().label("Déplacer"),
        }
        .track_focus(&submit_focus);
        dialog
            .bg(rgba(CARD | 0xff))
            .border_color(rgba(BORDER))
            .font_family("Segoe UI")
            .text_color(rgb(TEXT))
            .title(heading(title.clone()))
            .overlay_closable(false)
            .close_button(false)
            .on_ok({
                let focus = submit_focus.clone();
                move |_, window, _| {
                    if focus.is_focused(window) {
                        let _ = confirmed_by_keyboard.try_send(());
                    }
                    true
                }
            })
            .when_some(detail.clone(), |dialog, detail| dialog.child(detail))
            .footer(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("cancel-action")
                            .ghost()
                            .label("Annuler")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(submit.on_click(move |_, window, cx| {
                        let _ = confirmed_by_button.try_send(());
                        window.close_dialog(cx);
                    })),
            )
    });
    answer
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

    use gpui_kit::{
        AppContext, Context, IntoElement, KeyUpEvent, Keystroke, PlatformInput, Render, Window,
        WindowOptions, component::WindowExt, div,
    };

    use super::{Action, confirm};

    #[test]
    #[ignore = "requires the Windows desktop"]
    fn escape_cancels_and_selecting_delete_confirms_once() {
        struct Screen;
        impl Render for Screen {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
            }
        }

        let finished = Arc::new(AtomicBool::new(false));
        let completed = finished.clone();
        gpui_kit::application()
            .with_assets(gpui_kit::assets::Assets)
            .run(move |cx| {
                gpui_kit::init(cx);
                let (handle, _) =
                    gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| cx.new(|_| Screen))
                        .unwrap();
                let executor = cx.background_executor().clone();
                cx.spawn(async move |cx| {
                    for (key, confirm_focused) in
                        [("escape", false), ("enter", false), ("enter", true)]
                    {
                        let answer = cx.update(|cx| {
                            cx.update_window(handle, |_, window, cx| {
                                confirm(
                                    window,
                                    cx,
                                    "Supprimer le vaisseau ?",
                                    Some("Test"),
                                    Action::Delete,
                                )
                            })
                            .unwrap()
                        });
                        executor.timer(Duration::from_millis(250)).await;
                        cx.update(|cx| {
                            cx.update_window(handle, |_, window, cx| {
                                if confirm_focused {
                                    window.focus_next(cx);
                                    window.focus_next(cx);
                                }
                                let keystroke = Keystroke::parse(key).unwrap();
                                window.dispatch_keystroke(keystroke.clone(), cx);
                                window.dispatch_event(
                                    PlatformInput::KeyUp(KeyUpEvent { keystroke }),
                                    cx,
                                );
                                assert!(!window.has_active_dialog(cx));
                            })
                            .unwrap()
                        });
                        executor.timer(Duration::from_millis(350)).await;
                        if confirm_focused {
                            assert_eq!(answer.try_recv(), Ok(()));
                        }
                        assert_eq!(answer.try_recv(), Err(async_channel::TryRecvError::Closed));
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
}
