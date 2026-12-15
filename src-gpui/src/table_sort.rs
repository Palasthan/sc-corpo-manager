use std::{borrow::Cow, cmp::Ordering, collections::HashMap};

use gpui_kit::{
    component::button::{Button, ButtonVariants},
    *,
};
use icu_collator::CollatorBorrowed;
use jiff::{Timestamp, civil::Date};

use crate::corporation::french_collator;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum Table {
    Members,
    Fleet,
    Stock,
    ComponentStock,
    Salvage,
    Expenses,
    RefineryDone,
    RefineryCatalog,
    CorpoBlueprints,
    WikiBlueprints,
    BlueprintWishlist,
    Diagnostics,
}

#[derive(Clone, Copy)]
struct Selection {
    column: usize,
    descending: bool,
}

#[derive(Default)]
struct Sorts(HashMap<Table, Selection>);

impl Global for Sorts {}

pub(crate) fn reset(cx: &mut App) {
    cx.set_global(Sorts::default());
}

fn selection(cx: &App, table: Table) -> Option<Selection> {
    effective_selection(
        table,
        cx.try_global::<Sorts>()
            .and_then(|sorts| sorts.0.get(&table))
            .copied(),
    )
}

fn effective_selection(table: Table, saved: Option<Selection>) -> Option<Selection> {
    if table == Table::Members {
        saved.filter(|s| s.column < 4).or(Some(Selection {
            column: 3,
            descending: true,
        }))
    } else {
        saved
    }
}

pub(crate) fn header<V: 'static>(
    cx: &Context<V>,
    table: Table,
    column: usize,
    label: &'static str,
) -> AnyElement {
    header_with(cx, table, column, label, |_, _| {})
}

pub(crate) fn headers_with<V: 'static, const N: usize>(
    cx: &Context<V>,
    table: Table,
    labels: [&'static str; N],
    on_change: fn(&mut V, &mut Context<V>),
) -> [AnyElement; N] {
    std::array::from_fn(|column| header_with(cx, table, column, labels[column], on_change))
}

fn header_with<V: 'static>(
    cx: &Context<V>,
    table: Table,
    column: usize,
    label: &'static str,
    on_change: impl Fn(&mut V, &mut Context<V>) + 'static,
) -> AnyElement {
    if label == "Actions" {
        return div().child(label).into_any_element();
    }

    let active = selection(cx, table).filter(|sort| sort.column == column);
    let (arrow, description) = match active {
        Some(sort) if sort.descending => ("▼", "tri décroissant. Activer le tri croissant."),
        Some(_) => ("▲", "tri croissant. Activer le tri décroissant."),
        None => ("", "activer le tri croissant."),
    };
    let id = format!("sort-{table:?}-{column}");
    Button::new(id.clone())
        .ghost()
        .w_full()
        .px(px(0.0))
        .accessibility_id(id)
        .accessibility_label(format!("{label} · {description}"))
        .tooltip(format!("{label} · {description}"))
        .child(
            div()
                .w_full()
                .min_w_0()
                .flex()
                .items_center()
                .gap_1()
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(if active.is_some() {
                    crate::theme::HEADING
                } else {
                    crate::theme::MUTED
                }))
                .child(div().min_w_0().truncate().child(label))
                .child(div().flex_shrink_0().text_xs().child(arrow)),
        )
        .on_click(cx.listener(move |view, _, _, cx| {
            let descending =
                selection(cx, table).is_some_and(|sort| sort.column == column && !sort.descending);
            cx.default_global::<Sorts>()
                .0
                .insert(table, Selection { column, descending });
            on_change(view, cx);
            cx.notify();
        }))
        .into_any_element()
}

pub(crate) enum Key<'a> {
    Missing,
    Text(Cow<'a, str>),
    Integer(i128),
    Float(f64),
    Time(Timestamp),
    Day(Date),
}

impl<'a> Key<'a> {
    pub(crate) fn text(value: impl Into<Cow<'a, str>>) -> Self {
        let value = value.into();
        match value.trim() {
            "" | "—" => Self::Missing,
            _ => Self::Text(value),
        }
    }

    pub(crate) fn integer(value: impl Into<i128>) -> Self {
        Self::Integer(value.into())
    }

    pub(crate) fn float(value: f64) -> Self {
        if value.is_finite() {
            Self::Float(value)
        } else {
            Self::Missing
        }
    }

    pub(crate) fn time(value: Option<Timestamp>) -> Self {
        value.map_or(Self::Missing, Self::Time)
    }

    pub(crate) fn duration(label: Option<&str>) -> Self {
        label
            .and_then(|label| label.trim().parse::<jiff::SignedDuration>().ok())
            .map_or(Self::Missing, |duration| Self::integer(duration.as_nanos()))
    }
}

struct OrderedKey<'a, 'b> {
    key: Key<'a>,
    collator: &'b CollatorBorrowed<'static>,
    descending: bool,
}

impl Ord for OrderedKey<'_, '_> {
    fn cmp(&self, other: &Self) -> Ordering {
        use Key::*;
        let order = match (&self.key, &other.key) {
            (Missing, Missing) => return Ordering::Equal,
            (Missing, _) => return Ordering::Greater,
            (_, Missing) => return Ordering::Less,
            (Text(a), Text(b)) => self.collator.compare(a, b),
            (Integer(a), Integer(b)) => a.cmp(b),
            (Float(a), Float(b)) => a.total_cmp(b),
            (Time(a), Time(b)) => a.cmp(b),
            (Day(a), Day(b)) => a.cmp(b),
            _ => unreachable!("one value type per sortable column"),
        };
        if self.descending {
            order.reverse()
        } else {
            order
        }
    }
}

