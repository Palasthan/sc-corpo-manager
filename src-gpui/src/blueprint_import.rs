use std::{
    collections::{BTreeSet, HashMap},
    path::Path,
    sync::Arc,
};

use corpo_core::blueprint_import::{self, Analysis, ImportState, PendingRecipe};
use gpui_kit::{
    base::Disableable,
    component::{
        button::{Button, ButtonVariants},
        checkbox::Checkbox,
        input::{Input, InputEvent, InputState},
    },
    prelude::FluentBuilder,
    *,
};

use crate::{
    backend::{ApiError, Authenticated},
    connection::Connection,
    dashboard::{data_error, muted},
    theme::{card, heading},
};

pub struct Imported {
    pub wishlist_removed: usize,
}

pub struct BlueprintImport {
    api: Arc<Authenticated>,
    account: WeakEntity<Connection>,
    state: ImportState,
    folder: Entity<InputState>,
    search: Entity<InputState>,
    analysis: Option<Analysis>,
    selected: BTreeSet<String>,
    review: Option<PendingRecipe>,
    busy: bool,
    progress: Option<String>,
    status: Option<String>,
    error: Option<String>,
}

impl EventEmitter<Imported> for BlueprintImport {}

impl BlueprintImport {
    pub fn new(
        api: Arc<Authenticated>,
        account: WeakEntity<Connection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (folder, error) = match blueprint_import::blueprint_folder() {
            Ok(folder) => (folder, None),
            Err(error) => (String::new(), Some(error)),
        };
        let folder = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(folder)
                .placeholder("Dossier StarCitizen ou LIVE")
        });
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Nom ou catégorie"));
        cx.subscribe_in(&folder, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.scan(true, window, cx);
            }
        })
        .detach();
        cx.subscribe(&search, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        cx.subscribe(&folder, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        Self {
            api,
            account,
            state: ImportState::default(),
            folder,
            search,
            analysis: None,
            selected: BTreeSet::new(),
            review: None,
            busy: false,
            progress: None,
            status: None,
            error,
        }
    }

    fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.error = None;
        let path = self.folder.read(cx).value().trim().to_owned();
        let task = cx.background_spawn(async move {
            let mut dialog = rfd::FileDialog::new().set_title("Choisir le dossier Star Citizen");
            if Path::new(&path).is_dir() {
                dialog = dialog.set_directory(path);
            }
            dialog.pick_folder()
        });
        cx.spawn_in(window, async move |view, cx| {
            let selected = task.await;
            let _ = cx.update(|window, cx| {
                let _ = view.update(cx, |this, cx| {
                    if let Some(path) = selected {
                        let folder = path.to_string_lossy().into_owned();
                        match blueprint_import::save_blueprint_folder(&folder) {
                            Ok(()) => {
                                let _ = this.account.update(cx, |account, cx| {
                                    account.blueprint_folder = folder;
                                    cx.notify();
                                });
                            }
                            Err(error) => this.error = Some(error),
                        }
                        this.folder.update(cx, |input, cx| {
                            input.set_value(path.to_string_lossy().into_owned(), window, cx)
                        });
                    }
                    this.busy = false;
                    cx.notify();
                });
            });
        })
        .detach();
        cx.notify();
    }

    fn scan(&mut self, read_logs: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let folder = self.folder.read(cx).value().trim().to_owned();
        if read_logs && folder.is_empty() {
            return;
        }
        self.busy = true;
        self.error = None;
        self.status = None;
        self.progress = Some("Préparation de l’analyse…".into());
        let state = self.state.clone();
        let (progress, updates) = async_channel::unbounded();
        let scanned_folder = folder.clone();
        let task = cx.background_spawn(async move {
            blueprint_import::scan_blueprints(
                read_logs.then_some(folder.as_str()),
                |text| {
                    let _ = progress.try_send(text);
                },
                &state,
            )
        });
        cx.spawn_in(window, async move |view, cx| {
            while let Ok(message) = updates.recv().await {
                if view.update(cx, |this, cx| {
                    this.progress = Some(message);
                    cx.notify();
                }).is_err() {
                    return;
                }
            }
            let result = task.await;
            let _ = cx.update(|window, cx| {
                let _ = view.update(cx, |this, cx| {
                    this.busy = false;
                    this.progress = None;
                    match result {
                        Ok(analysis) => {
                            if read_logs && analysis.profile_warning.is_none() {
                                let _ = this.account.update(cx, |account, cx| {
                                    account.blueprint_folder = scanned_folder;
                                    cx.notify();
                                });
                            }
                            this.status = Some(if read_logs {
                                format!("Journaux lus · {} — Recettes reconnues · {} — Notifications non reconnues · {}",
                                    analysis.files_read, analysis.recipes.len(), analysis.unknown)
                            } else {
                                format!("{} recette(s) dans le référentiel.", analysis.catalog.len())
                            });
                            this.selected = analysis.recipes.iter().cloned().collect();
                            this.analysis = Some(analysis);
                            this.review = None;
                            this.search.update(cx, |input, cx| input.set_value("", window, cx));
                        }
                        Err(error) => this.error = Some(error),
                    }
                    cx.notify();
                });
            });
        }).detach();
        cx.notify();
    }

    fn add(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(analysis) = self.analysis.as_mut() else {
            return;
        };
        if self.busy {
            return;
        }
        self.error = None;
        if let Some(review) = &self.review {
            if let Err(error) = blueprint_import::associate_blueprint(&review.key, key, &self.state)
            {
                self.error = Some(error);
                cx.notify();
                return;
            }
            analysis.pending.retain(|entry| entry.key != review.key);
        }
        if !analysis.recipes.iter().any(|recipe| recipe == key) {
            analysis.recipes.push(key.to_owned());
        }
        self.selected.insert(key.to_owned());
        self.review = None;
        self.search
            .update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.selected.is_empty() {
            return;
        }
        let current_session = self.account.upgrade().is_some_and(|account| {
            account
                .read(cx)
                .api()
                .is_some_and(|api| Arc::ptr_eq(api, &self.api))
        });
        if !current_session {
            return;
        }
        let keys: Vec<_> = self.selected.iter().cloned().collect();
        let payload = match blueprint_import::prepare_blueprint_import(&keys, &self.state) {
            Ok(payload) => payload,
            Err(error) => {
                self.error = Some(error);
                cx.notify();
                return;
            }
        };
        self.busy = true;
        self.error = None;
        self.progress = Some("Envoi de la sélection au classeur…".into());
        let api = self.api.clone();
        #[cfg(windows)]
        let pending_write = crate::updates::PendingWrite::new();
        let task = cx.background_spawn(async move { api.import_blueprints(payload) });
        cx.spawn(async move |view, cx| {
            #[cfg(windows)]
            let _pending_write = pending_write;
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                this.busy = false;
                this.progress = None;
                match result {
                    Ok(result) => {
                        let mut status = format!(
                            "{} · {} ajoutée(s) · {} déjà présente(s).",
                            result.player, result.added, result.existing
                        );
                        if result.wishlist_removed > 0 {
                            status.push_str(&format!(
                                " {} souhait(s) retiré(s) de ta wishlist.",
                                result.wishlist_removed
                            ));
                        }
                        this.status = Some(status);
                        cx.emit(Imported {
                            wishlist_removed: result.wishlist_removed,
                        });
                    }
                    Err(ApiError::InvalidToken) => {
                        let _ = this
                            .account
                            .update(cx, |account, cx| account.reject_token(&this.api, cx));
                    }
                    Err(error) => this.error = Some(error.message()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn scan_controls(&self, cx: &Context<Self>) -> Div {
        let has_folder = !self.folder.read(cx).value().trim().is_empty();
        card()
            .child(heading("Journaux Star Citizen"))
            .child(muted("Ce dossier sert aussi à partager automatiquement ta shard, ta position et l’heure du dernier changement avec la corporation."))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.folder)
                                .w_full()
                                .accessibility_id("blueprints.import.folder")
                                .disabled(self.busy),
                        ),
                    )
                    .child(
                        Button::new("choose-folder")
                            .label("Parcourir…")
                            .disabled(self.busy)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.choose_folder(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("scan-logs")
                            .primary()
                            .label("Analyser les journaux")
                            .disabled(self.busy || !has_folder)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.scan(true, window, cx)),
                            ),
                    ),
            )
            .when(self.analysis.is_none(), |panel| {
                panel.child(
                    Button::new("manual-catalog")
                        .ghost()
                        .label("Ouvrir le catalogue pour un ajout manuel")
                        .disabled(self.busy)
                        .on_click(cx.listener(|this, _, window, cx| this.scan(false, window, cx))),
                )
            })
            .children(
                self.progress
                    .as_ref()
                    .or(self.status.as_ref())
                    .map(|message| {
                        muted(message.clone())
                            .id("import-status")
                            .role(Role::Status)
                            .aria_label(message.clone())
                    }),
            )
            .children(
                self.error
                    .iter()
                    .map(|message| data_error("import-error", message.clone())),
            )
    }

    fn search_catalog(&self, analysis: &Analysis, cx: &Context<Self>) -> Div {
        let query = blueprint_import::recipe_key(&self.search.read(cx).value());
        let matches: Vec<_> = if query.is_empty() {
            Vec::new()
        } else {
            analysis
                .catalog
                .iter()
                .filter(|recipe| {
                    recipe.key.contains(&query) || recipe.category.to_lowercase().contains(&query)
                })
                .take(12)
                .collect()
        };
        let title = self.review.as_ref().map_or_else(
            || "Ajouter une recette du catalogue".into(),
            |review| format!("Identifier « {} »", review.name),
        );
        card()
            .child(heading(title))
            .child(
                Input::new(&self.search)
                    .w_full()
                    .accessibility_id("blueprints.import.search")
                    .disabled(self.busy),
            )
            .when(self.review.is_some(), |panel| {
                panel.child(
                    Button::new("cancel-review")
                        .ghost()
                        .label("Annuler l’identification")
                        .disabled(self.busy)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.review = None;
                            this.search
                                .update(cx, |input, cx| input.set_value("", window, cx));
                            cx.notify();
                        })),
                )
            })
            .when(!query.is_empty() && matches.is_empty(), |panel| {
                panel.child(muted("Aucune recette correspondante."))
            })
            .children(matches.into_iter().enumerate().map(|(index, recipe)| {
                let key = recipe.key.clone();
                let category = nonempty_category(&recipe.category);
                entry_line(
                    format!("{} · {category}", recipe.name),
                    Button::new(("import-add", index))
                        .label(if self.review.is_some() {
                            "Associer"
                        } else {
                            "Ajouter"
                        })
                        .disabled(self.busy)
                        .on_click(
                            cx.listener(move |this, _, window, cx| this.add(&key, window, cx)),
                        ),
                )
            }))
    }

    fn results(&self, analysis: &Analysis, cx: &Context<Self>) -> Div {
        let by_key: HashMap<_, _> = analysis
            .catalog
            .iter()
            .map(|recipe| (recipe.key.as_str(), recipe))
            .collect();
        card()
            .child(heading(format!(
                "Recettes à partager ({}/{})",
                self.selected.len(),
                analysis.recipes.len()
            )))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        Button::new("select-all")
                            .label("Tout sélectionner")
                            .disabled(self.busy || analysis.recipes.is_empty())
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(analysis) = &this.analysis {
                                    this.selected = analysis.recipes.iter().cloned().collect();
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("select-none")
                            .ghost()
                            .label("Tout désélectionner")
                            .disabled(self.busy || self.selected.is_empty())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.selected.clear();
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("send-import")
                            .primary()
                            .label("Envoyer à la corpo")
                            .disabled(self.busy || self.selected.is_empty())
                            .on_click(cx.listener(|this, _, _, cx| this.send(cx))),
                    ),
            )
            .children(analysis.recipes.iter().enumerate().map(|(index, key)| {
                let label = by_key.get(key.as_str()).map_or_else(
                    || key.clone(),
                    |recipe| format!("{} · {}", recipe.name, nonempty_category(&recipe.category)),
                );
                let key = key.clone();
                Checkbox::new(("share-recipe", index))
                    .label(label)
                    .checked(self.selected.contains(&key))
                    .disabled(self.busy)
                    .on_click(cx.listener(move |this, checked, _, cx| {
                        if *checked {
                            this.selected.insert(key.clone());
                        } else {
                            this.selected.remove(&key);
                        }
                        cx.notify();
                    }))
            }))
    }
}

