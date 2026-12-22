use std::time::Duration;

use corpo_core::storage::{read_json, write_json};
use gpui_kit::{
    base::Disableable,
    component::{
        button::{Button, ButtonVariants},
        date_picker::{DatePicker, DatePickerState},
        input::{Input, InputEvent, InputState},
        menu::{DropdownMenu, PopupMenuItem},
        time_field::TimePrecision,
    },
    prelude::FluentBuilder,
    *,
};
use jiff::{Timestamp, ZonedDateTime, civil::Weekday, tz::TimeZone};
use serde::{Deserialize, Serialize};

use crate::table_sort::{self, Key, Table};
use crate::{
    backend::Member,
    corporation::{Corporation, local_date},
    dashboard::{data_error, muted},
    expense_queue::PendingQueue,
    refinery_data::{
        Refinable, RefineryChange, RefineryJob, RefineryStatus, material_name, refinables,
    },
    theme::{BORDER, HEADING, Preferences, card, heading, panel_columns},
};

#[derive(Clone, Copy, PartialEq, Deserialize, Serialize)]
struct RefineryDefaults {
    yield_pct: f64,
    min_per_scu: f64,
}

impl Default for RefineryDefaults {
    fn default() -> Self {
        Self {
            yield_pct: 80.0,
            min_per_scu: 5.0,
        }
    }
}

impl RefineryDefaults {
    fn load() -> std::io::Result<Option<Self>> {
        Preferences::directory()
            .and_then(|folder| read_json(&folder.join("refinery-settings.json")))
    }
}

struct PendingJob {
    job: RefineryJob,
    error: Option<String>,
}

pub struct Refinery {
    data: Entity<Corporation>,
    member: Member,
    accent: u32,
    queue: Result<PendingQueue<RefineryJob>, String>,
    drafts: Vec<PendingJob>,
    defaults: RefineryDefaults,
    quantity: Entity<InputState>,
    location: Entity<InputState>,
    deposited: Entity<DatePickerState>,
    yield_pct: Entity<InputState>,
    minutes: Entity<InputState>,
    ore: Option<String>,
    catalog: Vec<Refinable>,
    catalog_loading: bool,
    catalog_error: Option<String>,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
    _clock: Task<()>,
}

