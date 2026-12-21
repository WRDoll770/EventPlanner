use leptos::{ev::SubmitEvent, html, prelude::*, task::spawn_local};
use probe_shared::{Project, draw_webgl, load, register_service_worker, save, validate};

fn main() {
    register_service_worker();
    mount_to_body(App);
}

#[component]
fn App() -> impl IntoView {
    let projects = RwSignal::new(Vec::<Project>::new());
    let title = RwSignal::new(String::new());
    let location = RwSignal::new(String::new());
    let status = RwSignal::new(String::new());
    let error = RwSignal::new(String::new());
    let canvas = NodeRef::<html::Canvas>::new();

    spawn_local(async move {
        match load().await {
            Ok(list) => projects.set(list),
            Err(text) => error.set(text),
        }
    });

    Effect::new(move || {
        if let Some(canvas) = canvas.get() {
            draw_webgl(&canvas);
        }
    });

    let on_submit = move |event: SubmitEvent| {
        event.prevent_default();
        status.set(String::new());
        error.set(String::new());
        match validate(&title.get_untracked(), &location.get_untracked()) {
            Err(text) => error.set(text),
            Ok((new_title, new_location)) => spawn_local(async move {
                match save(new_title, new_location).await {
                    Ok(project) => {
                        status.set(format!("„{}“ ist gespeichert.", project.title));
                        projects.update(|list| list.push(project));
                        title.set(String::new());
                        location.set(String::new());
                    }
                    Err(text) => error.set(text),
                }
            }),
        }
    };

    view! {
        <main>
            <h1>"Projekte"</h1>
            <form on:submit=on_submit>
                <label for="title">"Titel"</label>
                <input id="title" bind:value=title />
                <label for="location">"Location"</label>
                <input id="location" bind:value=location />
                <button type="submit">"Projekt anlegen"</button>
            </form>
            <p role="status">{status}</p>
            <p role="alert">{error}</p>
            <ul aria-label="Projekte">
                <For each=move || projects.get() key=|project| project.id let:project>
                    <li>{project.title} ", " {project.location}</li>
                </For>
            </ul>
            <canvas node_ref=canvas width="64" height="64" role="img" aria-label="WebGL-Fläche"></canvas>
        </main>
    }
}
