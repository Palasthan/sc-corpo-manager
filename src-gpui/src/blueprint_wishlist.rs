use std::sync::Arc;

use gpui_kit::{
    base::Disableable,
    component::{
        Icon, IconName,
        button::{Button, ButtonVariants},
    },
    prelude::FluentBuilder,
    *,
};
use uuid::Uuid;

use crate::{
    backend::{ApiError, Authenticated, BlueprintWish, Member, SharedBlueprint},
    blueprint_wiki::Entry,
    blueprints::{Catalog, action_row, detail_row, row},
    connection::Connection,
    corporation::Corporation,
    dashboard::{data_error, muted},
    table_sort::{self, Key, Table},
    theme::{BACKGROUND, HEADING, card},
};

enum Change {
    Loaded(Vec<BlueprintWish>),
    Added(BlueprintWish),
    Deleted(String),
}

pub(super) struct Wishlist {
    api: Arc<Authenticated>,
    account: WeakEntity<Connection>,
    catalog: WeakEntity<Catalog>,
    corporation: WeakEntity<Corporation>,
    rows: Vec<BlueprintWish>,
    loaded: bool,
    busy: bool,
    refresh_pending: bool,
    error: Option<String>,
}

impl Wishlist {
    pub(super) fn new(
        api: Arc<Authenticated>,
        account: WeakEntity<Connection>,
        catalog: WeakEntity<Catalog>,
        corporation: &Entity<Corporation>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(corporation, |_, _, cx| cx.notify()).detach();
        if let Some(account) = account.upgrade() {
            cx.observe(&account, |_, _, cx| cx.notify()).detach();
        }
        Self {
            api,
            account,
            catalog,
            corporation: corporation.downgrade(),
            rows: Vec::new(),
            loaded: false,
            busy: false,
            refresh_pending: false,
            error: None,
        }
    }

    pub(super) fn load(&mut self, refresh: bool, cx: &mut Context<Self>) {
        if self.busy {
            self.refresh_pending |= refresh;
        } else if refresh || !self.loaded {
            self.request(|api| api.blueprint_wishlist().map(Change::Loaded), cx);
        }
    }

    pub(super) fn invalidate(&mut self, visible: bool, cx: &mut Context<Self>) {
        self.loaded = false;
        if visible {
            self.load(true, cx);
        }
    }

    fn request(
        &mut self,
        operation: impl FnOnce(&Authenticated) -> Result<Change, ApiError> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        self.busy = true;
        self.error = None;
        let api = self.api.clone();
        let task = cx.background_spawn(async move { operation(&api) });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(Change::Loaded(rows)) => {
                        this.loaded = true;
                        this.rows = rows;
                        this.sort();
                    }
                    Ok(Change::Added(wish)) => {
                        this.rows.retain(|row| row.id != wish.id);
                        this.rows.push(wish);
                        this.sort();
                    }
                    Ok(Change::Deleted(id)) => this.rows.retain(|row| row.id != id),
                    Err(ApiError::InvalidToken) => {
                        let _ = this
                            .account
                            .update(cx, |account, cx| account.reject_token(&this.api, cx));
                        return;
                    }
                    Err(error) => this.error = Some(error.message()),
                }
                if std::mem::take(&mut this.refresh_pending) {
                    this.load(true, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn sort(&mut self) {
        self.rows.sort_by_cached_key(|wish| {
            (
                wish.name.to_lowercase(),
                wish.owner_name.to_lowercase(),
                wish.id.clone(),
            )
        });
    }

    fn member_id<'a>(&self, cx: &'a App) -> Option<&'a str> {
        let account = self.account.upgrade()?;
        let connection = account.read(cx);
        connection.api().filter(|api| Arc::ptr_eq(api, &self.api))?;
        Some(&connection.member()?.id)
    }

    fn already_wished(&self, id: Uuid, member: Option<&str>) -> bool {
        self.rows
            .iter()
            .any(|wish| wish.blueprint_uuid == id && Some(wish.owner_id.as_str()) == member)
    }

    fn add(&mut self, id: Uuid, name: String, category: Option<String>, cx: &mut Context<Self>) {
        let member = self.member_id(cx);
        if !self.busy && self.loaded && member.is_some() && !self.already_wished(id, member) {
            self.request(
                move |api| {
                    api.add_blueprint_wish(id, &name, category.as_deref())
                        .map(Change::Added)
                },
                cx,
            );
        }
    }

