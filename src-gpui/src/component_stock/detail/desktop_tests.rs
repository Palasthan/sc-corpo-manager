use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use gpui_kit::{
    App, AppContext, Bounds, Context, Div, IntoElement, KeyUpEvent, Keystroke, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, PlatformInput, Point,
    Render, ScrollDelta, ScrollEvent, ScrollSource, Styled, TouchPhase, Window, WindowBounds,
    WindowOptions, component::WindowExt, div, point, px, size,
};
use serde_json::json;
use uuid::Uuid;

use super::{Detail, ImageState, WikiDetail, WikiState, show_sheet, trigger};
use crate::component_stock_data::Component;

type Probe = Rc<Cell<Option<Bounds<Pixels>>>>;

thread_local! {
    static LAST_STATISTIC: RefCell<Option<Probe>> = const { RefCell::new(None) };
}

pub(super) fn observe_statistic(label: &str, row: Div) -> Div {
    if label == "Température de surchauffe"
        && let Some(probe) = LAST_STATISTIC.with(|probe| probe.borrow().clone())
    {
        return row.on_children_prepainted(move |children, _, _| {
            probe.set(children.last().copied());
        });
    }
    row
}

struct Row(Probe);

impl Render for Row {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let probe = self.0.clone();
        div()
            .size_full()
            .p_8()
            .child(trigger(&component("fixture".into()), "cmp_test"))
            .on_children_prepainted(move |children, _, _| probe.set(children.first().copied()))
    }
}

struct Background;

impl Render for Background {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full()
    }
}

fn component(item_uuid: String) -> Component {
    Component {
        item_uuid,
        name: "AllStop".into(),
        classification: Some("Shield".into()),
        size: Some(1),
        grade: Some("C".into()),
        item_class: Some("Military".into()),
    }
}

fn window_options(cx: &App, height: f32) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(720.), px(height)),
            cx,
        ))),
        show: false,
        focus: false,
        ..Default::default()
    }
}