impl Refinery {
    pub fn new(
        data: Entity<Corporation>,
        endpoint: &str,
        member: Member,
        accent: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let settings = RefineryDefaults::load();
        let defaults = settings
            .as_ref()
            .ok()
            .copied()
            .flatten()
            .unwrap_or_default();
        let queue = PendingQueue::open(endpoint, &member.id).map_err(|error| error.to_string());
        let (drafts, queue_error) = match queue.as_ref().map_err(Clone::clone).and_then(
            |queue: &PendingQueue<RefineryJob>| queue.load().map_err(|error| error.to_string()),
        ) {
            Ok((jobs, unreadable)) => (
                jobs.into_iter()
                    .map(|job| PendingJob {
                        job,
                        error: Some("Confirmation en attente.".into()),
                    })
                    .collect(),
                (unreadable > 0).then(|| format!("{unreadable} dépôt(s) en attente illisible(s).")),
            ),
            Err(error) => (Vec::new(), Some(error)),
        };
        let quantity = cx.new(|cx| InputState::new(window, cx).placeholder("Quantité (SCU)"));
        let location = cx.new(|cx| InputState::new(window, cx).placeholder("Lieu de raffinage"));
        let yield_pct =
            cx.new(|cx| InputState::new(window, cx).default_value(number(defaults.yield_pct)));
        let minutes =
            cx.new(|cx| InputState::new(window, cx).default_value(number(defaults.min_per_scu)));
        let deposited = cx.new(|cx| {
            let mut picker = DatePickerState::new(window, cx)
                .first_day_of_week(Weekday::Monday)
                .time_precision(TimePrecision::Minute)
                .date_format("%d/%m/%Y %H:%M");
            picker.set_date_time(ZonedDateTime::now().datetime(), window, cx);
            picker
        });
        let mut subscriptions: Vec<_> = [&quantity, &location]
            .into_iter()
            .map(|input| {
                cx.subscribe_in(input, window, |this, _, event, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        this.submit(window, cx);
                    }
                })
            })
            .collect();
        subscriptions.extend([&yield_pct, &minutes].into_iter().map(|input| {
            cx.subscribe(input, |this, _, event, cx| {
                if matches!(event, InputEvent::Change)
                    && let Some(defaults) = this.read_defaults(cx)
                {
                    if let Err(error) = this.save_defaults(defaults) {
                        this.error = Some(error);
                    }
                    cx.notify();
                }
            })
        }));
        subscriptions.push(cx.observe(&data, |this: &mut Self, data, cx| {
            if let Some(snapshot) = &data.read(cx).refinery {
                let confirmed: Vec<_> = this
                    .drafts
                    .iter()
                    .filter(|draft| draft.job.confirmed_in(&snapshot.rows, &this.member.id))
                    .map(|draft| draft.job.id.clone())
                    .collect();
                for id in confirmed {
                    this.confirm(&id);
                }
            }
            cx.notify();
        }));
        let clock = cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(30))
                    .await;
                if view.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        Self {
            data,
            member,
            accent,
            queue,
            drafts,
            defaults,
            quantity,
            location,
            deposited,
            yield_pct,
            minutes,
            ore: None,
            catalog: Vec::new(),
            catalog_loading: false,
            catalog_error: None,
            error: queue_error.or_else(|| {
                settings
                    .err()
                    .map(|error| format!("Paramètres de fonderie illisibles. {error}"))
            }),
            _subscriptions: subscriptions,
            _clock: clock,
        }
    }

    pub fn load_catalog(&mut self, cx: &mut Context<Self>) {
        if self.catalog_loading {
            return;
        }
        self.catalog_loading = true;
        self.catalog_error = None;
        let request = cx.background_spawn(async { refinables() });
        cx.spawn(async move |view, cx| {
            let result = request.await;
            let _ = view.update(cx, |this, cx| {
                this.catalog_loading = false;
                match result {
                    Ok(catalog) => this.catalog = catalog,
                    Err(error) => this.catalog_error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn read_defaults(&self, cx: &App) -> Option<RefineryDefaults> {
        let yield_pct = decimal(&self.yield_pct.read(cx).value())
            .filter(|value| (1.0..=100.0).contains(value))?;
        let min_per_scu = decimal(&self.minutes.read(cx).value()).filter(|value| *value >= 0.1)?;
        Some(RefineryDefaults {
            yield_pct,
            min_per_scu,
        })
    }

    fn save_defaults(&mut self, defaults: RefineryDefaults) -> Result<(), String> {
        if defaults == self.defaults {
            return Ok(());
        }
        Preferences::directory()
            .and_then(|folder| write_json(&folder.join("refinery-settings.json"), &defaults))
            .map_err(|error| format!("Impossible de conserver les réglages. {error}"))?;
        self.defaults = defaults;
        Ok(())
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.data.read(cx).reading || self.data.read(cx).saving {
            return;
        }
        let ore = self
            .catalog
            .iter()
            .find(|ore| Some(&ore.id) == self.ore.as_ref());
        let scu = decimal(&self.quantity.read(cx).value()).filter(|value| *value > 0.0);
        let deposit = self
            .deposited
            .read(cx)
            .date_time()
            .start()
            .and_then(|time| TimeZone::system().to_timestamp(time).ok());
        let (Some(ore), Some(scu), Some(deposit), Some(defaults)) =
            (ore, scu, deposit, self.read_defaults(cx))
        else {
            self.error = Some("Choisis un minerai et une date, puis vérifie la quantité, le rendement (1 à 100 %) et le temps de raffinage (au moins 0,1 min/SCU).".into());
            cx.notify();
            return;
        };
        let job = RefineryJob {
            id: format!("ref_{}", uuid::Uuid::new_v4()),
            ore_uuid: ore.id.clone(),
            ore_name: ore.ore.clone(),
            refined_name: ore.refined.clone(),
            scu,
            deposited_at: deposit.to_string(),
            min_per_scu: defaults.min_per_scu,
            yield_pct: defaults.yield_pct,
            location: self.location.read(cx).value().trim().to_owned(),
            status: RefineryStatus::Running,
            owner: Some(self.member.handle.clone()),
            owner_id: Some(self.member.id.clone()),
            created_at: Timestamp::now().to_string(),
        };
        let saved = if job.end().is_none() || !job.output().is_finite() {
            Err("La quantité ou la durée de raffinage est trop élevée.".into())
        } else {
            self.save_defaults(defaults).and_then(|()| {
                self.queue.as_ref().map_err(Clone::clone).and_then(|queue| {
                    queue.save(&job).map_err(|error| {
                        format!("Impossible de conserver le dépôt en attente. {error}")
                    })
                })
            })
        };
        if let Err(error) = saved {
            self.error = Some(error);
            cx.notify();
            return;
        }
        self.drafts.push(PendingJob {
            job: job.clone(),
            error: None,
        });
        for input in [&self.quantity, &self.location] {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
        self.change(RefineryChange::Create(job), cx);
    }

    fn confirm(&mut self, id: &str) {
        if let Ok(queue) = &self.queue
            && let Err(error) = queue.remove(id)
        {
            self.error = Some(format!(
                "Dépôt confirmé. Impossible de nettoyer le brouillon. {error}"
            ));
        }
        self.drafts.retain(|draft| draft.job.id != id);
    }

    fn change(&mut self, change: RefineryChange, cx: &mut Context<Self>) {
        let id = change.id().to_owned();
        let creating = matches!(&change, RefineryChange::Create(_));
        if creating && let Some(draft) = self.drafts.iter_mut().find(|draft| draft.job.id == id) {
            draft.error = None;
        }
        self.error = None;
        let view = cx.weak_entity();
        self.data.update(cx, |data, cx| {
            data.change_refinery(
                change,
                move |outcome, cx| {
                    cx.defer(move |cx| {
                        let _ = view.update(cx, |this, cx| {
                            match outcome {
                                Ok(()) if creating => this.confirm(&id),
                                Ok(()) => {}
                                Err(error) => {
                                    if creating
                                        && let Some(draft) =
                                            this.drafts.iter_mut().find(|draft| draft.job.id == id)
                                    {
                                        draft.error = Some(error);
                                    } else {
                                        this.error = Some(error);
                                    }
                                }
                            }
                            cx.notify();
                        });
                    });
                },
                cx,
            );
        });
        cx.notify();
    }

    fn delete(&self, id: String, ore: &str, window: &mut Window, cx: &mut Context<Self>) {
        let answer = crate::confirmation::confirm(
            window,
            cx,
            "Supprimer ce dépôt de fonderie ?",
            Some(ore),
            crate::confirmation::Action::Delete,
        );
        cx.spawn(async move |view, cx| {
            if answer.recv().await.is_ok() {
                let _ = view.update(cx, |this, cx| this.change(RefineryChange::Delete(id), cx));
            }
        })
        .detach();
    }

    fn ore_picker(&self, busy: bool, cx: &Context<Self>) -> impl IntoElement {
        let view = cx.weak_entity();
        let choices: Vec<_> = self
            .catalog
            .iter()
            .map(|ore| (ore.id.clone(), format!("{} → {}", ore.ore, ore.refined)))
            .collect();
        let picked = self.ore.clone();
        let title = choices
            .iter()
            .find(|(id, _)| Some(id) == picked.as_ref())
            .map_or("Minerai à raffiner…", |(_, label)| label.as_str());
        Button::new("refinery-ore")
            .ghost()
            .dropdown_caret(true)
            .label(title.to_owned())
            .disabled(busy || choices.is_empty())
            .dropdown_menu(move |mut menu, _, _| {
                for (id, label) in &choices {
                    let view = view.clone();
                    let checked = Some(id) == picked.as_ref();
                    let id = id.clone();
                    menu = menu.item(PopupMenuItem::new(label.clone()).checked(checked).on_click(
                        move |_, _, cx| {
                            let _ = view.update(cx, |this, cx| {
                                this.ore = Some(id.clone());
                                cx.notify();
                            });
                        },
                    ));
                }
                menu
            })
    }

    fn job_actions(
        &self,
        job: &RefineryJob,
        draft: Option<&PendingJob>,
        busy: bool,
        cx: &Context<Self>,
    ) -> Div {
        let id = job.id.clone();
        if let Some(draft) = draft {
            return match &draft.error {
                None => div().child(muted("Enregistrement…")),
                Some(error) => {
                    let job = job.clone();
                    div().child(
                        Button::new(format!("refinery-retry-{id}"))
                            .ghost()
                            .label("Réessayer")
                            .tooltip(error.clone())
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.change(RefineryChange::Create(job.clone()), cx);
                            })),
                    )
                }
            };
        }
        let actor = self
            .data
            .read(cx)
            .members
            .as_ref()
            .and_then(|snapshot| snapshot.rows.iter().find(|row| row.id == self.member.id))
            .unwrap_or(&self.member);
        if !job.can_manage(actor) {
            return div();
        }
        let (status, label) = match job.status {
            RefineryStatus::Running => (RefineryStatus::Done, "Marquer récupéré"),
            RefineryStatus::Done => (RefineryStatus::Running, "Rouvrir"),
        };
        let status_id = id.clone();
        let ore = material_name(&job.ore_name);
        div()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(
                Button::new(format!("refinery-status-{id}"))
                    .primary()
                    .label(label)
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.change(RefineryChange::Status(status_id.clone(), status), cx)
                    })),
            )
            .child(
                crate::theme::delete_button(
                    format!("refinery-delete-{id}"),
                    "Supprimer le dépôt de fonderie",
                )
                .disabled(busy)
                .on_click(
                    cx.listener(move |this, _, window, cx| {
                        this.delete(id.clone(), &ore, window, cx)
                    }),
                ),
            )
    }

    fn running_card(
        &self,
        job: &RefineryJob,
        draft: Option<&PendingJob>,
        now: Timestamp,
        busy: bool,
        cx: &Context<Self>,
    ) -> Div {
        let end = job.end();
        let ready = end.is_some_and(|end| now >= end);
        let percent = progress(job, now);
        let color = if ready { 0x3ddc97 } else { self.accent };
        card()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .gap_2()
                    .justify_between()
                    .child(heading(format!(
                        "{} → {}",
                        material_name(&job.ore_name),
                        material_name(&job.refined_name)
                    )))
                    .child(div().text_color(rgb(color)).child(if ready {
                        "Prêt"
                    } else {
                        "En cours"
                    })),
            )
            .child(muted(format!(
                "{} SCU déposés le {}{}",
                number(job.scu),
                time_label(job.deposit()),
                if job.location.is_empty() {
                    String::new()
                } else {
                    format!(" · {}", job.location)
                }
            )))
            .child(muted(format!(
                "Fin prévue {} · Produit estimé {} SCU · Rendement {} %",
                time_label(end),
                number(job.output()),
                number(job.yield_pct)
            )))
            .child(
                div()
                    .w_full()
                    .h(px(8.0))
                    .rounded_full()
                    .overflow_hidden()
                    .bg(rgba(0x48618a40))
                    .child(div().h_full().w(relative(percent as f32)).bg(rgb(color))),
            )
            .child(self.job_actions(job, draft, busy, cx))
    }
}

