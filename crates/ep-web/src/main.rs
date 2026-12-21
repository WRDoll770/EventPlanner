//! Oberfläche des Event Planners im Browser.

mod app;
mod browser;
mod delete_dialog;
mod dialog;
mod format;
mod project_dialog;
mod project_list;
mod project_page;
mod route;
mod state;
mod theme;
mod timeline;

fn main() {
    console_error_panic_hook::set_once();
    browser::register_service_worker();
    leptos::mount::mount_to_body(app::App);
}
