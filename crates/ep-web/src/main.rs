//! Oberfläche des Event Planners im Browser.

mod access;
mod account_page;
mod api;
mod app;
mod backup_hint;
mod browser;
mod calendar;
mod calendar_access;
mod checklist;
mod conflict_cards;
mod conflict_page;
mod copy_row;
mod delete_dialog;
mod deleted_list;
mod dialog;
mod dmx;
mod field_history;
mod form;
mod format;
mod labels;
mod login_service_page;
mod markdown;
mod model_page;
mod model_viewer;
mod packing_list;
mod people_page;
mod plan_dialog;
mod power;
mod project_dialog;
mod project_list;
mod project_page;
mod protection;
mod quantity_dialog;
mod refused;
mod route;
mod session;
mod sign_out_dialog;
mod state;
mod stock_dialog;
mod stock_list;
mod stock_page;
mod sync;
mod task_dialog;
mod theme;
mod timeline;
mod unit_dialog;
mod unit_list;
mod wiki_dialog;
mod wiki_history;
mod wiki_list;
mod wiki_page;

fn main() {
    console_error_panic_hook::set_once();
    browser::register_service_worker();
    leptos::mount::mount_to_body(access::Access);
}
