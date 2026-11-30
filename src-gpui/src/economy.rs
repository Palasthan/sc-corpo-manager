use std::collections::{HashMap, HashSet};

use gpui_kit::{
    base::Disableable,
    component::{
        button::{Button, ButtonVariants},
        input::{Input, InputEvent, InputState},
    },
    prelude::FluentBuilder,
    *,
};
use serde::{Deserialize, Serialize};

use crate::table_sort::{self, Key, Table};
use crate::{
    dashboard::{data_error, muted},
    expenses::auec,
    market::{self, Route, TerminalPrice},
    refinery::RefineryDefaults,
    refinery_data::{Refinable, material_name, refinables},
    theme::{BORDER, HEADING, Preferences, card, heading},
    vehicles, wiki,
};

#[derive(Default, PartialEq, Serialize, Deserialize)]
struct Settings {
    ship: String,
    cargo: f64,
}

struct MiningResult {
    ore: Refinable,
    terminal: String,
    sell_price: f64,
}

struct Prices {
    mining: Vec<MiningResult>,
    routes: Vec<Route>,
}

pub struct Economy {
    ship: Entity<InputState>,
    cargo: Entity<InputState>,
    query: Entity<InputState>,
    settings: Settings,
    names: Vec<String>,
    suggestions: bool,
    cargo_lookup: Option<String>,
    cargo_error: Option<String>,
    settings_error: Option<String>,
    refinery: RefineryDefaults,
    prices: Option<Prices>,
    loading: bool,
    progress: usize,
    error: Option<String>,
    _subscriptions: [Subscription; 3],
}