    fn delete(&mut self, id: String, cx: &mut Context<Self>) {
        let member = self.member_id(cx);
        if !self.busy
            && self
                .rows
                .iter()
                .any(|wish| wish.id == id && Some(wish.owner_id.as_str()) == member)
        {
            self.request(
                move |api| api.delete_blueprint_wish(&id).map(|()| Change::Deleted(id)),
                cx,
            );
        }
    }

    pub(super) fn need_button(view: &Entity<Self>, entry: &Entry, accent: u32, cx: &App) -> Button {
        let wishlist = view.read(cx);
        let member = wishlist.member_id(cx);
        let added = wishlist.already_wished(entry.id, member);
        let disabled = added || wishlist.busy || !wishlist.loaded || member.is_none();
        let id = entry.id;
        let name = entry.name.clone();
        let category = entry.category.clone();
        let view = view.clone();
        Button::new(SharedString::from(format!("blueprint-need-{id}")))
            .ghost()
            .label("+ WISHLIST")
            .px_2()
            .accessibility_label(if added {
                format!("{} · Déjà dans ta wishlist", name)
            } else {
                format!("Ajouter {} à la wishlist", name)
            })
            .when(added, |button| button.tooltip("Déjà dans ta wishlist"))
            .when(!disabled, |button| {
                button.bg(rgb(accent)).text_color(rgb(BACKGROUND))
            })
            .h(px(28.0))
            .disabled(disabled)
            .on_click(move |_, _, cx| {
                view.update(cx, |wishlist, cx| {
                    wishlist.add(id, name.clone(), category.clone(), cx)
                })
            })
    }

    pub(super) fn feedback(&self, view: &Entity<Self>) -> Option<Div> {
        if self.busy {
            return Some(muted("Mise à jour de la wishlist…"));
        }
        let error = self.error.clone()?;
        let view = view.clone();
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(data_error("blueprint-wishlist-error", error))
                .child(
                    Button::new("blueprint-wishlist-retry")
                        .ghost()
                        .label("Actualiser la wishlist")
                        .on_click(move |_, _, cx| {
                            view.update(cx, |wishlist, cx| wishlist.load(true, cx))
                        }),
                ),
        )
    }

    fn wish_row(
        &self,
        wish: &BlueprintWish,
        member: Option<&str>,
        possessed: bool,
        accent: u32,
        view: &Entity<Self>,
        cx: &App,
    ) -> Div {
        let action = div().when(Some(wish.owner_id.as_str()) == member, |cell| {
            let id = wish.id.clone();
            let view = view.clone();
            cell.child(
                crate::theme::delete_button(
                    format!("blueprint-wishlist-delete-{id}"),
                    format!("Supprimer {} de la wishlist", wish.name),
                )
                .h(px(28.0))
                .disabled(self.busy)
                .on_click(move |_, _, cx| {
                    view.update(cx, |wishlist, cx| wishlist.delete(id.clone(), cx))
                }),
            )
        });
        let category = if wish.category.is_empty() {
            "—".into()
        } else {
            wish.category.clone()
        };
        let holders = self.catalog.upgrade().map_or_else(String::new, |catalog| {
            catalog.read(cx).holders_for(&wish.name).to_owned()
        });
        let possession = div().when(possessed, |cell| {
            cell.child(
                div()
                    .id(format!("wishlist-possession-{}", wish.id))
                    .aria_label("Possédé par un autre membre de la corpo")
                    .child(Icon::new(IconName::Check).text_color(rgb(accent))),
            )
        });
        action_row(
            detail_row(
                self.api.clone(),
                self.corporation.clone(),
                SharedString::from(format!("blueprint-wish-{}", wish.id)),
                columns(
                    wish.name.clone(),
                    category,
                    wish.owner_name.clone(),
                    possession,
                ),
                wish.name.clone(),
                Some(wish.blueprint_uuid),
                holders,
            ),
            action,
        )
    }
}

