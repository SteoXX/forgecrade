#![forbid(unsafe_code)]
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

//! Native ForgeCrade window and desktop integration.

pub(crate) mod archive;
mod demo;
mod invoice;
mod minutes;
mod pilot;
pub(crate) mod projects;
mod t3;
pub(crate) mod task;
pub(crate) mod visual;
mod workspace;

use dioxus::desktop::{
    Config, LogicalSize, WindowBuilder, WindowCloseBehaviour, WindowEvent, tao::event::Event,
    use_asset_handler, use_window, use_wry_event_handler,
};
use dioxus::html::input_data::keyboard_types::{Key, Modifiers};
use dioxus::html::point_interaction::ModifiersInteraction;
use dioxus::prelude::*;
use forgecrade_application::{Client, Command, ProjectId, Snapshot};
use forgecrade_platform::Preferences;
use std::rc::Rc;
use tracing_subscriber::{Layer, filter::Targets, prelude::*};
use visual::{Brand, CSS, Glyph, Icon, IconButton};

// RSX interprets braces in inline strings as interpolation.
pub(crate) const SHA256_PATTERN: &str = "[0-9a-f]{64}";

const INDEX: &str = r#"<!doctype html>
<html lang="it">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Forgecrade</title>
</head>
<body><div id="dioxus-root"></div></body>
</html>"#;

pub(crate) fn main() -> std::io::Result<()> {
    launch(App, None)
}

pub(crate) fn launch(root: fn() -> Element, initial: Option<Client>) -> std::io::Result<()> {
    let _ = tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .json()
                .with_filter(Targets::new().with_target("forgecrade", tracing::Level::INFO)),
        )
        .try_init();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let _runtime_handle = runtime.enter();
    let prefs = Preferences::load();
    let window = WindowBuilder::new()
        .with_title("Forgecrade")
        .with_inner_size(LogicalSize::new(prefs.width, prefs.height))
        .with_min_inner_size(LogicalSize::new(480.0, 360.0));
    let color = if prefs.dark {
        (16, 17, 19, 255)
    } else {
        (248, 248, 244, 255)
    };
    let config = Config::new()
        .with_window(window)
        .with_data_directory(forgecrade_platform::webview_directory()?)
        .with_custom_index(INDEX.to_owned())
        .with_root_name("dioxus-root")
        .with_menu(None)
        .with_background_color(color)
        .with_disable_context_menu(false)
        .with_close_behaviour(WindowCloseBehaviour::LastWindowHides);
    dioxus::LaunchBuilder::desktop()
        .with_context(prefs)
        .with_context(initial)
        .with_cfg(config)
        .launch(root);
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Screen {
    Projects,
    Invoice,
    Demo,
    Workspace,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct ProjectScope {
    pub id: ProjectId,
    pub version: u64,
}

pub(crate) struct Request {
    recover: bool,
    command: Command,
    scope: Option<forgecrade_application::CommandScope>,
}

impl Request {
    pub(crate) fn global(command: Command) -> Self {
        Self {
            command,
            recover: false,
            scope: None,
        }
    }

    pub(crate) fn project(scope: ProjectScope, command: Command) -> Self {
        Self {
            command,
            recover: false,
            scope: Some(forgecrade_application::CommandScope {
                project: scope.id,
                version: scope.version,
                key: forgecrade_application::OperationId::new(),
            }),
        }
    }
}

#[derive(Default)]
enum LocalStatus {
    #[default]
    Loading,
    Busy,
    Ready,
    Error(String),
}

impl LocalStatus {
    fn label(&self) -> &str {
        match self {
            Self::Loading => "Apertura del registro…",
            Self::Busy => "Operazione in corso…",
            Self::Ready => "Servizio connesso",
            Self::Error(_) => "Verifica richiesta",
        }
    }

    fn tone(&self) -> &'static str {
        match self {
            Self::Ready => "positive",
            Self::Error(_) => "warning",
            _ => "muted",
        }
    }
}

