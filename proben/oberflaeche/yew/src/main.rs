use probe_shared::{Project, draw_webgl, load, register_service_worker, save, validate};
use wasm_bindgen_futures::spawn_local;
use web_sys::{HtmlCanvasElement, HtmlInputElement};
use yew::prelude::*;

fn main() {
    register_service_worker();
    yew::Renderer::<App>::new().render();
}

enum Change {
    Loaded(Vec<Project>),
    Added(Project),
}

#[derive(Default)]
struct Projects(Vec<Project>);

impl Reducible for Projects {
    type Action = Change;

    fn reduce(self: std::rc::Rc<Self>, change: Change) -> std::rc::Rc<Self> {
        let mut list = self.0.clone();
        match change {
            Change::Loaded(loaded) => list = loaded,
            Change::Added(project) => list.push(project),
        }
        Self(list).into()
    }
}

#[component]
fn App() -> Html {
    let projects = use_reducer(Projects::default);
    let title = use_node_ref();
    let location = use_node_ref();
    let canvas = use_node_ref();
    let status = use_state(String::new);
    let error = use_state(String::new);

    {
        let (projects, error, canvas) = (projects.dispatcher(), error.setter(), canvas.clone());
        use_effect_with((), move |()| {
            if let Some(canvas) = canvas.cast::<HtmlCanvasElement>() {
                draw_webgl(&canvas);
            }
            spawn_local(async move {
                match load().await {
                    Ok(list) => projects.dispatch(Change::Loaded(list)),
                    Err(text) => error.set(text),
                }
            });
        });
    }

    let onsubmit = {
        let (title, location) = (title.clone(), location.clone());
        let (projects, status, error) = (projects.dispatcher(), status.setter(), error.setter());
        Callback::from(move |event: SubmitEvent| {
            event.prevent_default();
            status.set(String::new());
            error.set(String::new());
            let (Some(title), Some(location)) = (
                title.cast::<HtmlInputElement>(),
                location.cast::<HtmlInputElement>(),
            ) else {
                return;
            };
            match validate(&title.value(), &location.value()) {
                Err(text) => error.set(text),
                Ok((new_title, new_location)) => {
                    let (projects, status, error) =
                        (projects.clone(), status.clone(), error.clone());
                    spawn_local(async move {
                        match save(new_title, new_location).await {
                            Ok(project) => {
                                status.set(format!("„{}“ ist gespeichert.", project.title));
                                projects.dispatch(Change::Added(project));
                                title.set_value("");
                                location.set_value("");
                            }
                            Err(text) => error.set(text),
                        }
                    });
                }
            }
        })
    };

    html! {
        <main>
            <h1>{ "Projekte" }</h1>
            <form {onsubmit}>
                <label for="title">{ "Titel" }</label>
                <input id="title" ref={title} />
                <label for="location">{ "Location" }</label>
                <input id="location" ref={location} />
                <button type="submit">{ "Projekt anlegen" }</button>
            </form>
            <p role="status">{ &*status }</p>
            <p role="alert">{ &*error }</p>
            <ul aria-label="Projekte">
                { for projects.0.iter().map(|project| html! {
                    <li key={project.id}>{ format!("{}, {}", project.title, project.location) }</li>
                }) }
            </ul>
            <canvas ref={canvas} width="64" height="64" role="img" aria-label="WebGL-Fläche"></canvas>
        </main>
    }
}