impl Economy {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let settings = Preferences::directory().and_then(|dir| {
            corpo_core::storage::read_json::<Settings>(&dir.join("economy-settings.json"))
        });
        let settings_error = settings
            .as_ref()
            .err()
            .map(|error| format!("Réglages d’économie illisibles. {error}"));
        let settings = settings.ok().flatten().unwrap_or_default();
        let ship = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Vaisseau (ex. C2 Hercules)")
                .default_value(settings.ship.clone())
        });
        let cargo = cx.new(|cx| {
            let input = InputState::new(window, cx).placeholder("SCU");
            if settings.cargo > 0.0 {
                input.default_value(settings.cargo.to_string())
            } else {
                input
            }
        });
        let query = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Rechercher une marchandise ou un terminal…")
        });
        let ship_events =
            cx.subscribe_in(&ship, window, |this, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } => this.load_cargo(window, cx),
                InputEvent::Change => {
                    this.suggestions = true;
                    this.cargo_error = None;
                    this.save_settings(cx);
                    let ship = this.ship.read(cx).value();
                    if this
                        .names
                        .iter()
                        .any(|name| name.eq_ignore_ascii_case(ship.trim()))
                    {
                        this.load_cargo(window, cx);
                    }
                    cx.notify();
                }
                InputEvent::Focus => {
                    this.suggestions = true;
                    cx.notify();
                }
                _ => {}
            });
        let cargo_events = cx.subscribe(&cargo, |this, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.save_settings(cx);
                cx.notify();
            }
        });
        let query_events = cx.subscribe(&query, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let task = cx.background_spawn(async { vehicles::names() });
        cx.spawn(async move |view, cx| {
            if let Ok(names) = task.await {
                let _ = view.update(cx, |this, cx| {
                    this.names = names;
                    cx.notify();
                });
            }
        })
        .detach();
        Self {
            ship,
            cargo,
            query,
            settings,
            names: Vec::new(),
            suggestions: false,
            cargo_lookup: None,
            cargo_error: None,
            settings_error,
            refinery: RefineryDefaults::default(),
            prices: None,
            loading: false,
            progress: 0,
            error: None,
            _subscriptions: [ship_events, cargo_events, query_events],
        }
    }

    pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refinery = RefineryDefaults::load()
            .ok()
            .flatten()
            .filter(|settings| {
                (1.0..=100.0).contains(&settings.yield_pct)
                    && settings.min_per_scu.is_finite()
                    && settings.min_per_scu > 0.0
            })
            .unwrap_or_default();
        if !self.settings.ship.is_empty() && self.settings.cargo == 0.0 {
            self.load_cargo(window, cx);
        }
        cx.notify();
    }

    fn cargo(&self, cx: &App) -> f64 {
        self.cargo
            .read(cx)
            .value()
            .trim()
            .replace(',', ".")
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite() && *value >= 0.0)
            .unwrap_or_default()
    }

    fn save_settings(&mut self, cx: &App) {
        let settings = Settings {
            ship: self.ship.read(cx).value().trim().to_owned(),
            cargo: self.cargo(cx),
        };
        if settings == self.settings {
            return;
        }
        match Preferences::directory().and_then(|dir| {
            corpo_core::storage::write_json(&dir.join("economy-settings.json"), &settings)
        }) {
            Ok(()) => {
                self.settings = settings;
                self.settings_error = None;
            }
            Err(error) => {
                self.settings_error = Some(format!("Impossible de mémoriser le vaisseau. {error}"))
            }
        }
    }

    fn load_cargo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ship = self.ship.read(cx).value().trim().to_owned();
        if ship.is_empty() || self.cargo_lookup.as_deref() == Some(ship.as_str()) {
            return;
        }
        self.suggestions = false;
        self.cargo_lookup = Some(ship.clone());
        self.cargo_error = None;
        let previous = self.cargo.read(cx).value();
        let lookup = ship.clone();
        let request = cx.background_spawn(async move { vehicles::find(&lookup) });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = cx.update(|window, cx| {
                let _ =
                    view.update(cx, |this, cx| {
                        if this.cargo_lookup.as_deref() != Some(ship.as_str()) {
                            return;
                        }
                        this.cargo_lookup = None;
                        if this.ship.read(cx).value().trim() == ship
                            && this.cargo.read(cx).value() == previous
                        {
                            match result {
                                Ok(Some(vehicle)) if vehicle.cargo != "—" => {
                                    if let Some(value) = vehicle.cargo.strip_suffix(" SCU") {
                                        this.cargo.update(cx, |input, cx| {
                                            input.set_value(value.to_owned(), window, cx)
                                        });
                                        this.save_settings(cx);
                                    }
                                }
                                Ok(_) => this.cargo_error = Some(
                                    "Capacité introuvable. Tu peux saisir les SCU manuellement."
                                        .into(),
                                ),
                                Err(error) => this.cargo_error = Some(error),
                            }
                        }
                        cx.notify();
                    });
            });
        })
        .detach();
        cx.notify();
    }

    fn load_prices(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        self.loading = true;
        self.error = None;
        self.progress = 0;
        let (sender, receiver) = async_channel::unbounded();
        let task = cx.background_spawn(async move {
            let client = wiki::wiki_client()?;
            let commodities = market::list_commodity_ids(&client, Some(2))?;
            let ores = refinables().unwrap_or_default();
            let mut found = HashSet::new();
            let ids: Vec<_> = ores
                .iter()
                .map(|ore| ore.refined_id.clone())
                .chain(commodities.into_iter().map(|row| row.uuid))
                .filter(|id| found.insert(id.clone()))
                .collect();
            let markets = market::fetch_markets(&client, &ids, |done, total| {
                let _ = sender.try_send(done.saturating_mul(100) / total.max(1));
            })?;
            let by_id: HashMap<_, _> = markets
                .iter()
                .map(|market| (market.uuid.as_str(), market))
                .collect();
            let mining = ores
                .into_iter()
                .filter_map(|ore| {
                    let sale = by_id.get(ore.refined_id.as_str())?.best_sell()?;
                    Some(MiningResult {
                        ore,
                        terminal: terminal_label(sale),
                        sell_price: sale.price_buy,
                    })
                })
                .collect();
            let mut routes = market::compute_routes(&markets);
            routes.truncate(60);
            Ok::<Prices, String>(Prices { mining, routes })
        });
        cx.spawn(async move |view, cx| {
            while let Ok(progress) = receiver.recv().await {
                if view
                    .update(cx, |this, cx| {
                        this.progress = progress;
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(prices) => this.prices = Some(prices),
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for Economy {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let cargo = self.cargo(cx);
        let query = self.query.read(cx).value().to_lowercase();
        let query = query.trim();
        let ship_query = self.ship.read(cx).value().to_lowercase();
        let ship_query = ship_query.trim();
        let cargo_loading = self
            .cargo_lookup
            .as_deref()
            .is_some_and(|ship| ship.eq_ignore_ascii_case(ship_query));
        let sale = |mining: &MiningResult| mining.sell_price * self.refinery.yield_pct / 100.0;
        let hourly = |mining: &MiningResult| sale(mining) * 60.0 / self.refinery.min_per_scu;
        let mut mining: Vec<_> = self
            .prices
            .iter()
            .flat_map(|prices| &prices.mining)
            .collect();
        mining.sort_by(|a, b| hourly(b).total_cmp(&hourly(a)));
        let best_mining = mining.first().map(|row| hourly(row));
        table_sort::sort(cx, Table::Mining, &mut mining, |ore, column| match column {
            0 => Key::text(ore.ore.ore.as_str()),
            1 => Key::text(ore.ore.refined.as_str()),
            2 => Key::text(ore.terminal.as_str()),
            3 => Key::float(ore.sell_price),
            4 => Key::float(sale(ore)),
            5 => Key::float(hourly(ore)),
            6 => Key::float(sale(ore) * cargo),
            _ => unreachable!(),
        });
        let routes = self
            .prices
            .as_ref()
            .map_or(&[][..], |prices| prices.routes.as_slice());
        let mut filtered: Vec<_> = routes
            .iter()
            .filter(|route| {
                material_name(&route.name).to_lowercase().contains(query)
                    || route.name.to_lowercase().contains(query)
                    || route.from.terminal_name.to_lowercase().contains(query)
                    || route.to.terminal_name.to_lowercase().contains(query)
            })
            .collect();
        table_sort::sort(
            cx,
            Table::Routes,
            &mut filtered,
            |route, column| match column {
                0 => Key::text(material_name(&route.name)),
                1 => Key::text(terminal_label(&route.from)),
                2 => Key::float(route.from.price_sell),
                3 => Key::text(terminal_label(&route.to)),
                4 => Key::float(route.to.price_buy),
                5 => Key::float(route.profit),
                6 => Key::float(route.margin),
                7 => Key::float(route.profit * cargo),
                _ => unreachable!(),
            },
        );
        let suggestions: Vec<_> = self
            .names
            .iter()
            .filter(|name| {
                let name = name.to_lowercase();
                !ship_query.is_empty() && name != ship_query && name.contains(ship_query)
            })
            .take(7)
            .cloned()
            .collect();

        div()
            .id("economy-scroll")
            .flex()
            .flex_col()
            .gap_3()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(muted(format!(
                "Prix UEX via le Wiki · Raffinage à {} % et {} min/SCU",
                self.refinery.yield_pct, self.refinery.min_per_scu
            )))
            .child(
                card()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new("economy-refresh")
                                    .primary()
                                    .label(if self.loading {
                                        format!("Chargement… {} %", self.progress)
                                    } else {
                                        "Charger les prix UEX".into()
                                    })
                                    .disabled(self.loading)
                                    .on_click(cx.listener(|this, _, _, cx| this.load_prices(cx))),
                            )
                            .child(
                                div().flex_1().min_w(px(170.0)).child(
                                    Input::new(&self.ship)
                                        .w_full()
                                        .accessibility_id("economy.ship"),
                                ),
                            )
                            .child(
                                Button::new("economy-cargo-auto")
                                    .ghost()
                                    .label(if cargo_loading {
                                        "Recherche…"
                                    } else {
                                        "Capacité auto"
                                    })
                                    .disabled(cargo_loading || ship_query.is_empty())
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.load_cargo(window, cx)
                                    })),
                            )
                            .child(
                                div().w(px(94.0)).child(
                                    Input::new(&self.cargo)
                                        .w_full()
                                        .accessibility_id("economy.cargo"),
                                ),
                            ),
                    )
                    .when(self.suggestions && !suggestions.is_empty(), |panel| {
                        panel.child(div().flex().flex_wrap().gap_1().children(
                            suggestions.into_iter().map(|name| {
                                Button::new(format!("economy-ship-{name}"))
                                    .ghost()
                                    .label(name.clone())
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.ship.update(cx, |input, cx| {
                                            input.set_value(name.clone(), window, cx)
                                        });
                                        this.load_cargo(window, cx);
                                    }))
                            }),
                        ))
                    })
                    .when(self.loading, |panel| {
                        panel.child(
                            div()
                                .h(px(5.0))
                                .rounded_full()
                                .bg(rgba(0x48618a40))
                                .overflow_hidden()
                                .child(
                                    div()
                                        .h_full()
                                        .w(relative(self.progress as f32 / 100.0))
                                        .bg(rgb(0x35c8ff)),
                                ),
                        )
                    }),
            )
            .children(
                self.error
                    .as_ref()
                    .or(self.settings_error.as_ref())
                    .or(self.cargo_error.as_ref())
                    .map(|error| data_error("economy-error", error.clone())),
            )
            .child(
                div()
                    .flex()
                    .gap_3()
                    .child(stat(
                        "Meilleur minage",
                        best_mining.map(|value| format!("{}/h", money(value))),
                    ))
                    .child(stat(
                        "Meilleure route",
                        routes
                            .first()
                            .map(|route| format!("{}/SCU", money(route.profit))),
                    ))
                    .child(stat(
                        "Routes rentables",
                        self.prices.as_ref().map(|_| routes.len().to_string()),
                    )),
            )
            .child(heading("Rentabilité du minage"))
            .child(
                card()
                    .p_0()
                    .gap_0()
                    .child(header(
                        cx,
                        Table::Mining,
                        [
                            "Minerai",
                            "Raffiné",
                            "Vendu à",
                            "Prix vente",
                            "Revenu/SCU",
                            "Revenu/h",
                        ],
                        (cargo > 0.0).then_some("Revenu/soute"),
                    ))
                    .children(mining.iter().take(20).map(|ore| {
                        row()
                            .children(
                                [
                                    ore.ore.ore.clone(),
                                    ore.ore.refined.clone(),
                                    ore.terminal.clone(),
                                    money(ore.sell_price),
                                    money(sale(ore)),
                                    money(hourly(ore)),
                                ]
                                .map(cell),
                            )
                            .when(cargo > 0.0, |line| {
                                line.child(cell(money(sale(ore) * cargo)))
                            })
                    }))
                    .when(mining.is_empty(), |table| {
                        table.child(
                            muted(empty(
                                self.loading,
                                self.prices.is_some(),
                                "Aucun minerai avec un prix de vente.",
                            ))
                            .p_3(),
                        )
                    }),
            )
            .child(heading("Routes commerciales"))
            .child(
                div().max_w(px(450.0)).child(
                    Input::new(&self.query)
                        .w_full()
                        .accessibility_id("economy.search-routes"),
                ),
            )
            .child(
                card()
                    .p_0()
                    .gap_0()
                    .child(header(
                        cx,
                        Table::Routes,
                        [
                            "Marchandise",
                            "Acheter à",
                            "Prix achat",
                            "Vendre à",
                            "Prix vente",
                            "Profit/SCU",
                            "Marge",
                        ],
                        (cargo > 0.0).then_some("Profit/soute"),
                    ))
                    .children(filtered.iter().map(|route| {
                        row()
                            .children(
                                [
                                    material_name(&route.name),
                                    terminal_label(&route.from),
                                    money(route.from.price_sell),
                                    terminal_label(&route.to),
                                    money(route.to.price_buy),
                                    money(route.profit),
                                    format!("{:.0} %", route.margin),
                                ]
                                .map(cell),
                            )
                            .when(cargo > 0.0, |line| {
                                line.child(cell(money(route.profit * cargo)))
                            })
                    }))
                    .when(filtered.is_empty(), |table| {
                        table.child(
                            muted(empty(
                                self.loading,
                                self.prices.is_some(),
                                "Aucune route correspondante.",
                            ))
                            .p_3(),
                        )
                    }),
            )
            .child(muted(
                "Les profits affichés couvrent l’achat et la revente de la cargaison.",
            ))
    }
}