impl Render for BlueprintImport {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("blueprint-import-scroll")
            .flex()
            .flex_col()
            .gap_3()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(self.scan_controls(cx))
            .when_some(self.analysis.as_ref(), |page, analysis| {
                page.children(
                    analysis
                        .profile_warning
                        .iter()
                        .map(|warning| muted(warning.clone())),
                )
                .when(!analysis.unread.is_empty(), |page| {
                    page.child(muted(format!(
                        "Fichiers absents ou illisibles · {}",
                        analysis.unread.join(", ")
                    )))
                })
                .when(!analysis.pending.is_empty(), |page| {
                    page.child(
                        card()
                            .child(heading(format!(
                                "À identifier ({})",
                                analysis.pending.len()
                            )))
                            .children(analysis.pending.iter().enumerate().map(|(index, entry)| {
                                let entry = entry.clone();
                                entry_line(
                                    format!("{} · {}:{}", entry.name, entry.source, entry.line),
                                    Button::new(("identify-recipe", index))
                                        .label("Identifier")
                                        .disabled(self.busy)
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.review = Some(entry.clone());
                                            this.search.update(cx, |input, cx| {
                                                input.set_value("", window, cx)
                                            });
                                            this.search.read(cx).focus_handle(cx).focus(window, cx);
                                            cx.notify();
                                        })),
                                )
                            })),
                    )
                })
                .child(self.search_catalog(analysis, cx))
                .child(self.results(analysis, cx))
            })
    }
}

fn entry_line(label: String, button: Button) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .child(div().flex_1().min_w_0().truncate().child(label))
        .child(button)
}

fn nonempty_category(category: &str) -> &str {
    if category.is_empty() {
        "Non classée"
    } else {
        category
    }
}
