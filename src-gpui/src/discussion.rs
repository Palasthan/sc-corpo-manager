use std::{sync::Arc, time::Duration};

use gpui_kit::{
    base::Disableable,
    component::{
        button::{Button, ButtonVariants},
        input::{Textarea, TextareaState},
    },
    prelude::FluentBuilder,
    *,
};
use serde::Deserialize;

use crate::{
    backend::{ApiError, Authenticated},
    confirmation,
    connection::Connection,
    corporation::{local_date, parse_time},
    dashboard::{data_error, muted},
    planning::Planning,
    theme::{Accent, HEADING, heading},
};

#[derive(Clone, Deserialize)]
struct Message {
    id: String,
    author: String,
    name: String,
    text: String,
    created_at: String,
    revision: u64,
}

#[derive(Default, Deserialize)]
struct Page {
    messages: Vec<Message>,
    older: bool,
    count: usize,
}

pub(crate) struct Discussion {
    operation: String,
    member: String,
    organizer: bool,
    api: Arc<Authenticated>,
    account: WeakEntity<Connection>,
    planning: WeakEntity<Planning>,
    page: Page,
    scroll: ScrollHandle,
    draft: Entity<TextareaState>,
    // Keep an ambiguous send retryable with the same ID and exact text.
    pending_send: Option<(String, String)>,
    edit: Option<(Message, Entity<TextareaState>)>,
    busy: bool,
    writing: bool,
    confirming_delete: bool,
    unavailable: bool,
    error: Option<String>,
}

