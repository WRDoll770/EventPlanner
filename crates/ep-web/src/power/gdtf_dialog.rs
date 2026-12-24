use ep_core::Id;
use ep_planner::{MAX_NEW_FIXTURES, add_from_gdtf, known_type, number_text, read_count, type_name};
use ep_web_store::new_id;
use leptos::{ev, prelude::*, task::spawn_local};
use planner_core::{
    import::import_gdtf,
    model::{FixtureType, devices},
};

use super::{
    import_file::ChosenFile,
    save::{Failure, not_saved, write},
};
use crate::{
    dialog::DialogFrame,
    form::{Field, described},
    format::count,
    gdtf_page::mode_text,
    state::{Data, app_state},
};

const FILE: &str = "gdtf-file";
const MODE: &str = "gdtf-mode";
const COUNT: &str = "gdtf-count";
const FIRST_COUNT: &str = "1";
const MAX_MEGABYTES: u32 = (ep_gdtf::MAX_FILE / 1024 / 1024) as u32;

/// Ein DMX-Modus aus der Datei.
#[derive(Clone, Debug, PartialEq)]
struct ModeChoice {
    /// Name und Kanäle, wie in der GDTF-Ablage.
    label: String,
    kind: FixtureType,
    /// Kanäle und Leistung ließen sich nicht sicher bestimmen.
    is_unsure: bool,
}