impl Render for Refinery {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let data = self.data.read(cx);
        let jobs = data
            .refinery
            .as_ref()
            .map_or(&[][..], |snapshot| snapshot.rows.as_slice());
        let busy = data.reading || data.saving;
        let drafts = self
            .drafts
            .iter()
            .filter(|draft| !draft.job.confirmed_in(jobs, &self.member.id));
        let mut running: Vec<_> = jobs
            .iter()
            .filter(|job| job.status == RefineryStatus::Running)
            .map(|job| (job, None))
            .chain(drafts.map(|draft| (&draft.job, Some(draft))))
            .collect();
        running.sort_by_cached_key(|(job, _)| job.end());
        let mut done: Vec<_> = jobs
            .iter()
            .filter(|job| job.status == RefineryStatus::Done)
            .collect();
        table_sort::sort(
            cx,
            Table::RefineryDone,
            &mut done,
            |job, column| match column {
                0 => Key::text(material_name(&job.ore_name)),
                1 => Key::text(material_name(&job.refined_name)),
                2 => Key::float(job.scu),
                3 => Key::float(job.output()),
                4 => Key::time(job.deposit()),
                5 => Key::time(job.end()),
                _ => unreachable!(),
            },
        );
        let mut catalog: Vec<_> = self.catalog.iter().collect();
        table_sort::sort(
            cx,
            Table::RefineryCatalog,
            &mut catalog,
            |ore, column| match column {
                0 => Key::text(ore.ore.as_str()),
                1 => Key::text(ore.refined.as_str()),
                2 => Key::text(ore.tier.as_str()),
                _ => unreachable!(),
            },
        );
        let now = Timestamp::now();
        let jobs_message = if data.reading {
            "Chargement des dépôts…"
        } else {
            "Aucun dépôt en cours."
        };
        let catalogue_message = if self.catalog_loading {
            "Chargement du catalogue…"
        } else {
            "Aucun minerai raffinable disponible."
        };