impl Discussion {
    pub(crate) fn new(
        operation: String,
        member: String,
        organizer: bool,
        api: Arc<Authenticated>,
        account: WeakEntity<Connection>,
        planning: WeakEntity<Planning>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let draft = cx.new(|cx| TextareaState::new(window, cx).placeholder("Écrire un message"));
        if let Some(account) = account.upgrade() {
            cx.observe(&account, |_, _, cx| cx.notify()).detach();
        }
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.refresh(false, window, cx);
            }
        })
        .detach();
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |view, cx| {
            loop {
                executor.timer(Duration::from_secs(30)).await;
                let alive = cx.update(|window, cx| {
                    view.update(cx, |this, cx| {
                        if window.is_window_active() {
                            this.refresh(false, window, cx);
                        }
                        !this.unavailable
                    })
                    .unwrap_or(false)
                });
                if !alive.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
        let mut discussion = Self {
            operation,
            member,
            organizer,
            api,
            account,
            planning,
            page: Page::default(),
            scroll: ScrollHandle::new(),
            draft,
            pending_send: None,
            edit: None,
            busy: false,
            writing: false,
            confirming_delete: false,
            unavailable: false,
            error: None,
        };
        discussion.refresh(false, window, cx);
        discussion
    }

    pub(crate) fn refresh_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh(false, window, cx);
    }

    fn refresh(&mut self, older: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.request(DiscussionAction::List { older }, window, cx);
    }

    fn request(&mut self, action: DiscussionAction, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.unavailable || self.confirming_delete {
            return;
        }
        let Some(account) = self.account.upgrade() else {
            return;
        };
        if !account
            .read(cx)
            .api()
            .is_some_and(|api| Arc::ptr_eq(api, &self.api))
        {
            return;
        }
        self.busy = true;
        let writing = !matches!(action, DiscussionAction::List { .. });
        self.writing = writing;
        let older = matches!(action, DiscussionAction::List { older: true });
        let is_send = matches!(action, DiscussionAction::Send { .. });
        let is_edit = matches!(action, DiscussionAction::Edit { .. });
        let operation = self.operation.clone();
        let task_operation = operation.clone();
        let from = self.page.messages.first().map(|m| m.id.clone());
        let api = self.api.clone();
        let client = api.clone();
        let planning = self.planning.clone();
        #[cfg(windows)]
        let pending = writing.then(crate::updates::PendingWrite::new);
        let task = cx.background_spawn(async move {
            #[cfg(windows)]
            let _guard = pending;
            match action {
                DiscussionAction::List { older } => {
                    client.list_messages::<Page>(&task_operation, from.as_deref(), older)
                }
                DiscussionAction::Send { id, text } => {
                    client.send_message::<Page>(&task_operation, &id, &text, from.as_deref(), false)
                }
                DiscussionAction::Edit { id, revision, text } => client.edit_message::<Page>(
                    &task_operation,
                    &id,
                    revision,
                    &text,
                    from.as_deref(),
                    false,
                ),
                DiscussionAction::Delete { id, revision } => client.delete_message::<Page>(
                    &task_operation,
                    &id,
                    revision,
                    from.as_deref(),
                    false,
                ),
            }
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| {
                if !account
                    .read(cx)
                    .api()
                    .is_some_and(|current| Arc::ptr_eq(current, &api))
                {
                    return;
                }
                if matches!(result, Err(ApiError::InvalidToken)) {
                    account.update(cx, |a, cx| a.reject_token(&api, cx));
                    return;
                }
                if let Ok(page) = &result {
                    let _ = planning.update(cx, |p, cx| {
                        p.update_message_count(&operation, page.count, cx)
                    });
                }
                let _ = view.update(cx, |this, cx| {
                    this.busy = false;
                    this.writing = false;
                    match result {
                        Ok(page) => {
                            let at_bottom =
                                this.scroll.max_offset().y + this.scroll.offset().y <= px(2.);
                            let first = this.page.messages.first().map(|m| m.id.clone());
                            this.page = page;
                            if older {
                                if let Some(index) = this
                                    .page
                                    .messages
                                    .iter()
                                    .position(|m| Some(&m.id) == first.as_ref())
                                {
                                    this.scroll.scroll_to_top_of_item(index);
                                }
                            } else if at_bottom {
                                this.scroll.scroll_to_bottom();
                            }
                            if is_send {
                                this.pending_send = None;
                                this.draft
                                    .update(cx, |field, cx| field.set_value("", window, cx));
                            }
                            if is_edit {
                                this.edit = None;
                            }
                            if writing || this.edit.is_none() {
                                this.error = None;
                            }
                        }
                        Err(ApiError::UnknownAction) => {
                            this.unavailable = true;
                            this.error = Some(
                                "Mets à jour le serveur backend pour ouvrir la discussion.".into(),
                            );
                        }
                        Err(error) => this.error = Some(error.message()),
                    }
                    cx.notify();
                });
            });
        })
        .detach();
        cx.notify();
    }

    fn submit(&mut self, editing: bool, window: &mut Window, cx: &mut Context<Self>) {
        let field = if editing {
            let Some((_, field)) = &self.edit else { return };
            field
        } else {
            &self.draft
        };
        let text = field.read(cx).value().trim().to_owned();
        if text.is_empty() || text.chars().count() > 2000 {
            self.error = Some("Saisis un message de 1 à 2 000 caractères.".into());
            cx.notify();
            return;
        }
        let action = if let Some((message, _)) = self.edit.as_ref().filter(|_| editing) {
            DiscussionAction::Edit {
                id: message.id.clone(),
                revision: message.revision,
                text,
            }
        } else {
            let (id, previous) = self
                .pending_send
                .get_or_insert_with(|| (String::new(), String::new()));
            if *previous != text {
                *id = format!("msg_{}", uuid::Uuid::new_v4());
                *previous = text.clone();
            }
            DiscussionAction::Send {
                id: id.clone(),
                text,
            }
        };
        self.request(action, window, cx);
    }

    fn delete(&mut self, message: &Message, window: &mut Window, cx: &mut Context<Self>) {
        self.confirming_delete = true;
        let answer = confirmation::confirm(
            window,
            cx,
            "Supprimer ce message ?",
            Some(&message.text),
            confirmation::Action::Delete,
        );
        let action = DiscussionAction::Delete {
            id: message.id.clone(),
            revision: message.revision,
        };
        cx.spawn_in(window, async move |view, cx| {
            let confirmed = answer.recv().await.is_ok();
            let _ = cx.update(|window, cx| {
                let _ = view.update(cx, |this, cx| {
                    this.confirming_delete = false;
                    if confirmed {
                        this.request(action, window, cx);
                    }
                });
            });
        })
        .detach();
    }
}

enum DiscussionAction {
    List {
        older: bool,
    },
    Send {
        id: String,
        text: String,
    },
    Edit {
        id: String,
        revision: u64,
        text: String,
    },
    Delete {
        id: String,
        revision: u64,
    },
}

