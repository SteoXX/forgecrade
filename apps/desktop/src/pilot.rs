//! Interactive desktop access to the single, explicitly initialized offline Pilot.

use std::{path::PathBuf, rc::Rc, time::Duration};

use dioxus::prelude::*;
use forgecrade_application::{AppError, Command, ProjectView, Snapshot};
use forgecrade_pilot::{Pilot, PilotError};

use crate::{
    Request,
    projects::{self, workflow::DiffRequest},
    reconcile_snapshot,
    visual::{Badge, Glyph, Icon},
};

#[derive(Clone)]
struct Session {
    pilot: Rc<Pilot>,
    root: PathBuf,
}

const PILOT_FOLDER: &str = "ForgeCrade-Pilot";

#[derive(Clone, Copy)]
enum FolderAction {
    Open,
    Create,
}

impl FolderAction {
    fn title(self) -> &'static str {
        match self {
            Self::Open => "Apri la cartella Pilot inizializzata",
            Self::Create => "Scegli dove creare la nuova cartella ForgeCrade-Pilot",
        }
    }
}

#[component]
pub(crate) fn PilotFixture(mut activity: Signal<bool>) -> Element {
    let mut work = use_signal(|| false);
    let mut session = use_signal(|| None::<Session>);
    let mut snapshot = use_signal(|| None::<Snapshot>);
    let mut notice = use_signal(|| None::<&'static str>);
    let mut control_pending = use_signal(|| false);
    let mut diff_pending = use_signal(|| false);
    use_effect(move || {
        let active = work() || control_pending() || diff_pending();
        if *activity.peek() != active {
            activity.set(active);
        }
    });
    let busy = work();
    let controls_available = !control_pending();
    let opened = session.read().is_some();
    let (badge, tone) = if opened {
        ("Registro aperto", "positive")
    } else {
        ("Registro da aprire", "muted")
    };

    let choose_workspace = use_callback(move |action: FolderAction| {
        if work() {
            return;
        }
        work.set(true);
        notice.set(None);
        spawn(async move {
            if let Some(directory) = projects::choose_directory(action.title()).await {
                let result = match action {
                    FolderAction::Open => open(directory).await,
                    FolderAction::Create => create(directory).await,
                };
                match result {
                    Ok((opened, next)) => {
                        snapshot.set(Some(next));
                        session.set(Some(opened));
                    }
                    Err(error) => notice.set(Some(message(&error))),
                }
            }
            work.set(false);
        });
    });

    let read_diff = use_callback(move |request: DiffRequest| {
        let current = session.peek().clone();
        if let Some(current) = current
            && !diff_pending()
        {
            diff_pending.set(true);
            spawn(async move {
                let diff = current
                    .pilot
                    .candidate_review(request.project, request.run)
                    .await
                    .ok()
                    .flatten();
                let _ = request.reply.send(diff);
                diff_pending.set(false);
            });
        }
    });
    let send = use_callback(move |request: Request| {
        let is_control = matches!(
            request.command,
            Command::Pause(_) | Command::CancelPlanner(..)
        );
        if (work() && !is_control) || control_pending() {
            return;
        }
        let current = session.peek().clone();
        let Some(current) = current else { return };
        let rendered = snapshot
            .read()
            .as_ref()
            .and_then(|state| state.selected.clone());
        notice.set(None);
        if is_control {
            control_pending.set(true);
        } else {
            work.set(true);
        }
        spawn(async move {
            let result = execute(&current, request, rendered, snapshot).await;
            if let Err(error) = result {
                notice.set(Some(message(&error)));
                // A failed receipt can coexist with a newer durable workflow state.
                if let Ok(next) = current.pilot.execute(Command::Refresh).await {
                    reconcile_snapshot(snapshot, next);
                }
            }
            if is_control {
                control_pending.set(false);
            } else {
                work.set(false);
            }
        });
    });

    rsx! {
        section { class: "project-main", aria_label: "Pilot offline", aria_busy: busy,
            div { class: "panel project-panel",
                div { class: "between",
                    div {
                        div { class: "eyebrow active", Icon { glyph: Glyph::Branch } "Fixture sintetica" }
                        h2 { "Pilot offline" }
                    }
                    Badge { label: badge, tone }
                }
                if !cfg!(target_os = "linux") {
                    p { class: "notice warning", "L’isolamento richiesto dal Pilot è disponibile su Linux." }
                } else if !opened {
                    p { class: "muted", "Crea la fixture in una nuova cartella ForgeCrade-Pilot o apri una copia già inizializzata." }
                    div { class: "actions",
                        button {
                            class: "btn accent", r#type: "button", disabled: busy,
                            onclick: move |_| choose_workspace.call(FolderAction::Create),
                            Icon { glyph: Glyph::Plus } "Crea fixture Pilot"
                        }
                        button {
                            class: "btn outline", r#type: "button", disabled: busy,
                            onclick: move |_| choose_workspace.call(FolderAction::Open),
                            Icon { glyph: Glyph::Folder } "Apri cartella Pilot"
                        }
                    }
                } else {
                    p { class: "muted", "Base e repository sono fissati dalla fixture. Le consegne autorizzate creano solo una ref Git privata." }
                    div { class: "actions",
                        button {
                            class: "btn outline", r#type: "button", disabled: busy || !controls_available,
                            onclick: move |_| send.call(Request::global(Command::Refresh)),
                            Icon { glyph: Glyph::Refresh } "Rileggi Pilot"
                        }
                        button {
                            class: "btn outline", r#type: "button", disabled: busy || !controls_available || diff_pending(),
                            onclick: move |_| {
                                snapshot.set(None);
                                session.set(None);
                                notice.set(None);
                            },
                            "Chiudi Pilot"
                        }
                    }
                }
                if busy {
                    p { class: "muted", role: "status", "Operazione Pilot in corso…" }
                }
                if let Some(error) = notice() {
                    p { class: "notice warning", role: "alert", "{error}" }
                }
            }
            if let Some(state) = snapshot.read().as_ref() {
                {crate::pending_receipts(state, send, busy || !controls_available)}
                if let Some(current) = session.read().as_ref()
                    && state.projects.is_empty() {
                    {
                        let repo = current.root.join("projects").join("Pilot");
                        rsx! {
                            section { class: "panel project-panel",
                                h3 { "Repository sintetico" }
                                p { class: "muted", "Registra la copia Pilot verificata con il suo branch e la sua revisione iniziale." }
                                button {
                                    class: "btn accent action-start", r#type: "button", disabled: busy,
                                    onclick: move |_| send.call(Request::global(Command::Register(repo.clone()))),
                                    Icon { glyph: Glyph::Plus } "Registra fixture Pilot"
                                }
                            }
                        }
                    }
                } else {
                    {projects::render_pilot(state, send, !busy && controls_available, controls_available, read_diff)}
                }
            }
        }
    }
}

async fn create(parent: PathBuf) -> Result<(Session, Snapshot), PilotError> {
    let root = parent.join(PILOT_FOLDER);
    let initialization = root.clone();
    tokio::task::spawn_blocking(move || Pilot::initialize(&initialization)).await??;
    open(root).await
}

async fn open(root: PathBuf) -> Result<(Session, Snapshot), PilotError> {
    let root = std::path::absolute(root)?;
    let pilot = Rc::new(Pilot::open(root.clone()).await?);
    let next = pilot.execute(Command::Refresh).await?;
    Ok((Session { pilot, root }, next))
}

async fn execute(
    session: &Session,
    request: Request,
    rendered: Option<ProjectView>,
    snapshot: Signal<Option<Snapshot>>,
) -> Result<(), PilotError> {
    let observe = matches!(
        request.command,
        Command::Authorize(_)
            | Command::Suggest(_)
            | Command::Launch(_)
            | Command::ConfirmLaunch(..)
    );
    let operation = async {
        if let Some(scope) = request.scope {
            if request.recover {
                return session.pilot.recover_window(scope).await;
            }
            let view = rendered
                .filter(|view| {
                    view.id == scope.project
                        && Pilot::accepts_revision(view, scope.version, &request.command)
                })
                .ok_or(PilotError::Stale)?;
            session
                .pilot
                .execute_window(&view, scope, request.command)
                .await
        } else {
            if !permits_global(&session.root, &request.command) {
                return Err(PilotError::Policy);
            }
            session.pilot.execute(request.command).await
        }
    };
    let mut next = if observe {
        let delay = Duration::from_millis(450);
        let mut refresh = tokio::time::interval_at(tokio::time::Instant::now() + delay, delay);
        refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        tokio::pin!(operation);
        loop {
            tokio::select! {
                result = &mut operation => break result?,
                _ = refresh.tick() => {
                    if let Ok(next) = session.pilot.execute(Command::Refresh).await {
                        reconcile_snapshot(snapshot, next);
                    }
                }
            }
        }
    } else {
        operation.await?
    };
    if let Some(scope) = request.scope {
        session.pilot.acknowledge_window(scope).await?;
        next.pending.retain(|pending| *pending != scope);
    }
    reconcile_snapshot(snapshot, next);
    Ok(())
}

fn permits_global(root: &std::path::Path, command: &Command) -> bool {
    match command {
        Command::Refresh => true,
        Command::Register(repo) => repo == &root.join("projects").join("Pilot"),
        _ => false,
    }
}

fn message(error: &PilotError) -> &'static str {
    match error {
        PilotError::Identity => "La cartella scelta non identifica una fixture Pilot valida.",
        PilotError::Io(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            "Il nome ForgeCrade-Pilot è già in uso nella posizione scelta."
        }
        PilotError::Policy => {
            "Il Pilot non consente questa operazione con la configurazione corrente."
        }
        PilotError::Stale | PilotError::Application(AppError::Stale) => {
            "Lo stato del Pilot è cambiato. Rileggi il registro e verifica la richiesta."
        }
        PilotError::Busy | PilotError::Application(AppError::Locked | AppError::Busy) => {
            "Il Pilot è già in uso o il registro è occupato."
        }
        PilotError::Unavailable | PilotError::Application(AppError::Unavailable) => {
            "L’isolamento richiesto dal Pilot non è disponibile."
        }
        _ => "Impossibile confermare l’operazione Pilot. Verifica il registro.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn creating_pilot_leaves_an_existing_destination_intact()
    -> Result<(), Box<dyn std::error::Error>> {
        let parent = tempfile::tempdir()?;
        let root = parent.path().join(PILOT_FOLDER);
        std::fs::create_dir(&root)?;
        let marker = root.join("kept");
        std::fs::write(&marker, b"preserved")?;
        assert!(matches!(create(parent.path().to_path_buf()).await,
            Err(PilotError::Io(error)) if error.kind() == std::io::ErrorKind::AlreadyExists));
        assert_eq!(std::fs::read(marker)?, b"preserved");
        Ok(())
    }

    #[test]
    fn only_the_bound_synthetic_repository_can_be_registered() {
        let root = Path::new("fixture");
        assert!(permits_global(root, &Command::Refresh));
        assert!(permits_global(
            root,
            &Command::Register(root.join("projects/Pilot"))
        ));
        assert!(!permits_global(
            root,
            &Command::Register(root.join("projects/Other"))
        ));
        assert!(!permits_global(
            root,
            &Command::Register(root.join("projects/../projects/Pilot"))
        ));
        assert!(!permits_global(root, &Command::Backup(root.to_owned())));
    }
}
