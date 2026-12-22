//! Oberfläche des Event Planners im Browser.

mod access;
mod api;
mod app;
mod browser;
mod calendar;
mod checklist;
mod delete_dialog;
mod dialog;
mod form;
mod format;
mod packing_list;
mod plan_dialog;
mod power;
mod project_dialog;
mod project_list;
mod project_page;
mod protection;
mod quantity_dialog;
mod route;
mod session;
mod sign_out_dialog;
mod state;
mod stock_dialog;
mod stock_list;
mod stock_page;
mod task_dialog;
mod theme;
mod timeline;
mod unit_dialog;
mod unit_list;

fn main() {
    console_error_panic_hook::set_once();
    browser::register_service_worker();
    leptos::mount::mount_to_body(access::Access);
}
