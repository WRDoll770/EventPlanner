//! Was ein Browser am temporären Server sieht. Nur zum Lesen, und nur solange die
//! Verbindung steht.
//!
//! Die Seite kommt dort ohne HTTPS von einem PC im lokalen Netz. Sie speichert
//! nichts und fragt nie nach einem Passwort.

use std::time::Duration;

use ep_core::{Day, Period};
use ep_web_store::lan::{
    LAN_MARKER, LanAnswer, LanFixture, LanPacking, LanProject, LanProjects, LanState, LanTask,
};
use leptos::{ev, prelude::*, task::spawn_local};

use crate::{
    access::Gate,
    api::lan,
    browser::{sleep, today},
    form::{Field, described, focus},
    format::count,
    power::Safety,
    project_list::period_text,
};

const NAME: &str = "browser-name";
/// So lange wartet die Seite nach einem Fehler bis zum nächsten Versuch.
const RETRY: Duration = Duration::from_secs(2);

/// Der PC schreibt die Angabe in die Seite, bevor er sie ausliefert.
pub fn comes_from_temp_server() -> bool {
    let marker = format!("meta[name=\"{LAN_MARKER}\"]");
    document()
        .query_selector(&marker)
        .is_ok_and(|found| found.is_some())
}

/// Was die Seite gerade zeigt. Die Projekte stehen getrennt, damit Neues nicht die
/// ganze Seite neu aufbaut.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Step {
    Checking,
    Ask,
    Waiting(String),
    Rejected,
    Reading,
    Closed,
    Unreachable,
}

#[derive(Clone, Copy)]
struct Page {
    step: RwSignal<Step>,
    projects: RwSignal<Vec<LanProject>>,
    /// Bleibt stehen, damit die Seite am Ende dorthin zeigen kann.
    main_servers: RwSignal<Vec<String>>,
    /// War dieser Browser schon drin? Dann hat ihn jemand rausgeworfen.
    was_in: RwSignal<bool>,
    /// Zählt die eigenen Anfragen. Was davor losging, weiß nichts vom neuen Cookie.
    asked: StoredValue<u32>,
}

impl Page {
    fn show(self, state: LanState) {
        let (step, projects) = match state {
            LanState::New => (Step::Ask, Vec::new()),
            LanState::Waiting { code } => (Step::Waiting(code), Vec::new()),
            LanState::Rejected => (Step::Rejected, Vec::new()),
            LanState::Closed => (Step::Closed, Vec::new()),
            LanState::Accepted(LanProjects {
                main_servers,
                projects,
            }) => {
                self.main_servers.set(main_servers);
                self.was_in.set(true);
                (Step::Reading, projects)
            }
        };
        self.go(step, projects);
    }

    fn go(self, step: Step, projects: Vec<LanProject>) {
        if *self.projects.read_untracked() != projects {
            self.projects.set(projects);
        }
        if *self.step.read_untracked() != step {
            self.step.set(step);
        }
    }

    async fn follow(self) {
        let mut seen = 0;
        loop {
            let asked = self.asked.get_value();
            let answer = lan::look(seen).await;
            if asked != self.asked.get_value() {
                seen = 0;
                continue;
            }
            match answer {
                Ok(LanAnswer { version, state }) => {
                    seen = version;
                    self.show(state);
                }
                Err(_) => {
                    seen = 0;
                    // Nach dem Ende antwortet der PC auch nicht mehr. Der Grund bleibt stehen.
                    if *self.step.read_untracked() != Step::Closed {
                        self.go(Step::Unreachable, Vec::new());
                    }
                    sleep(RETRY).await;
                }
            }
        }
    }
}

#[component]
pub fn LanPage() -> impl IntoView {
    document().set_title("Temporärer Server, Event Planner");
    let page = Page {
        step: RwSignal::new(Step::Checking),
        projects: RwSignal::new(Vec::new()),
        main_servers: RwSignal::new(Vec::new()),
        was_in: RwSignal::new(false),
        asked: StoredValue::new(0),
    };
    // Läuft, bis die Seite zugeht.
    spawn_local(page.follow());
    move || match page.step.get() {
        Step::Checking => view! {
            <main class="gate"><p class="empty">"Wird geladen …"</p></main>
        }
        .into_any(),
        Step::Ask => view! { <Ask page /> }.into_any(),
        Step::Waiting(code) => view! { <Waiting code /> }.into_any(),
        Step::Rejected => view! { <Rejected page /> }.into_any(),
        Step::Reading => view! { <Projects page /> }.into_any(),
        Step::Closed => view! {
            <Gate title="Der temporäre Server ist beendet">
                <p>
                    "Dieser PC ist nicht mehr der temporäre Server. Meistens ist dann ein "
                    "Hauptserver wieder da."
                </p>
                <MainServers page />
                <p class="hint">"Springt der PC wieder ein, geht es hier von selbst weiter."</p>
            </Gate>
        }
        .into_any(),
        Step::Unreachable => view! {
            <Gate title="Keine Verbindung zum PC">
                <p role="alert">
                    "Der PC, der gerade der temporäre Server ist, antwortet nicht. Hier geht es "
                    "nur mit Verbindung weiter, denn dieser Browser speichert nichts."
                </p>
                <p>
                    "Bist du noch im selben WLAN? Vielleicht ist auch der Hauptserver wieder da. "
                    "Die Seite versucht es weiter."
                </p>
                <MainServers page />
            </Gate>
        }
        .into_any(),
    }
}