impl PartialOrd for OrderedKey<'_, '_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for OrderedKey<'_, '_> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for OrderedKey<'_, '_> {}

pub(crate) fn sort<'a, T>(
    cx: &App,
    table: Table,
    rows: &mut [T],
    key: impl Fn(&T, usize) -> Key<'a>,
) {
    if let Some(selection) = selection(cx, table) {
        sort_rows(rows, selection, key);
    }
}

fn sort_rows<'a, T>(rows: &mut [T], sort: Selection, key: impl Fn(&T, usize) -> Key<'a>) {
    let collator = french_collator();
    rows.sort_by_cached_key(|row| OrderedKey {
        key: key(row, sort.column),
        collator: &collator,
        descending: sort.descending,
    });
}

#[cfg(test)]
mod tests {
    use super::{Key, Selection, sort_rows};
    use crate::corporation::parse_time;

    #[test]
    fn signed_numbers_sort_stably_and_missing_values_stay_last() {
        let rows = [
            (0, None),
            (1, Some(10)),
            (2, Some(-2)),
            (3, Some(2)),
            (4, Some(10)),
        ];
        for (descending, expected) in [(false, [2, 3, 1, 4, 0]), (true, [1, 4, 3, 2, 0])] {
            let mut rows = rows;
            sort_rows(
                &mut rows,
                Selection {
                    column: 0,
                    descending,
                },
                |row, _| row.1.map_or(Key::Missing, Key::integer),
            );
            assert_eq!(rows.map(|row| row.0), expected);
        }
    }

    #[test]
    fn names_dates_and_durations_use_their_own_order() {
        let ascending = Selection {
            column: 0,
            descending: false,
        };
        let mut names = ["Zoé", "Élodie", "Adèle", ""];
        sort_rows(&mut names, ascending, |&name, _| Key::text(name));
        assert_eq!(names, ["Adèle", "Élodie", "Zoé", ""]);

        let mut dates = ["2026-02-01T10:00:00Z", "—", "2026-01-31T10:00:00Z"];
        sort_rows(&mut dates, ascending, |&date, _| {
            Key::time(parse_time(date))
        });
        assert_eq!(dates, ["2026-01-31T10:00:00Z", "2026-02-01T10:00:00Z", "—"]);

        let mut durations = ["1 hour 26 minutes", "—", "9 minutes", "10 seconds"];
        sort_rows(&mut durations, ascending, |&label, _| {
            Key::duration(Some(label))
        });
        assert_eq!(
            durations,
            ["10 seconds", "9 minutes", "1 hour 26 minutes", "—"]
        );
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires the Windows desktop"]
    fn focused_header_toggles_sort_with_enter_and_space() {
        use super::{Table, header, reset, selection};
        use gpui_kit::{
            App, AppContext, Context, IntoElement, KeyUpEvent, Keystroke, ParentElement,
            PlatformInput, Render, Styled, Window, WindowOptions, div,
        };
        use std::{
            sync::{
                Arc,
                atomic::{AtomicBool, Ordering},
            },
            time::Duration,
        };

        struct SortView;
        impl Render for SortView {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div()
                    .size_full()
                    .child(header(cx, Table::Members, 0, "Membre"))
                    .child(header(cx, Table::Members, 1, "Shard"))
            }
        }

        let finished = Arc::new(AtomicBool::new(false));
        let completed = finished.clone();
        gpui_kit::application()
            .with_assets(gpui_kit::assets::Assets)
            .run(move |cx| {
                gpui_kit::init(cx);
                reset(cx);
                let (window, _) = gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| {
                    cx.new(|_| SortView)
                })
                .unwrap();
                let executor = cx.background_executor().clone();
                cx.spawn(async move |cx| {
                    executor.timer(Duration::from_millis(250)).await;
                    cx.update(|cx| {
                        cx.update_window(window, |_, window, cx| {
                            assert_eq!(selection(cx, Table::Members).unwrap().column, 3);
                            window.focus_next(cx);
                            let activate = |key, window: &mut Window, cx: &mut App| {
                                let keystroke = Keystroke::parse(key).unwrap();
                                window.dispatch_keystroke(keystroke.clone(), cx);
                                window.dispatch_event(
                                    PlatformInput::KeyUp(KeyUpEvent { keystroke }),
                                    cx,
                                );
                            };
                            activate("enter", window, cx);
                            let sort = selection(cx, Table::Members).unwrap();
                            assert_eq!(sort.column, 0);
                            assert!(!sort.descending);
                            activate("space", window, cx);
                            assert!(selection(cx, Table::Members).unwrap().descending);
                            window.focus_next(cx);
                            activate("enter", window, cx);
                            let sort = selection(cx, Table::Members).unwrap();
                            assert_eq!(sort.column, 1);
                            assert!(!sort.descending);
                            assert!(selection(cx, Table::Fleet).is_none());
                        })
                        .unwrap();
                        completed.store(true, Ordering::Relaxed);
                        cx.quit();
                    });
                })
                .detach();
            });
        assert!(finished.load(Ordering::Relaxed));
    }
}

#[cfg(test)]
mod presence_tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn members_default_to_recent_first_even_with_obsolete_column() {
        for saved in [
            None,
            Some(Selection {
                column: 4,
                descending: false,
            }),
        ] {
            let sort = effective_selection(Table::Members, saved).unwrap();
            let mut dates = ["", "2026-01-01T12:00:00Z", "2026-01-02T12:00:00Z"];
            sort_rows(&mut dates, sort, |date, column| {
                assert_eq!(column, 3);
                Key::time(date.parse().ok())
            });
            assert_eq!(dates, ["2026-01-02T12:00:00Z", "2026-01-01T12:00:00Z", ""]);
        }
    }
}