        div()
            .id("refinery-scroll")
            .flex()
            .flex_col()
            .gap_3()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(muted(
                        "Suivi des dépôts, du rendement et de l’heure de fin du raffinage.",
                    ))
                    .child(
                        Button::new("refinery-refresh")
                            .ghost()
                            .label("Actualiser")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.error = None;
                                this.data.update(cx, |data, cx| data.load(true, cx));
                                this.load_catalog(cx);
                            })),
                    ),
            )
            .children(
                self.error
                    .as_ref()
                    .or(data.error.as_ref())
                    .map(|error| data_error("refinery-error", error.clone())),
            )
            .child(
                div().flex().gap_3().children(
                    [
                        ("Dépôts en cours", running.len()),
                        ("Minerais raffinables", self.catalog.len()),
                        ("Dépôts terminés", done.len()),
                    ]
                    .map(|(label, count)| {
                        card()
                            .flex_1()
                            .gap_1()
                            .child(heading(count.to_string()).text_size(px(23.0)))
                            .child(muted(label))
                    }),
                ),
            )
            .child(
                card().child(heading("Nouveau dépôt")).child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(self.ore_picker(busy, cx))
                        .child(
                            div().w(px(125.0)).child(
                                Input::new(&self.quantity)
                                    .w_full()
                                    .disabled(busy)
                                    .accessibility_id("refinery.quantity"),
                            ),
                        )
                        .child(
                            div().w(px(195.0)).child(
                                DatePicker::new(&self.deposited)
                                    .w_full()
                                    .placeholder("Date et heure du dépôt")
                                    .disabled(busy),
                            ),
                        )
                        .child(
                            div().flex_1().min_w(px(150.0)).child(
                                Input::new(&self.location)
                                    .w_full()
                                    .disabled(busy)
                                    .accessibility_id("refinery.location"),
                            ),
                        )
                        .child(
                            Button::new("refinery-submit")
                                .primary()
                                .label("Déposer à la fonderie")
                                .disabled(busy || self.catalog.is_empty())
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.submit(window, cx)),
                                ),
                        ),
                ),
            )
            .child(
                card().child(
                    div()
                        .flex()
                        .gap_3()
                        .child(
                            div().w(px(170.0)).child(muted("Rendement (%)")).child(
                                Input::new(&self.yield_pct)
                                    .w_full()
                                    .accessibility_id("refinery.yield"),
                            ),
                        )
                        .child(
                            div()
                                .w(px(210.0))
                                .child(muted("Temps de raffinage (min/SCU)"))
                                .child(
                                    Input::new(&self.minutes)
                                        .w_full()
                                        .accessibility_id("refinery.minutes"),
                                ),
                        )
                        .child(muted("Appliqués aux prochains dépôts.").flex_1().self_end()),
                ),
            )
            .child(heading("En cours"))
            .when(running.is_empty(), |view| view.child(muted(jobs_message)))
            .when(!running.is_empty(), |view| {
                view.child(panel_columns(
                    crate::theme::workspace_width(window.viewport_size().width),
                    running
                        .iter()
                        .map(|(job, draft)| self.running_card(job, *draft, now, busy, cx)),
                ))
            })
            .when(!done.is_empty(), |view| {
                view.child(heading("Terminés")).child(
                    card()
                        .p_0()
                        .gap_0()
                        .child(table_header(
                            cx,
                            Table::RefineryDone,
                            [
                                "Minerai", "Raffiné", "SCU", "Produit", "Dépôt", "Fin", "Actions",
                            ],
                        ))
                        .children(done.iter().map(|job| {
                            table_row()
                                .children(
                                    [
                                        material_name(&job.ore_name),
                                        material_name(&job.refined_name),
                                        number(job.scu),
                                        format!("{} SCU", number(job.output())),
                                        time_label(job.deposit()),
                                        time_label(job.end()),
                                    ]
                                    .map(|value| table_cell().child(value)),
                                )
                                .child(table_cell().child(self.job_actions(job, None, busy, cx)))
                        })),
                )
            })
            .child(heading("Catalogue de raffinage"))
            .children(
                self.catalog_error
                    .as_ref()
                    .map(|error| data_error("refinery-catalog-error", error.clone())),
            )
            .child(
                card()
                    .p_0()
                    .gap_0()
                    .child(table_header(
                        cx,
                        Table::RefineryCatalog,
                        ["Minerai", "Matériau raffiné", "Rareté"],
                    ))
                    .children(catalog.into_iter().map(|ore| {
                        table_row().children(
                            [&ore.ore, &ore.refined, &ore.tier]
                                .map(|value| table_cell().child(value.clone())),
                        )
                    }))
                    .when(
                        self.catalog.is_empty() && self.catalog_error.is_none(),
                        |table| table.child(muted(catalogue_message).p_3()),
                    ),
            )
    }
}