impl Render for Wishlist {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let list = view.clone();
        let accent = self
            .account
            .upgrade()
            .map(|account| account.read(cx).accent())
            .unwrap_or_default()
            .color();
        let catalog = self.catalog.upgrade();
        let members = self
            .corporation
            .upgrade()
            .and_then(|corporation| corporation.read(cx).members.as_ref());
        let members = members.map_or(&[][..], |snapshot| snapshot.rows.as_slice());
        let mut order: Vec<_> = self
            .rows
            .iter()
            .enumerate()
            .map(|(index, wish)| {
                let possessed = catalog.as_ref().is_some_and(|catalog| {
                    catalog
                        .read(cx)
                        .recipe_for(&wish.name)
                        .is_some_and(|recipe| held_by_other_member(recipe, &wish.owner_id, members))
                });
                (index, possessed)
            })
            .collect();
        let member = self.member_id(cx);
        table_sort::sort(
            cx,
            Table::BlueprintWishlist,
            &mut order,
            |&(index, possessed), column| {
                let wish = &self.rows[index];
                match column {
                    0 => Key::text(wish.name.as_str()),
                    1 => Key::text(wish.category.as_str()),
                    2 => Key::text(wish.owner_name.as_str()),
                    3 => Key::integer(u8::from(possessed)),
                    _ => Key::integer(u8::from(Some(wish.owner_id.as_str()) == member)),
                }
            },
        );
        let [name, category, owner, possessed, action] = table_sort::headers_with(
            cx,
            Table::BlueprintWishlist,
            [
                "Blueprint",
                "Type",
                "Membre",
                "Possédé par la corpo",
                "Action",
            ],
            |_, _| {},
        );
        div()
            .flex()
            .flex_col()
            .gap_3()
            .flex_1()
            .min_h_0()
            .children(self.feedback(&view))
            .child(
                card()
                    .p_0()
                    .gap_0()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(
                        action_row(columns(name, category, owner, possessed), action)
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(HEADING)),
                    )
                    .when(self.loaded && self.rows.is_empty(), |table| {
                        table.child(muted("Aucun souhait.").p_3())
                    })
                    .when(!self.rows.is_empty(), |table| {
                        table.child(
                            uniform_list(
                                "blueprint-wishlist-rows",
                                order.len(),
                                move |range, _, cx| {
                                    let wishlist = list.read(cx);
                                    let member = wishlist.member_id(cx);
                                    range
                                        .map(|index| {
                                            let (index, possessed) = order[index];
                                            wishlist.wish_row(
                                                &wishlist.rows[index],
                                                member,
                                                possessed,
                                                accent,
                                                &list,
                                                cx,
                                            )
                                        })
                                        .collect()
                                },
                            )
                            .w_full()
                            .flex_1()
                            .min_h_0(),
                        )
                    }),
            )
    }
}

fn held_by_other_member(recipe: &SharedBlueprint, owner_id: &str, members: &[Member]) -> bool {
    members
        .iter()
        .any(|member| member.id != owner_id && recipe.held_by(&member.id, &member.handle))
}

fn columns(
    name: impl IntoElement,
    category: impl IntoElement,
    member: impl IntoElement,
    possessed: impl IntoElement,
) -> Div {
    row()
        .child(div().flex_1().min_w_0().truncate().child(name))
        .child(
            div()
                .w(px(150.0))
                .flex_shrink_0()
                .truncate()
                .child(category),
        )
        .child(div().flex_1().min_w_0().truncate().child(member))
        .child(
            div()
                .flex()
                .justify_center()
                .items_center()
                .w(px(150.0))
                .flex_shrink_0()
                .child(possessed),
        )
}

#[cfg(test)]
mod tests {
    use super::{Member, SharedBlueprint, held_by_other_member};
    use serde_json::json;

    #[test]
    fn wishlist_possession_requires_a_different_member_of_the_corporation() {
        let members: Vec<Member> = serde_json::from_value(json!([
            {"id":"owner-1","handle":"Alpha","display_name":"Alpha"},
            {"id":"owner-2","handle":"Bravo","display_name":"Bravo"}
        ]))
        .unwrap();
        let mut recipe: SharedBlueprint = serde_json::from_value(json!({
            "name":"Test", "holders":"ALPHA, bRaVo"
        }))
        .unwrap();
        assert!(held_by_other_member(&recipe, "owner-1", &members));
        recipe.holder_ids = Some(vec!["owner-1".into(), "former-member".into()]);
        assert!(!held_by_other_member(&recipe, "owner-1", &members));
        assert!(held_by_other_member(&recipe, "owner-2", &members));
        recipe.holder_ids = Some(vec![]);
        assert!(!held_by_other_member(&recipe, "owner-1", &members));
    }
}
