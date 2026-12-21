use dioxus::prelude::*;
use probe_shared::{Project, draw_webgl, load, register_service_worker, save, validate};
use wasm_bindgen::JsCast;

fn main() {
    register_service_worker();
    launch(App);
}

#[component]
fn App() -> Element {
    let mut projects = use_signal(Vec::<Project>::new);
    let mut title = use_signal(String::new);
    let mut location = use_signal(String::new);
    let mut status = use_signal(String::new);
    let mut error = use_signal(String::new);

    use_future(move || async move {
        match load().await {
            Ok(list) => projects.set(list),
            Err(text) => error.set(text),
        }
    });

    let on_submit = move |event: FormEvent| async move {
        event.prevent_default();
        status.set(String::new());
        error.set(String::new());
        let checked = validate(&title.peek(), &location.peek());
        match checked {
            Err(text) => error.set(text),
            Ok((new_title, new_location)) => match save(new_title, new_location).await {
                Ok(project) => {
                    status.set(format!("„{}“ ist gespeichert.", project.title));
                    projects.push(project);
                    title.set(String::new());
                    location.set(String::new());
                }
                Err(text) => error.set(text),
            },
        }
    };

    rsx! {
        main {
            h1 { "Projekte" }
            form { onsubmit: on_submit,
                label { r#for: "title", "Titel" }
                input { id: "title", value: "{title}", oninput: move |event| title.set(event.value()) }
                label { r#for: "location", "Location" }
                input { id: "location", value: "{location}", oninput: move |event| location.set(event.value()) }
                button { r#type: "submit", "Projekt anlegen" }
            }
            p { role: "status", "{status}" }
            p { role: "alert", "{error}" }
            ul { aria_label: "Projekte",
                for project in projects() {
                    li { key: "{project.id}", "{project.title}, {project.location}" }
                }
            }
            canvas {
                id: "view",
                width: "64",
                height: "64",
                role: "img",
                aria_label: "WebGL-Fläche",
                onmounted: |_| draw(),
            }
        }
    }
}

fn draw() {
    let canvas = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.get_element_by_id("view"))
        .and_then(|element| element.dyn_into().ok());
    if let Some(canvas) = canvas {
        draw_webgl(&canvas);
    }
}