fn number(value: f64) -> String {
    value.to_string().replace('.', ",")
}

fn decimal(text: &str) -> Option<f64> {
    let value = text.trim().replace(',', ".").parse::<f64>().ok()?;
    value.is_finite().then_some(value)
}

fn time_label(time: Option<Timestamp>) -> String {
    time.map_or_else(|| "—".into(), |time| local_date(time, true))
}

fn progress(job: &RefineryJob, now: Timestamp) -> f64 {
    let Some((start, end)) = job.deposit().zip(job.end()) else {
        return 0.0;
    };
    if end <= start {
        return 1.0;
    }
    let duration = end.as_millisecond() - start.as_millisecond();
    ((now.as_millisecond() - start.as_millisecond()) as f64 / duration as f64).clamp(0.0, 1.0)
}

fn table_row() -> Div {
    div()
        .flex()
        .w_full()
        .items_center()
        .gap_2()
        .px_3()
        .py_2()
        .border_b_1()
        .border_color(rgba(BORDER))
}

fn table_cell() -> Div {
    div().min_w_0().flex_1()
}

fn table_header<const N: usize>(
    cx: &Context<Refinery>,
    table: Table,
    labels: [&'static str; N],
) -> Div {
    table_row()
        .font_weight(FontWeight::BOLD)
        .text_color(rgb(HEADING))
        .children(labels.into_iter().enumerate().map(|(column, label)| {
            table_cell().child(table_sort::header(cx, table, column, label))
        }))
}