impl Render for Discussion {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let locked = self.busy || self.unavailable;
        let accent = self
            .account
            .upgrade()
            .map_or_else(Accent::default, |account| account.read(cx).accent());
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(heading("Discussion"))
            .children(
                self.error
                    .iter()
                    .map(|e| data_error("discussion-error", e.clone())),
            )
            .when(self.page.older, |panel| {
                panel.child(
                    Button::new("earlier-messages")
                        .ghost()
                        .label("Messages précédents")
                        .disabled(locked)
                        .on_click(cx.listener(|this, _, w, cx| this.refresh(true, w, cx))),
                )
            })
            .when(
                self.page.messages.is_empty() && self.error.is_none(),
                |panel| {
                    panel.child(muted(if self.busy {
                        "Chargement de la discussion…"
                    } else {
                        "Aucun message pour le moment."
                    }))
                },
            )
            .child(
                div()
                    .id("event-messages")
                    .max_h(px(280.))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .children(self.page.messages.iter().map(|message| {
                        let mine = message.author == self.member;
                        let color = if mine {
                            accent.color()
                        } else {
                            accent.complementary_color()
                        };
                        let time = parse_time(&message.created_at)
                            .map(|t| local_date(t, true))
                            .unwrap_or_default();
                        let edited = if message.revision > 1 {
                            " · modifié"
                        } else {
                            ""
                        };
                        let edit = message.clone();
                        let delete = message.clone();
                        div()
                            .flex()
                            .when(mine, |row| row.justify_end())
                            .py_1()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .when(mine, |bubble| bubble.items_end())
                                    .min_w_0()
                                    .max_w(relative(0.85))
                                    .gap_1()
                                    .child(
                                        muted(format!("{} · {time}{edited}", message.name))
                                            .text_xs(),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .px_3()
                                            .py_2()
                                            .rounded_xl()
                                            .border_1()
                                            .border_color(rgba((color << 8) | 0x66))
                                            .bg(rgba((color << 8) | 0x33))
                                            .text_color(rgb(HEADING))
                                            .whitespace_normal()
                                            .child(message.text.clone()),
                                    )
                                    .when(mine || self.organizer, |row| {
                                        row.child(
                                            div()
                                                .flex()
                                                .gap_1()
                                                .when(mine, |actions| {
                                                    actions.child(
                                                        crate::theme::edit_button(
                                                            format!("edit-{}", message.id),
                                                            "Modifier le message",
                                                        )
                                                        .disabled(locked || self.edit.is_some())
                                                        .on_click(cx.listener(
                                                            move |this, _, w, cx| {
                                                                let field = cx.new(|cx| {
                                                                    TextareaState::new(w, cx)
                                                                        .default_value(
                                                                            edit.text.clone(),
                                                                        )
                                                                });
                                                                field
                                                                    .read(cx)
                                                                    .focus_handle(cx)
                                                                    .focus(w, cx);
                                                                this.edit =
                                                                    Some((edit.clone(), field));
                                                                cx.notify();
                                                            },
                                                        )),
                                                    )
                                                })
                                                .child(
                                                    crate::theme::delete_button(
                                                        format!("delete-{}", message.id),
                                                        "Supprimer le message",
                                                    )
                                                    .disabled(locked || self.edit.is_some())
                                                    .on_click(cx.listener(move |this, _, w, cx| {
                                                        this.delete(&delete, w, cx)
                                                    })),
                                                ),
                                        )
                                    }),
                            )
                    })),
            )
            .when(!self.unavailable, |panel| {
                let editing = self.edit.is_some();
                let field = self.edit.as_ref().map_or(&self.draft, |(_, field)| field);
                panel
                    .when(editing, |p| p.child(muted("Modifier mon message")))
                    .child(Textarea::new(field).h(px(72.)).disabled(self.writing))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                Button::new("submit-message")
                                    .primary()
                                    .label(if editing { "Enregistrer" } else { "Envoyer" })
                                    .disabled(locked)
                                    .on_click(cx.listener(move |this, _, w, cx| {
                                        this.submit(editing, w, cx)
                                    })),
                            )
                            .when(editing, |buttons| {
                                buttons.child(
                                    Button::new("cancel-message-edit")
                                        .ghost()
                                        .label("Annuler")
                                        .disabled(locked)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.edit = None;
                                            this.error = None;
                                            cx.notify();
                                        })),
                                )
                            }),
                    )
            })
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::{Connection, Discussion, Duration, Planning};
    use crate::{
        backend::tests::{MockResponse, fixture_with_timeout},
        corporation::Corporation,
    };
    use gpui_kit::{AppContext, WindowOptions};
    use serde_json::json;

    #[test]
    #[ignore = "requires the Windows desktop and a temporary LOCALAPPDATA directory"]
    fn discussion_keeps_failed_draft_and_reuses_send_id() {
        let empty = json!({"count":0,"older":false,"messages":[]});
        let message = json!({"id":"example","author":"pilot","name":"Ada","text":"Rendez-vous à Orison",
            "created_at":"2030-01-02T18:00:00Z","revision":1});
        let (api, server) = fixture_with_timeout(
            vec![
                MockResponse::ok(empty),
                MockResponse::status(
                    503,
                    json!({"error":{"code":"busy","message":"Le serveur est occupé."}}),
                ),
                MockResponse::status(201, json!({"count":1,"older":false,"messages":[message]})),
                MockResponse::status(
                    404,
                    json!({"error":{"code":"not_found","message":"Route introuvable."}}),
                ),
            ],
            Duration::from_secs(15),
        );
        gpui_kit::application()
            .with_assets(crate::navigation::AppAssets)
            .run(move |cx| {
                gpui_kit::init(cx);
                let mut entities = None;
                let (window, _) =
                    gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                        let account = cx.new(|cx| Connection::new(window, cx));
                        let member = serde_json::from_value(
                            json!({"id":"pilot","handle":"Ada","display_name":"Ada"}),
                        )
                        .unwrap();
                        account.update(cx, |a, cx| a.install_test_session(api, member, cx));
                        let api = account.read(cx).api().unwrap().clone();
                        let corporation =
                            cx.new(|_| Corporation::new(api.clone(), account.downgrade()));
                        let planning =
                            cx.new(|cx| Planning::new(corporation, account.downgrade(), cx));
                        let view = cx.new(|cx| {
                            Discussion::new(
                                "op_a".into(),
                                "pilot".into(),
                                false,
                                api,
                                account.downgrade(),
                                planning.downgrade(),
                                window,
                                cx,
                            )
                        });
                        entities = Some((view.clone(), account, planning));
                        view
                    })
                    .unwrap();
                let (view, account, planning) = entities.unwrap();
                let executor = cx.background_executor().clone();
                cx.spawn(async move |cx| {
                    let _session = (account, planning);
                    for step in 0..4 {
                        let mut done = false;
                        for _ in 0..100 {
                            executor.timer(Duration::from_millis(50)).await;
                            done = cx.update(|cx| {
                                cx.update_window(window, |_, window, cx| {
                                    view.update(cx, |this, cx| {
                                        if this.busy {
                                            return false;
                                        }
                                        match step {
                                            0 => {
                                                assert!(this.error.is_none());
                                                this.draft.update(cx, |f, cx| {
                                                    f.set_value("Rendez-vous à Orison", window, cx)
                                                });
                                                this.submit(false, window, cx);
                                            }
                                            1 => {
                                                assert!(this.error.is_some());
                                                assert_eq!(
                                                    this.draft.read(cx).value().as_ref(),
                                                    "Rendez-vous à Orison"
                                                );
                                                this.submit(false, window, cx);
                                            }
                                            2 => {
                                                assert_eq!(this.page.count, 1);
                                                assert!(this.draft.read(cx).value().is_empty());
                                                this.refresh(false, window, cx);
                                            }
                                            _ => assert!(this.unavailable),
                                        }
                                        true
                                    })
                                })
                                .unwrap()
                            });
                            if done {
                                break;
                            }
                        }
                        assert!(done);
                    }
                    cx.update(|cx| cx.quit());
                })
                .detach();
            });
        let calls = server.join().unwrap();
        assert_eq!(calls[0].method, "GET");
        assert_eq!(calls[0].path, "/v1/operations/op_a/messages");
        assert_eq!(calls[1].method, "POST");
        assert_eq!(calls[1].path, "/v1/operations/op_a/messages");
        assert_eq!(calls[1], calls[2]);
        assert_eq!(calls[3].path, "/v1/operations/op_a/messages?from=example");
    }
}