#[component]
pub(crate) fn App() -> Element {
    use_asset_handler("branding", visual::serve_asset);
    let initial_prefs = use_context::<Preferences>();
    let mut prefs = use_signal(move || initial_prefs);
    let mut screen = use_signal(|| Screen::Projects);
    let client = use_context_provider(|| Signal::new(consume_context::<Option<Client>>()));
    use_context_provider(visual::Clipboard::spawn);
    let snapshot = use_signal(|| None::<Snapshot>);
    let mut status = use_signal(LocalStatus::default);
    let mut notice = use_signal(|| None::<&'static str>);
    let mut close_deferred = use_signal(|| false);
    let invoice_work = use_signal(|| false);
    let invoice_control = use_signal(|| false);
    let demo_modal = use_signal(|| false);
    let mut demo_search = use_signal(|| 0u64);
    let minutes_work = use_signal(|| false);
    let task_work = use_signal(|| false);
    let pilot_work = use_signal(|| false);
    let t3_work = use_signal(|| false);
    let archive_work = use_context_provider(|| Signal::new(false));
    let mut fixtures_seen = use_signal(|| false);
    let mut workspace_seen = use_signal(|| false);
    let mut demo_seen = use_signal(|| false);
    let mut control_pending = use_signal(|| false);
    let mut epoch = use_signal(|| 0u64);
    let mut content = use_signal(|| None::<Rc<MountedData>>);

    let send = use_callback(move |request: Request| {
        let is_control = matches!(
            request.command,
            Command::Pause(_) | Command::CancelPlanner(..)
        );
        if matches!(*status.peek(), LocalStatus::Busy) {
            if is_control && !*control_pending.peek() {
                control_pending.set(true);
                let next_epoch = epoch.peek().wrapping_add(1);
                epoch.set(next_epoch);
                spawn(async move {
                    let current = client.peek().clone();
                    if let (Some(client), Some(scope)) = (current, request.scope) {
                        match send_window(&client, scope, request).await {
                            Ok(next) => reconcile_snapshot(snapshot, next),
                            Err(_) => notice.set(Some(
                                "Impossibile confermare lo stop. Verifica lo stato del tentativo.",
                            )),
                        }
                    }
                    control_pending.set(false);
                });
            }
            return;
        }
        notice.set(None);
        let next_epoch = epoch.peek().wrapping_add(1);
        epoch.set(next_epoch);
        status.set(LocalStatus::Busy);
        spawn(execute(request, client, snapshot, status));
    });
    let _ =
        use_future(move || execute(Request::global(Command::Refresh), client, snapshot, status));
    let _ = use_future(move || observe(client, snapshot, status, epoch));

    let window = use_window();
    let closing_window = window.clone();
    let saves = use_hook(move || {
        let (sender, receiver) = tokio::sync::watch::channel(None);
        spawn(async move {
            persist_preferences(
                receiver,
                |prefs| prefs.save(),
                move || {
                    notice.set(Some("Impossibile salvare le preferenze della finestra."));
                },
            )
            .await;
            closing_window.close();
        });
        sender
    });
    let close_saves = saves.clone();
    let window_for_events = window.clone();
    let _ = use_wry_event_handler(move |event, _| {
        let Event::WindowEvent {
            window_id,
            event: WindowEvent::CloseRequested,
            ..
        } = event
        else {
            return;
        };
        if *window_id != window_for_events.id() {
            return;
        }
        let busy = matches!(*status.peek(), LocalStatus::Busy)
            || *control_pending.peek()
            || *invoice_work.peek()
            || *invoice_control.peek()
            || *task_work.peek()
            || *minutes_work.peek()
            || *pilot_work.peek()
            || *t3_work.peek()
            || *archive_work.peek();
        if busy {
            close_deferred.set(true);
            let window = window_for_events.clone();
            spawn(async move {
                // Dioxus processes the native close event after this callback.
                window.set_visible(true);
                window.set_focus();
            });
        } else {
            if let Some(client) = client.peek().as_ref() {
                client.cancel();
            }
            close_saves.send_replace(Some((
                window_preferences(*prefs.peek(), &window_for_events),
                true,
            )));
        }
    });

    let closable_window = window.clone();
    use_effect(move || {
        let working = matches!(*status.read(), LocalStatus::Busy)
            || control_pending()
            || invoice_work()
            || invoice_control()
            || minutes_work()
            || task_work()
            || pilot_work()
            || t3_work()
            || archive_work();
        if !working && *close_deferred.peek() {
            close_deferred.set(false);
        }
        closable_window.set_closable(!working);
    });
    let busy = matches!(*status.read(), LocalStatus::Busy | LocalStatus::Loading);
    let healthy = matches!(*status.read(), LocalStatus::Ready);
    let dark = prefs().dark;
    let compact = prefs().compact;
    let active = screen();
    let overlay_open = active == Screen::Demo && demo_modal();
    let theme_label = if dark {
        "Usa tema chiaro"
    } else {
        "Usa tema scuro"
    };
    let status_tone = status.read().tone();
    let status_label = status.read().label().to_owned();
    let theme_window = window.clone();
    let theme_saves = saves.clone();
    let move_focus = use_callback(move |()| {
        let target = content.peek().clone();
        if let Some(target) = target {
            spawn(async move {
                let _ = target.set_focus(true).await;
            });
        }
    });
    let navigate = use_callback(move |next| {
        if screen() != next {
            match next {
                Screen::Invoice => fixtures_seen.set(true),
                Screen::Workspace => workspace_seen.set(true),
                Screen::Demo => demo_seen.set(true),
                Screen::Projects => (),
            }
            screen.set(next);
            move_focus.call(());
        }
    });

    rsx! {
        style { "{CSS}" }
        div {
            class: "shell",
            onkeydown: move |event: KeyboardEvent| {
                let key = event.key();
                let modifiers = event.modifiers();
                if active == Screen::Demo && !overlay_open
                    && modifiers.intersects(Modifiers::CONTROL | Modifiers::META)
                    && matches!(key, Key::Character(character) if character.eq_ignore_ascii_case("k"))
                {
                    event.prevent_default();
                    let next = demo_search.peek().wrapping_add(1);
                    demo_search.set(next);
                }
            },
            "data-theme": if dark { "dark" } else { "light" },
            "data-compact": if compact { "true" } else { "false" },
            a {
                class: "skip",
                href: "#content",
                tabindex: if overlay_open { "-1" } else { "0" },
                onclick: move |event| {
                    event.prevent_default();
                    move_focus.call(());
                },
                "Vai al contenuto"
            }
            header { class: "app-header", "inert": overlay_open.then_some(""),
                div { class: "frame frame-header",
                    Brand {}
                    nav { aria_label: "Dashboard locale", class: "app-nav",
                        button {
                            r#type: "button",
                            aria_pressed: active == Screen::Projects,
                            onclick: move |_| navigate.call(Screen::Projects),
                            Icon { glyph: Glyph::Folder } "Progetti Git"
                        }
                        button {
                            r#type: "button",
                            aria_pressed: active == Screen::Invoice,
                            onclick: move |_| navigate.call(Screen::Invoice),
                            Icon { glyph: Glyph::Boxes } "Fixture"
                        }
                        button {
                            r#type: "button",
                            aria_pressed: active == Screen::Demo,
                            onclick: move |_| navigate.call(Screen::Demo),
                            Icon { glyph: Glyph::Workflow } "Demo"
                        }
                        button {
                            r#type: "button",
                            aria_pressed: active == Screen::Workspace,
                            onclick: move |_| navigate.call(Screen::Workspace),
                            Icon { glyph: Glyph::History } "Workspace"
                        }
                    }
                    div { class: "actions header-controls",
                        if active == Screen::Projects {
                            span { role: "status", class: "connection {status_tone}", "{status_label}" }
                        }
                        button {
                            class: "btn icon-btn",
                            r#type: "button",
                            title: "Vista compatta",
                            aria_label: "Vista compatta",
                            aria_pressed: compact,
                            onclick: move |_| {
                                prefs.write().compact = !compact;
                                saves.send_modify(|pending| {
                                    if !matches!(pending, Some((_, true))) {
                                        *pending = Some((window_preferences(*prefs.peek(), &window), false));
                                    }
                                });
                            },
                            Icon { glyph: Glyph::Rows }
                        }
                        IconButton {
                            glyph: if dark { Glyph::Sun } else { Glyph::Moon },
                            label: theme_label,
                            on_click: move |_| {
                                prefs.write().dark = !dark;
                                theme_saves.send_modify(|pending| {
                                    if !matches!(pending, Some((_, true))) {
                                        *pending = Some((window_preferences(*prefs.peek(), &theme_window), false));
                                    }
                                });
                            },
                        }
                    }
                }
            }
            main {
                id: "content",
                class: if active == Screen::Demo { "demo-main" } else { "frame app-main" },
                tabindex: "-1",
                onmounted: move |event: MountedEvent| content.set(Some(event.data())),
                if close_deferred() {
                    p { class: "notice warning", role: "status",
                        "Attendi l'esito dell'operazione prima di chiudere la finestra."
                    }
                }
                if let Some(message) = notice() {
                    p { class: "notice warning", role: "status", "{message}" }
                }
                        if (active == Screen::Projects || client.read().is_none())
                    && let LocalStatus::Error(message) = &*status.read()
                {
                            div { class: "notice warning between", role: "alert",
                                p { "{message} Rileggi lo stato prima di proseguire." }
                                button {
                                    class: "btn outline", r#type: "button",
                                    onclick: move |_| send.call(Request::global(Command::Refresh)),
                                    "Rileggi lo stato"
                                }
                            }
                        }
                div { hidden: active != Screen::Projects,
                        h1 { class: "sr-only", "Progetti Git · Dashboard locale" }
                        if let Some(data) = snapshot.read().as_ref() {
                            {pending_receipts(data, send, matches!(*status.read(), LocalStatus::Busy) || control_pending())}
                            {projects::render(data, send, healthy, busy, !*control_pending.read() && (healthy || busy))}
                        } else {
                            section { class: "panel loading", aria_busy: busy,
                                p { "{status_label}" }
                            }
                        }
                }
                if fixtures_seen() {
                    div { hidden: active != Screen::Invoice,
                        Fixtures { client, checks_available: snapshot.read().as_ref().is_some_and(|state| state.checks_available), invoice_work, invoice_control, minutes_work, task_work, t3_work, pilot_work }
                    }
                }
                if workspace_seen() {
                    div { hidden: active != Screen::Workspace,
                        workspace::Workspace { client, visible: active == Screen::Workspace }
                    }
                }
                if demo_seen() {
                    div { hidden: active != Screen::Demo, demo::Demo { modal_active: demo_modal, search_request: demo_search } }
                }
            }
        }
    }
}

pub(crate) fn pending_receipts(data: &Snapshot, send: Callback<Request>, busy: bool) -> Element {
    rsx! {
        if !busy {
            for scope in data.pending.iter().copied() {
                div { class: "notice warning between", role: "alert",
                    p { "Conferma mancante per la revisione {scope.version}. Verifica l’esito originale senza ripetere l’azione." }
                    button { r#type: "button", class: "btn outline",
                        onclick: move |_| send.call(Request {command: Command::Refresh, scope:Some(scope), recover:true}),
                        "Recupera conferma"
                    }
                }
            }
        }
    }
}

async fn send_window(
    client: &Client,
    scope: forgecrade_application::CommandScope,
    request: Request,
) -> Result<Snapshot, forgecrade_application::AppError> {
    let mut next = if request.recover {
        client.recover_window(scope).await?
    } else {
        client.execute_window(scope, request.command).await?
    };
    client.acknowledge_window(scope).await?;
    next.pending.retain(|pending| *pending != scope);
    Ok(next)
}

async fn execute(
    request: Request,
    mut service: Signal<Option<Client>>,
    snapshot: Signal<Option<Snapshot>>,
    mut status: Signal<LocalStatus>,
) {
    let existing = service.peek().clone();
    let client = if let Some(existing) = existing {
        existing
    } else {
        match Client::open().await {
            Ok(client) => {
                service.set(Some(client.clone()));
                client
            }
            Err(error) => {
                status.set(LocalStatus::Error(error.to_string()));
                return;
            }
        }
    };
    let result = if let Some(scope) = request.scope {
        send_window(&client, scope, request).await
    } else if let Command::Register(directory) = request.command {
        client.register_or_select(directory).await
    } else {
        client.execute(request.command).await
    };
    match result {
        Ok(next) => {
            reconcile_snapshot(snapshot, next);
            status.set(LocalStatus::Ready);
        }
        Err(error) => {
            if let Ok(next) = client.execute(Command::Refresh).await {
                reconcile_snapshot(snapshot, next);
            }
            status.set(LocalStatus::Error(error.to_string()));
        }
    }
}

// Read after each durable update and preserve the rendered scope if a user operation is pending.
async fn observe(
    mut source: Signal<Option<Client>>,
    snapshot: Signal<Option<Snapshot>>,
    status: Signal<LocalStatus>,
    epoch: Signal<u64>,
) {
    loop {
        let current = source.peek().clone();
        let Some(client) = current else {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            continue;
        };
        let mut events = client.subscribe();
        loop {
            let pending = snapshot
                .peek()
                .as_ref()
                .and_then(|s| s.selected.as_ref())
                .is_some_and(|v| {
                    v.runs.iter().any(|r| {
                        r.status == forgecrade_application::IntakeStatus::Planning
                            && r.planning
                                .as_ref()
                                .is_some_and(|p| p.mode == forgecrade_application::WorkMode::T3)
                    })
                });
            tokio::select! {
                result=events.changed()=>if result.is_err(){break;},
                ()=tokio::time::sleep(std::time::Duration::from_secs(1)),if pending=>{}
            }
            let revision = *epoch.peek();
            if let Ok(updated) = client.execute(Command::Refresh).await
                && snapshot.peek().as_ref().is_some_and(|current| {
                    accepts_refresh(
                        (*epoch.peek(), current.selected.as_ref().map(|view| view.id)),
                        (revision, updated.selected.as_ref().map(|view| view.id)),
                    )
                })
                && !matches!(*status.peek(), LocalStatus::Error(_))
            {
                reconcile_snapshot(snapshot, updated);
            }
        }
        source.set(None);
        return;
    }
}

fn accepts_refresh(
    confirmed: (u64, Option<ProjectId>),
    observed: (u64, Option<ProjectId>),
) -> bool {
    confirmed == observed
}

pub(crate) fn reconcile_snapshot(mut snapshot: Signal<Option<Snapshot>>, next: Snapshot) {
    let latest = snapshot.peek();
    let regressed = latest
        .as_ref()
        .and_then(|state| state.selected.as_ref())
        .zip(next.selected.as_ref())
        .is_some_and(|(current, update)| {
            current.id == update.id && current.version > update.version
        });
    if !regressed && latest.as_ref() != Some(&next) {
        drop(latest);
        snapshot.set(Some(next));
    }
}

async fn persist_preferences(
    mut receiver: tokio::sync::watch::Receiver<Option<(Preferences, bool)>>,
    save: impl Fn(Preferences) -> std::io::Result<()> + Send + Clone + 'static,
    mut failed: impl FnMut(),
) {
    while receiver.changed().await.is_ok() {
        let Some((prefs, closing)) = *receiver.borrow_and_update() else {
            continue;
        };
        let save = save.clone();
        if !matches!(
            tokio::task::spawn_blocking(move || save(prefs)).await,
            Ok(Ok(()))
        ) {
            tracing::warn!("window preferences could not be saved");
            failed();
        }
        if closing {
            break;
        }
    }
}

fn window_preferences(
    mut prefs: Preferences,
    window: &dioxus::desktop::DesktopService,
) -> Preferences {
    if !window.is_maximized() && !window.is_minimized() {
        let size = window.inner_size().to_logical::<f64>(window.scale_factor());
        prefs.width = size.width.clamp(480.0, 7680.0);
        prefs.height = size.height.clamp(360.0, 4320.0);
    }
    prefs
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FixturePage {
    Invoice,
    Task,
    Archive,
    Minutes,
    T3,
    Pilot,
}

#[component]
fn Fixtures(
    checks_available: bool,
    client: Signal<Option<Client>>,
    invoice_work: Signal<bool>,
    invoice_control: Signal<bool>,
    minutes_work: Signal<bool>,
    task_work: Signal<bool>,
    t3_work: Signal<bool>,
    pilot_work: Signal<bool>,
) -> Element {
    let mut current = use_signal(|| FixturePage::Invoice);
    let mut show_task = use_signal(|| false);
    let mut focus_task = use_signal(|| false);
    let mut show_archive = use_signal(|| false);
    let mut show_pilot = use_signal(|| false);
    let mut show_minutes = use_signal(|| false);
    let page = current();
    rsx! {
        nav { class: "fixture-switcher fixture-tabs", aria_label: "Profili sintetici",
            button {
                r#type: "button", aria_pressed: page == FixturePage::Invoice,
                onclick: move |_| current.set(FixturePage::Invoice),
                Icon { glyph: Glyph::Boxes } "Invoice Toy"
            }
            button {
                r#type: "button", aria_pressed: page == FixturePage::Task,
                onclick: move |_| { show_task.set(true); current.set(FixturePage::Task); },
                Icon { glyph: Glyph::File } "Atlas Toy"
            }
            button {
                r#type: "button", aria_pressed: page == FixturePage::Archive,
                onclick: move |_| { show_archive.set(true); current.set(FixturePage::Archive); },
                Icon { glyph: Glyph::History } "Archivio M1"
            }
            button {
                r#type: "button", aria_pressed: page == FixturePage::Minutes,
                onclick: move |_| { show_minutes.set(true); current.set(FixturePage::Minutes); },
                Icon { glyph: Glyph::Clipboard } "Minutes"
            }
            button {
                r#type: "button", aria_pressed: page == FixturePage::T3,
                onclick: move |_| current.set(FixturePage::T3),
                Icon { glyph: Glyph::Terminal } "T3 Code"
            }
            button {
                r#type: "button", aria_pressed: page == FixturePage::Pilot,
                onclick: move |_| { show_pilot.set(true); current.set(FixturePage::Pilot); },
                Icon { glyph: Glyph::Branch } "Pilot"
            }
        }
        div { hidden: page != FixturePage::Invoice, invoice::Invoice { client, open_atlas: move |_| { focus_task.set(true); show_task.set(true); current.set(FixturePage::Task); }, working: invoice_work, control_pending: invoice_control } }
        div { hidden: page != FixturePage::T3, t3::RuntimeCheck { client, working: t3_work } }
        if show_pilot() {
            div { hidden: page != FixturePage::Pilot, pilot::PilotFixture { activity: pilot_work } }
        }
        if show_task() {
            div { hidden: page != FixturePage::Task, task::Task { client, working: task_work,focus_task } }
        }
        if show_archive() {
            div { hidden: page != FixturePage::Archive, archive::Archive { client } }
        }
        if show_minutes() {
            div { hidden: page != FixturePage::Minutes, minutes::Minutes { client, checks_available, working: minutes_work } }
        }
    }
}

#[cfg(test)]
mod desktop_tests {
    use super::*;
    #[tokio::test]
    async fn refresh_read_during_selection_cannot_restore_previous_project() {
        let a = ProjectId::new();
        let b = ProjectId::new();
        let read = tokio::sync::Barrier::new(2);
        let selected = tokio::sync::Barrier::new(2);
        let confirmed = std::cell::Cell::new((1, Some(a)));
        let observer = async {
            let stale = confirmed.get();
            read.wait().await;
            selected.wait().await;
            assert!(!accepts_refresh(confirmed.get(), stale));
            assert!(!accepts_refresh(confirmed.get(), (0, Some(b))));
            assert!(accepts_refresh(confirmed.get(), (1, Some(b))));
        };
        let selection = async {
            read.wait().await;
            confirmed.set((1, Some(b)));
            selected.wait().await;
        };
        tokio::join!(observer, selection);
    }

    #[tokio::test]
    async fn delayed_writer_coalesces_bursts_and_flushes_on_close() {
        let (sender, receiver) = tokio::sync::watch::channel(None);
        let (started, mut writes) = tokio::sync::mpsc::unbounded_channel();
        let writer = async move {
            let save = move |prefs: Preferences| {
                started.send(prefs.width as u32).unwrap();
                std::thread::sleep(std::time::Duration::from_millis(40));
                Ok(())
            };
            persist_preferences(receiver, save, || panic!("unexpected failure")).await;
        };
        let changes = async move {
            let send = |width, closing| {
                sender.send_replace(Some((
                    Preferences {
                        width,
                        ..Preferences::default()
                    },
                    closing,
                )));
            };
            send(800., false);
            assert_eq!(writes.recv().await, Some(800));
            send(900., false);
            send(1000., true);
            assert_eq!(writes.recv().await, Some(1000));
        };
        tokio::join!(writer, changes);
    }
}