/// Legt Geräte aus einer GDTF-Datei an.
#[component]
pub fn GdtfDialog(project: Id) -> impl IntoView {
    let state = app_state();
    let file = ChosenFile::<Vec<ModeChoice>>::default();
    let ChosenFile {
        content: modes,
        error: file_error,
        busy,
    } = file;
    // Der Platz in `modes`. Namen können doppelt sein.
    let picked = RwSignal::new(None::<usize>);
    let amount = RwSignal::new(FIRST_COUNT.to_owned());
    let mode_error = RwSignal::new(None::<String>);
    let count_error = RwSignal::new(None::<String>);
    let problem = RwSignal::new(None::<String>);
    let close = move || state.dialog.set(None);

    let choice = Memo::new(move |_| {
        let modes = modes.read();
        let modes = modes.as_ref()?;
        // Bei mehreren soll niemand aus Versehen den ersten nehmen.
        let index = picked.get().or((modes.len() == 1).then_some(0))?;
        modes.get(index).cloned()
    });
    let known = Memo::new(move |_| {
        let choice = choice.get()?;
        state.data.with(|data| match data {
            Data::Ready(snapshot) => known_type(&snapshot.current, project, &choice.kind),
            _ => None,
        })
    });

    let on_file = move |event: ev::Event| {
        for error in [mode_error, count_error, problem] {
            error.set(None);
        }
        picked.set(None);
        file.load(&event, MAX_MEGABYTES, read);
    };

    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        if busy.get_untracked() {
            return;
        }
        problem.set(None);
        if modes.read_untracked().is_none() {
            file_error.set(Some("Bitte wähle zuerst eine Datei.".to_owned()));
            return;
        }
        let choice = choice.get_untracked();
        let missing = choice.is_none();
        mode_error.set(missing.then(|| "Bitte wähle den DMX-Modus.".to_owned()));
        let amount = read_count(&amount.read_untracked(), MAX_NEW_FIXTURES);
        let amount = amount.filter(|amount| *amount > 0);
        count_error.set(
            amount
                .is_none()
                .then(|| format!("Bitte gib eine ganze Zahl von 1 bis {MAX_NEW_FIXTURES} ein.")),
        );
        let (Some(choice), Some(amount)) = (choice, amount) else {
            return;
        };
        busy.set(true);
        spawn_local(async move {
            let result = match (0..=amount)
                .map(|_| new_id())
                .collect::<Result<Vec<_>, _>>()
            {
                Err(error) => Err(not_saved(error)),
                Ok(mut ids) => {
                    let type_id = ids.remove(0);
                    write::<()>(state, project, |history| {
                        let ids = ids.iter().copied();
                        Ok(add_from_gdtf(history, project, &choice.kind, type_id, ids))
                    })
                    .await
                }
            };
            busy.set(false);
            match result {
                Ok(()) => {
                    close();
                    state.notify(format!("{} angelegt.", devices(amount as usize)));
                }
                Err(Failure::Text(text)) => problem.set(Some(text)),
                Err(Failure::Changed(..)) => {}
            }
        });
    };

    let options = move || {
        let modes = modes.get()?;
        let is_open = modes.len() > 1;
        let mode_attributes = described(MODE, mode_error.into());
        let count_attributes = described(COUNT, count_error.into());
        let options = modes.into_iter().enumerate().map(|(index, mode)| {
            view! { <option value=index.to_string()>{mode.label}</option> }
        });
        Some(view! {
            <Field id=MODE label="DMX-Modus" error=mode_error>
                <select
                    id=MODE
                    on:change=move |event| {
                        mode_error.set(None);
                        picked.set(event_target_value(&event).parse().ok());
                    }
                    {..mode_attributes}
                >
                    {is_open.then(|| view! { <option value="">"Bitte wählen"</option> })}
                    {options.collect_view()}
                </select>
            </Field>
            <Field id=COUNT label="Anzahl" error=count_error>
                <input id=COUNT inputmode="numeric" autocomplete="off" {..count_attributes} bind:value=amount />
            </Field>
        })
    };

    let file_attributes = described(FILE, file_error.into());
    view! {
        <DialogFrame
            title="Geräte aus GDTF laden"
            is_dirty=move |()| modes.read_untracked().is_some()
            on_close=move |()| close()
        >
            <form novalidate on:submit=on_submit>
                <Field id=FILE label="GDTF-Datei" error=file_error>
                    <input id=FILE type="file" accept=".gdtf" {..file_attributes} on:change=on_file />
                </Field>
                {options}
                <p role="status">
                    {move || match choice.get() {
                        Some(choice) => summary(&choice.kind, known.get().as_ref()),
                        None if busy.get() => "Wird gelesen …".to_owned(),
                        None => String::new(),
                    }}
                </p>
                {move || {
                    let hints = hints(&choice.get()?, known.get().as_ref());
                    (!hints.is_empty())
                        .then(|| {
                            let hints = hints.into_iter().map(|hint| view! { <p>{hint}</p> });
                            view! { <div class="warning">{hints.collect_view()}</div> }
                        })
                }}
                <p role="alert" class="problem">{problem}</p>
                <div class="actions">
                    <button type="button" class="button" on:click=move |_| close()>"Abbrechen"</button>
                    <button
                        type="submit"
                        class="button primary"
                        disabled=move || busy.get() || modes.read().is_none()
                    >
                        "Anlegen"
                    </button>
                </div>
            </form>
        </DialogFrame>
    }
}

fn read(bytes: &[u8]) -> Result<Vec<ModeChoice>, String> {
    let details = ep_gdtf::read(bytes).map_err(|error| error.to_string())?;
    let import = import_gdtf(bytes)?;
    // Beide lesen dieselben Modi in derselben Reihenfolge.
    let modes = details.modes.iter().zip(import.types);
    let modes = modes.map(|(mode, kind)| ModeChoice {
        label: mode_text(mode),
        kind,
        is_unsure: mode.channels.is_none(),
    });
    Ok(modes.collect())
}

/// Was die Geräte bekommen. Bei einem vorhandenen Gerätetyp gelten seine Angaben.
fn summary(kind: &FixtureType, known: Option<&FixtureType>) -> String {
    let shown = known.unwrap_or(kind);
    let channels = match shown.channels.as_slice() {
        [] => "keine DMX-Kanäle".to_owned(),
        [channels] => count((*channels).into(), "DMX-Kanal", "DMX-Kanäle"),
        several => {
            let several: Vec<String> = several.iter().map(u32::to_string).collect();
            format!("{} DMX-Kanäle", several.join(" + "))
        }
    };
    let watts = match shown.watts {
        Some(watts) => format!("{} W", number_text(watts)),
        None => "Leistung unbekannt".to_owned(),
    };
    let cos_phi = shown.cos_phi.map(number_text);
    let cos_phi = cos_phi.map(|cos_phi| format!(", Leistungsfaktor {cos_phi}"));
    let text = format!(
        "{}: je Gerät {channels}, {watts}{}.",
        type_name(shown),
        cos_phi.unwrap_or_default()
    );
    match known {
        Some(_) => {
            format!("{text} Diesen Gerätetyp gibt es im Projekt schon, seine Angaben bleiben.")
        }
        None => text,
    }
}

