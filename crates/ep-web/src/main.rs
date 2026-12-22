//! Oberfläche des Event Planners im Browser.

mod app;
mod browser;
mod conflict_cards;
mod conflict_page;
mod delete_dialog;
mod dialog;
mod field_history;
mod form;
mod format;
mod labels;
mod packing_list;
mod plan_dialog;
mod project_dialog;
mod project_list;
mod project_page;
mod protection;
mod quantity_dialog;
mod route;
mod state;
mod stock_dialog;
mod stock_list;
mod stock_page;
mod theme;
mod timeline;
mod unit_dialog;
mod unit_list;

fn main() {
    console_error_panic_hook::set_once();
    browser::register_service_worker();
    leptos::mount::mount_to_body(app::App);
}
