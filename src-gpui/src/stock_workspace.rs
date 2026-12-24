use gpui_kit::*;

use crate::{
    backend::Member,
    component_stock::ComponentStock,
    connection::Connection,
    corporation::{Corporation, View},
    stock::Stock,
    stock_locations::LocationCatalog,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Minerals,
    Components,
}

pub struct StockWorkspace {
    data: Entity<Corporation>,
    account: WeakEntity<Connection>,
    minerals: Entity<Stock>,
    components: Entity<ComponentStock>,
    locations: Entity<LocationCatalog>,
    tab: Tab,
}

impl StockWorkspace {
    #[cfg(windows)]
    pub(crate) fn editing(&self, cx: &App) -> bool {
        self.minerals.read(cx).editing() || self.components.read(cx).editing()
    }

    pub fn new(
        data: Entity<Corporation>,
        account: WeakEntity<Connection>,
        endpoint: &str,
        member: Member,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let locations = cx.new(|_| LocationCatalog::default());
        let minerals = cx.new(|cx| {
            Stock::new(
                data.clone(),
                endpoint,
                member.clone(),
                locations.clone(),
                window,
                cx,
            )
        });
        minerals.update(cx, |stock, cx| stock.load_catalog(window, cx));
        let components = cx.new(|cx| {
            ComponentStock::new(
                data.clone(),
                account.clone(),
                endpoint,
                member,
                locations.clone(),
                window,
                cx,
            )
        });
        cx.observe(&locations, |_, _, cx| cx.notify()).detach();
        Self {
            data,
            account,
            minerals,
            components,
            locations,
            tab: Tab::Minerals,
        }
    }

    pub fn view(&self) -> View {
        match self.tab {
            Tab::Minerals => View::Stock,
            Tab::Components => View::ComponentStock,
        }
    }

    pub fn on_visit(&self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.locations.read(cx), LocationCatalog::Unloaded) {
            self.locations.update(cx, |catalog, cx| catalog.load(cx));
        }
        if self.tab == Tab::Minerals {
            self.minerals
                .update(cx, |stock, cx| stock.refresh_ocr(window, cx));
        }
    }
}

impl Render for StockWorkspace {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let accent = self
            .account
            .upgrade()
            .map(|account| account.read(cx).accent())
            .unwrap_or_default()
            .color();
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_3()
            .child(
                div().flex().gap_2().children(
                    [
                        (Tab::Minerals, "stock-minerals-tab", "Minerais"),
                        (Tab::Components, "stock-components-tab", "Composants"),
                    ]
                    .map(|(tab, id, label)| {
                        let active = self.tab == tab;
                        crate::theme::tab(id, label, active, accent).on_click(cx.listener(
                            move |this, _, window, cx| {
                                if this.tab != tab {
                                    this.tab = tab;
                                    let view = this.view();
                                    this.data.update(cx, |data, cx| data.visit(Some(view), cx));
                                    this.on_visit(window, cx);
                                    cx.notify();
                                }
                            },
                        ))
                    }),
                ),
            )
            .children(LocationCatalog::status(&self.locations, cx))
            .child(match self.tab {
                Tab::Minerals => self.minerals.clone().into_any_element(),
                Tab::Components => self.components.clone().into_any_element(),
            })
    }
}