fn hints(choice: &ModeChoice, known: Option<&FixtureType>) -> Vec<&'static str> {
    let kind = known.unwrap_or(&choice.kind);
    let mut hints = Vec::new();
    if choice.is_unsure {
        hints.push(
            "Die Datei ist zu groß oder zu verschachtelt. Bitte prüf Kanäle und Leistung nach dem Anlegen.",
        );
    }
    if kind.watts.is_none() {
        hints.push(match kind.watts_source.as_str() {
            "gdtf-vorgabe" => {
                "In der Datei steht nur der Vorgabewert der GDTF-Norm von 1000 W, er wird nicht übernommen. \
                 Bis du die Leistung einträgst, fehlen die Geräte in der Stromrechnung."
            }
            _ => {
                "Die Leistung fehlt in der Datei. \
                 Bis du sie einträgst, fehlen die Geräte in der Stromrechnung."
            }
        });
    } else if kind.watts_source == "gdtf-lampe" {
        hints.push(
            "Die Datei nennt nur die Leistung der Lichtquelle. Das ganze Gerät braucht meist mehr.",
        );
    }
    hints
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(watts: Option<f64>, source: &str) -> FixtureType {
        FixtureType {
            name: "Beispiel Spot".to_owned(),
            mode: "Basic".to_owned(),
            channels: vec![16, 1],
            watts,
            watts_source: source.to_owned(),
            ..Default::default()
        }
    }

    fn choice(watts: Option<f64>, source: &str) -> ModeChoice {
        ModeChoice {
            label: String::new(),
            kind: kind(watts, source),
            is_unsure: false,
        }
    }

    #[test]
    fn summary_names_what_the_devices_get() {
        let mut new = kind(Some(450.5), "gdtf");
        new.cos_phi = Some(0.95);
        assert_eq!(
            summary(&new, None),
            "Beispiel Spot, Basic: je Gerät 16 + 1 DMX-Kanäle, 450,5 W, Leistungsfaktor 0,95."
        );
        assert_eq!(
            summary(&new, Some(&kind(Some(500.0), "manuell"))),
            "Beispiel Spot, Basic: je Gerät 16 + 1 DMX-Kanäle, 500 W. \
             Diesen Gerätetyp gibt es im Projekt schon, seine Angaben bleiben."
        );
        new.channels = Vec::new();
        new.watts = None;
        new.cos_phi = None;
        assert_eq!(
            summary(&new, None),
            "Beispiel Spot, Basic: je Gerät keine DMX-Kanäle, Leistung unbekannt."
        );
    }

    #[test]
    fn hints_tell_unknown_and_partial_power_apart() {
        assert!(hints(&choice(Some(450.0), "gdtf"), None).is_empty());
        let texts = [
            (choice(None, ""), "fehlt in der Datei"),
            (choice(None, "gdtf-vorgabe"), "Vorgabewert"),
            (choice(Some(300.0), "gdtf-lampe"), "Lichtquelle"),
        ];
        for (choice, part) in texts {
            let hints = hints(&choice, None);
            assert!(hints.len() == 1 && hints[0].contains(part), "{hints:?}");
        }
        // Von Hand eingetragen gilt, was im Projekt steht.
        let known = kind(Some(500.0), "manuell");
        assert!(hints(&choice(None, ""), Some(&known)).is_empty());
        let unsure = ModeChoice {
            is_unsure: true,
            ..choice(None, "")
        };
        assert_eq!(hints(&unsure, None).len(), 2);
    }
}