#[component]
fn MainServers(page: Page) -> impl IntoView {
    move || {
        let addresses = page.main_servers.get();
        let is_single = addresses.len() == 1;
        let links = addresses.into_iter().enumerate().map(|(index, address)| {
            let label = if is_single {
                "Zum Hauptserver".to_owned()
            } else {
                format!("Zu Server {}", index + 1)
            };
            view! { <a class="button" class:primary=index == 0 href=address>{label}</a> }
        });
        links.collect_view()
    }
}

/// Fragt an und zeigt, wie es weitergeht. Liefert den Grund, wenn es nicht klappt.
async fn ask(page: Page, name: &str) -> Result<(), String> {
    let answer = lan::ask(name).await.map_err(|error| error.text())?;
    page.asked.update_value(|asked| *asked += 1);
    page.was_in.set(false);
    page.show(answer.state);
    Ok(())
}

#[component]
fn Ask(page: Page) -> impl IntoView {
    view! {
        <Gate title="Am temporären Server mitlesen">
            <Show when=move || page.was_in.get()>
                <p class="warning" role="alert">
                    "Am PC wurde dein Zugang beendet. Du kannst neu anfragen."
                </p>
            </Show>
            <p>
                "Der Hauptserver ist gerade nicht erreichbar. Ein PC in diesem Netz vertritt ihn. "
                "Hier siehst du die Projekte, die er dafür bereithält. Ändern kannst du sie nur in "
                "der Desktop-App."
            </p>
            <AskForm page label="Anfragen" />
            <NotEncrypted />
        </Gate>
    }
}

#[component]
fn AskForm(page: Page, label: &'static str) -> impl IntoView {
    let name = RwSignal::new(String::new());
    let problem = RwSignal::new(None::<String>);
    let sending = RwSignal::new(false);
    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        if sending.get_untracked() {
            return;
        }
        sending.set(true);
        problem.set(None);
        spawn_local(async move {
            let result = ask(page, &name.get_untracked()).await;
            sending.try_set(false);
            if let Err(text) = result {
                problem.try_set(Some(text));
                focus(NAME);
            }
        });
    };
    view! {
        <form novalidate on:submit=on_submit>
            <Field id=NAME label="Wer bist du?" error=problem>
                <input
                    id=NAME
                    autocomplete="off"
                    maxlength="60"
                    placeholder="Zum Beispiel: Handy von Alex"
                    {..described(NAME, problem.into())}
                    bind:value=name
                />
            </Field>
            <button type="submit" class="button primary" disabled=sending>{label}</button>
        </form>
    }
}

/// Ein Passwort gehört hier nie hin. Das soll auch wissen, wer die Seite kennt.
#[component]
fn NotEncrypted() -> impl IntoView {
    view! {
        <p class="hint">
            "Die Verbindung ist nicht verschlüsselt. Wer im selben Netz ist, könnte mitlesen. "
            "Diese Seite fragt dich darum nie nach einem Passwort."
        </p>
    }
}

#[component]
fn Waiting(code: String) -> impl IntoView {
    view! {
        <Gate title="Warte auf Einlass">
            <p>"Am PC muss dich jemand hereinlassen. Dort steht derselbe Code:"</p>
            <p class="join-code" role="status">{code}</p>
            <p class="hint">"Lass die Seite offen. Sie geht dann von selbst weiter."</p>
        </Gate>
    }
}

#[component]
fn Rejected(page: Page) -> impl IntoView {
    view! {
        <Gate title="Nicht eingelassen">
            <p role="alert">
                "Am PC hat jemand deine Anfrage abgelehnt oder deinen Zugang beendet. Sprich kurz "
                "mit der Person dort, bevor du noch einmal anfragst."
            </p>
            <AskForm page label="Noch einmal anfragen" />
        </Gate>
    }
}

#[component]
fn Projects(page: Page) -> impl IntoView {
    let ids = Memo::new(move |_| {
        let projects = page.projects.read();
        let ids = projects.iter().map(|project| project.id.clone());
        ids.collect::<Vec<_>>()
    });
    // Ein einzelnes Projekt soll niemand erst aufklappen müssen.
    let is_single = ids.with_untracked(|ids| ids.len() == 1);
    view! {
        <main class="lan-projects">
            <p class="brand">"Event Planner"</p>
            <h1>"Projekte am temporären Server"</h1>
            <p class="soft">
                "Du liest hier nur mit. Neues erscheint sofort, solange die Verbindung zum PC "
                "steht. Gespeichert wird in diesem Browser nichts, und die Verbindung ist nicht "
                "verschlüsselt."
            </p>
            <Show when=move || ids.read().is_empty()>
                <p class="empty">"Der PC hält gerade kein Projekt bereit."</p>
            </Show>
            <For each=move || ids.get() key=|id| id.clone() let:id>
                <ProjectCard page id is_open=is_single />
            </For>
        </main>
    }
}