#[test]
#[ignore = "requires the Windows desktop"]
fn opens_by_mouse_and_keyboard_and_scrolls_to_the_last_statistic() {
    let result = Rc::new(RefCell::new(
        Err("Windows test did not complete".to_owned()),
    ));
    let result_for_app = result.clone();
    gpui_kit::application().with_assets(gpui_kit::assets::Assets).run(move |cx| {
        gpui_kit::init(cx);
        let pointer_bounds = Probe::default();
        // Windows defers the initial placement of hidden GPUI windows.
        // An explicit resize gives their input and scrolling a real viewport.
        let (pointer, _) = gpui_kit::open_window(window_options(cx, 480.), cx, |window, cx| {
            window.resize(size(px(720.), px(480.)));
            cx.new(|_| Row(pointer_bounds.clone()))
        }).unwrap();
        let (keyboard, _) = gpui_kit::open_window(window_options(cx, 480.), cx, |window, cx| {
            window.resize(size(px(720.), px(480.)));
            cx.new(|_| Row(Probe::default()))
        }).unwrap();
        let (scroll, _) = gpui_kit::open_window(window_options(cx, 340.), cx, |window, cx| {
            window.resize(size(px(720.), px(340.)));
            cx.new(|_| Background)
        }).unwrap();
        let last_statistic = Probe::default();
        LAST_STATISTIC.with(|probe| *probe.borrow_mut() = Some(last_statistic.clone()));
        let executor = cx.background_executor().clone();
        cx.spawn(async move |cx| {
            executor.timer(Duration::from_millis(100)).await;
            let checks = async {
                let position = cx.update(|cx| cx.update_window(pointer, |_, window, cx| {
                    window.draw(cx).clear(cx);
                    let bounds = pointer_bounds.get().ok_or_else(|| "The component button was not painted".to_owned())?;
                    let viewport = Bounds::new(Point::default(), window.viewport_size());
                    let position = bounds.center();
                    if bounds.size.width <= px(0.) || bounds.size.height <= px(0.) || !viewport.contains(&position) {
                        return Err(format!("The component button has no clickable area: button={bounds:?}, viewport={viewport:?}"));
                    }
                    Ok(position)
                }).unwrap())?;
                for event in [
                    PlatformInput::MouseMove(MouseMoveEvent { position, ..Default::default() }),
                    PlatformInput::MouseDown(MouseDownEvent { position, button: MouseButton::Left, click_count: 1, ..Default::default() }),
                    PlatformInput::MouseUp(MouseUpEvent { position, button: MouseButton::Left, click_count: 1, ..Default::default() }),
                ] {
                    cx.update(|cx| cx.update_window(pointer, |_, window, cx| {
                        window.dispatch_event(event, cx);
                    }).unwrap());
                }
                let pointer_open = cx.update(|cx| cx.update_window(pointer, |_, window, cx| window.has_active_sheet(cx)).unwrap());

                let keyboard_open = cx.update(|cx| cx.update_window(keyboard, |_, window, cx| {
                    window.draw(cx).clear(cx);
                    window.focus_next(cx);
                    let keystroke = Keystroke::parse("enter").unwrap();
                    window.dispatch_keystroke(keystroke.clone(), cx);
                    window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
                    window.has_active_sheet(cx)
                }).unwrap());

                cx.update(|cx| cx.update_window(scroll, |_, window, cx| {
                    let id = Uuid::from_u128(1);
                    let wiki = WikiDetail::decode(&json!({
                        "uuid": id, "type": "Shield",
                        "description": {"fr_FR": "Une description de composant. ".repeat(90)},
                        "shield": {"max_health": 3168, "regen_rate": 602, "regen_time": 5.26},
                        "temperature": {"overheat_temperature": 139.9, "unit": "C"},
                    }), id).unwrap();
                    let detail = cx.new(|_| Detail {
                        component: component(id.to_string()), wiki: WikiState::Ready(Box::new(wiki)),
                        image: ImageState::Unavailable, expanded: true,
                    });
                    show_sheet(detail, window, cx);
                }).unwrap());
                cx.update(|cx| cx.update_window(scroll, |_, window, cx| window.draw(cx).clear(cx)).unwrap());
                executor.timer(Duration::from_millis(200)).await;
                let scrolled = cx.update(|cx| cx.update_window(scroll, |_, window, cx| {
                    window.draw(cx).clear(cx);
                    let viewport = window.viewport_size();
                    let before = last_statistic.get().ok_or("The final technical statistic was not laid out")?;
                    if before.origin.y < viewport.height {
                        return Err("The test sheet did not overflow");
                    }
                    let position = point(viewport.width - px(100.), viewport.height / 2.);
                    window.dispatch_event(PlatformInput::Scroll(ScrollEvent {
                        position, delta: ScrollDelta::Pixels(point(px(0.), px(-6000.))),
                        modifiers: Default::default(), touch_phase: TouchPhase::Moved, source: ScrollSource::Pointer,
                    }), cx);
                    window.draw(cx).clear(cx);
                    let after = last_statistic.get().ok_or("The final technical statistic was not laid out after scrolling")?;
                    Ok(after.origin.y < before.origin.y && after.origin.y >= px(0.) && after.bottom() <= viewport.height)
                }).unwrap())?;

                match (pointer_open, keyboard_open, scrolled) {
                    (true, true, true) => Ok(()),
                    _ => Err(format!("Sheet checks: click={pointer_open}, Enter={keyboard_open}, scroll={scrolled}")),
                }
            }.await;
            LAST_STATISTIC.with(|probe| probe.borrow_mut().take());
            *result_for_app.borrow_mut() = checks;
            cx.update(|cx| cx.quit());
        }).detach();
    });
    assert!(
        result.borrow().is_ok(),
        "{:?}",
        result.borrow().as_ref().err()
    );
}