fn terminal_label(terminal: &TerminalPrice) -> String {
    if terminal.location.is_empty() {
        terminal.terminal_name.clone()
    } else {
        format!("{} ({})", terminal.terminal_name, terminal.location)
    }
}

fn money(value: f64) -> String {
    auec(value.round() as i128)
}

fn empty(loading: bool, loaded: bool, text: &'static str) -> &'static str {
    if loading {
        "Chargement des prix UEX…"
    } else if loaded {
        text
    } else {
        "Charge les prix UEX pour afficher les résultats."
    }
}

fn stat(label: &'static str, value: Option<String>) -> Div {
    card()
        .flex_1()
        .min_w_0()
        .gap_1()
        .child(heading(value.unwrap_or_else(|| "—".into())).text_size(px(21.0)))
        .child(muted(label))
}

fn row() -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .min_h(px(42.0))
        .px_3()
        .py_2()
        .border_b_1()
        .border_color(rgba(BORDER))
}

fn cell(content: impl IntoElement) -> Div {
    div()
        .flex_basis(px(0.0))
        .flex_grow(1.0)
        .min_w_0()
        .child(content)
}

fn header<const N: usize>(
    cx: &Context<Economy>,
    table: Table,
    labels: [&'static str; N],
    extra: Option<&'static str>,
) -> Div {
    row()
        .font_weight(FontWeight::BOLD)
        .text_color(rgb(HEADING))
        .children(
            labels
                .into_iter()
                .chain(extra)
                .enumerate()
                .map(|(column, label)| cell(table_sort::header(cx, table, column, label))),
        )
}