fn period(project: &LanProject) -> Option<Period> {
    let (first, last) = project.period?;
    let day = Day::from_days_since_1970;
    Period::new(day(first), day(last)).ok()
}

fn or(text: &str, missing: &str) -> String {
    if text.is_empty() { missing } else { text }.to_owned()
}

#[component]
fn ProjectCard(page: Page, id: String, is_open: bool) -> impl IntoView {
    let project = Memo::new(move |_| {
        let projects = page.projects.read();
        projects.iter().find(|project| project.id == id).cloned()
    });
    let part = move |read: fn(&LanProject) -> String| {
        move || project.read().as_ref().map(read).unwrap_or_default()
    };
    let tasks = Memo::new(move |_| project.get().map(|now| now.tasks).unwrap_or_default());
    let packing = Memo::new(move |_| project.get().map(|now| now.packing).unwrap_or_default());
    let fixtures = Memo::new(move |_| project.get().map(|now| now.fixtures).unwrap_or_default());
    view! {
        <details class="lan-project" open=is_open>
            <summary>
                <h2>{part(|project| or(&project.name, "Ohne Namen"))}</h2>
                <span>{part(|project| or(&project.location, "Location noch offen"))}</span>
                <span>{part(|project| period_text(period(project), today()))}</span>
            </summary>
            <p class="note">{part(|project| project.note.clone())}</p>
            <section>
                <h3>"Aufgaben"</h3>
                {move || rows(tasks.get(), "Keine Aufgaben.", task_row)}
            </section>
            <section>
                <h3>"Packliste"</h3>
                {move || rows(packing.get(), "Die Packliste ist leer.", packing_row)}
            </section>
            <section>
                <h3>"Strom und DMX"</h3>
                <Show when=move || !fixtures.read().is_empty()>
                    <Safety />
                </Show>
                {move || rows(fixtures.get(), "Noch keine Geräte geplant.", fixture_row)}
            </section>
        </details>
    }
}

/// Text einer Zeile und ihr Zustand.
type Row = (String, String);

fn rows<T>(entries: Vec<T>, empty: &'static str, row: fn(T) -> Row) -> AnyView {
    if entries.is_empty() {
        return view! { <p class="soft">{empty}</p> }.into_any();
    }
    let rows = entries.into_iter().map(row).map(|(title, state)| {
        view! {
            <li class="row">
                <div class="row-text">
                    <b>{title}</b>
                    <span>{state}</span>
                </div>
            </li>
        }
    });
    view! { <ul class="rows">{rows.collect_view()}</ul> }.into_any()
}

fn task_row(task: LanTask) -> Row {
    let state = if task.done { "Erledigt" } else { "Offen" };
    (task.title, state.to_owned())
}

fn packing_row(entry: LanPacking) -> Row {
    let state = match (entry.packed, entry.returned) {
        (_, true) => "Zurück im Lager",
        (true, false) => "Gepackt",
        (false, false) => "Noch nicht gepackt",
    };
    let quantity = count(entry.quantity.into(), "Stück", "Stück");
    (entry.title, format!("{quantity} · {state}"))
}

fn fixture_row(fixture: LanFixture) -> Row {
    let circuit = match fixture.circuit.as_str() {
        "" => "Kein Stromkreis".to_owned(),
        circuit => format!("Stromkreis {circuit}"),
    };
    let address = match fixture.address.as_str() {
        "" => "keine DMX-Adresse".to_owned(),
        address => format!("DMX {address}"),
    };
    (
        or(&fixture.name, "Ohne Namen"),
        format!("{circuit} · {address}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_say_in_words_what_is_open() {
        let packing = |packed, returned| {
            let entry = LanPacking {
                title: "Lampe".to_owned(),
                quantity: 4,
                packed,
                returned,
            };
            packing_row(entry).1
        };
        assert_eq!(packing(false, false), "4 Stück · Noch nicht gepackt");
        assert_eq!(packing(true, false), "4 Stück · Gepackt");
        assert_eq!(packing(true, true), "4 Stück · Zurück im Lager");
        let fixture = |circuit: &str, address: &str| {
            fixture_row(LanFixture {
                name: "Spot".to_owned(),
                circuit: circuit.to_owned(),
                address: address.to_owned(),
            })
            .1
        };
        assert_eq!(fixture("", ""), "Kein Stromkreis · keine DMX-Adresse");
        let planned = fixture("Bühne L1.2", "2.101");
        assert_eq!(planned, "Stromkreis Bühne L1.2 · DMX 2.101");
    }
}
