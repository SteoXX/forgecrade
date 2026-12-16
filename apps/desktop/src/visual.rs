//! Shared visual components for the desktop surfaces.

use dioxus::desktop::{AssetRequest, RequestAsyncResponder, wry::http};
use dioxus::prelude::*;

pub(crate) const CSS: &str = include_str!("../assets/desktop.css");
const MARK: &[u8] = include_bytes!("../assets/mark.svg");
const GEIST: &[u8] = include_bytes!("../assets/geist.woff2");
const PLEX: &[u8] = include_bytes!("../assets/ibm-plex-mono.woff2");
const PLEX_EXT: &[u8] = include_bytes!("../assets/ibm-plex-mono-ext.woff2");

/// Capture focus during render, before the old controls dispatch focusout.
pub(crate) fn gate_notice(mut focused: Signal<bool>, message: &'static str) -> Element {
    let transfer = *focused.peek();
    rsx! {
        p { class: "warning", role: "status", tabindex: "-1",
            onmounted: move |event| async move {
                focused.set(false);
                if transfer {
                    let _ = event.data().set_focus(true).await;
                }
            },
            "{message}"
        }
    }
}

pub(crate) fn serve_asset(request: AssetRequest, responder: RequestAsyncResponder) {
    let (content_type, bytes, status): (&str, &[u8], _) =
        match (request.method(), request.uri().path()) {
            (&http::Method::GET, "/branding/mark.svg") => {
                ("image/svg+xml", MARK, http::StatusCode::OK)
            }
            (&http::Method::GET, "/branding/geist.woff2") => {
                ("font/woff2", GEIST, http::StatusCode::OK)
            }
            (&http::Method::GET, "/branding/ibm-plex-mono.woff2") => {
                ("font/woff2", PLEX, http::StatusCode::OK)
            }
            (&http::Method::GET, "/branding/ibm-plex-mono-ext.woff2") => {
                ("font/woff2", PLEX_EXT, http::StatusCode::OK)
            }
            _ => ("text/plain", b"", http::StatusCode::NOT_FOUND),
        };
    let mut response = http::Response::new(bytes);
    *response.status_mut() = status;
    response.headers_mut().insert(
        http::header::CONTENT_TYPE,
        http::HeaderValue::from_static(content_type),
    );
    response.headers_mut().insert(
        http::header::HeaderName::from_static("x-content-type-options"),
        http::HeaderValue::from_static("nosniff"),
    );
    responder.respond(response);
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Glyph {
    Activity,
    Alert,
    Arrow,
    Box,
    Boxes,
    Branch,
    Check,
    Chevron,
    Clipboard,
    Code,
    Copy,
    File,
    Folder,
    History,
    Inbox,
    Menu,
    Moon,
    Plus,
    Refresh,
    Rows,
    Search,
    Shield,
    Sun,
    Terminal,
    Workflow,
}

#[component]
pub(crate) fn Icon(glyph: Glyph) -> Element {
    // Line artwork follows Lucide's 24 px grid. See assets/licenses/lucide.txt.
    let path = match glyph {
        Glyph::Activity => "M2 12h4l3-9 5 18 3-9h5",
        Glyph::Alert => {
            "M12 9v4m0 4h.01M10.3 3.9 2.2 18a2 2 0 0 0 1.7 3h16.2a2 2 0 0 0 1.7-3L13.7 3.9a2 2 0 0 0-3.4 0Z"
        }
        Glyph::Arrow => "M5 12h14m-7-7 7 7-7 7",
        Glyph::Box => "M21 7.5 12 3 3 7.5v9l9 4.5 9-4.5zm-18 0 9 4.5 9-4.5M12 12v9",
        Glyph::Boxes => {
            "m12 2 5 3v6l-5 3-5-3V5Zm-5 9L2 14v6l5 3 5-3v-6m5-3 5 3v6l-5 3-5-3M7 5l5 3 5-3m-5 3v6M2 14l5 3 5-3m-5 3v6m5-9 5 3 5-3m-5 3v6"
        }
        Glyph::Branch => {
            "M6 3a3 3 0 1 0 0 6 3 3 0 0 0 0-6Zm0 12a3 3 0 1 0 0 6 3 3 0 0 0 0-6ZM18 3a3 3 0 1 0 0 6 3 3 0 0 0 0-6ZM6 9v6m12-6c0 3-2 4-5 4H6"
        }
        Glyph::Check => "m5 12 4 4L19 6",
        Glyph::Chevron => "m9 18 6-6-6-6",
        Glyph::Clipboard => {
            "M9 5H6a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7a2 2 0 0 0-2-2h-3M9 3h6v5H9zm0 9h6m-6 4h6"
        }
        Glyph::Code => "m8 6-6 6 6 6m8-12 6 6-6 6m-2-15-4 18",
        Glyph::Copy => "M9 9h12v12H9zm6-4V3H3v12h2",
        Glyph::File => "M5 3h9l5 5v13H5zm9 0v5h5m-10 5h6m-6 4h6",
        Glyph::Folder => "M3 19V5h6l2 3h10v11zm5-5h7m-2-2 2 2-2 2",
        Glyph::History => "M3 12a9 9 0 1 1 3 7m-3-7V5m0 7h7m2-5v5l3 2",
        Glyph::Inbox => "M3 13 6 5h12l3 8v6H3zm0 0h5l2 3h4l2-3h5",
        Glyph::Menu => "M4 6h16M4 12h16M4 18h16",
        Glyph::Moon => "M20.9 13A9 9 0 1 1 11 3.1a7 7 0 0 0 9.9 9.9Z",
        Glyph::Plus => "M12 5v14M5 12h14",
        Glyph::Refresh => "M20 7a9 9 0 0 0-15-1l-2 3m0-5v5h5m-4 8a9 9 0 0 0 15 1l2-3m0 5v-5h-5",
        Glyph::Rows => "M4 4h16v16H4zm0 5h16M4 15h16",
        Glyph::Search => "M11 4a7 7 0 1 0 0 14 7 7 0 0 0 0-14Zm5 12 4 4",
        Glyph::Shield => "m12 22 2-1c4-2 6-5 6-9V6l-8-4-8 4v6c0 4 2 7 6 9l2 1Zm-4-10 3 3 5-5",
        Glyph::Sun => {
            "M12 8a4 4 0 1 0 0 8 4 4 0 0 0 0-8Zm0-6v2m0 16v2M2 12h2m16 0h2M4.9 4.9l1.4 1.4m11.4 11.4 1.4 1.4M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4"
        }
        Glyph::Terminal => "m4 6 6 6-6 6m8 0h8",
        Glyph::Workflow => "M3 3h6v6H3zm12 12h6v6h-6zM6 9v5a4 4 0 0 0 4 4h5M9 6h5a4 4 0 0 1 4 4v5",
    };
    rsx! {
        svg {
            class: "icon",
            view_box: "0 0 24 24",
            fill: "none",
            stroke: "currentColor",
            stroke_width: "1.75",
            stroke_linecap: "round",
            stroke_linejoin: "round",
            "aria-hidden": "true",
            path { d: path }
        }
    }
}

#[component]
pub(crate) fn Brand() -> Element {
    rsx! {
        div { class: "brand",
            img { src: "/branding/mark.svg", alt: "", width: "32", height: "32" }
            "Forgecrade"
        }
    }
}

#[component]
pub(crate) fn Badge(label: String, #[props(default = "muted")] tone: &'static str) -> Element {
    rsx! { span { class: "state {tone}", "{label}" } }
}

#[component]
pub(crate) fn IconButton(
    glyph: Glyph,
    label: String,
    on_click: EventHandler<MouseEvent>,
    #[props(default)] disabled: bool,
) -> Element {
    rsx! {
        button {
            class: "btn icon-btn",
            r#type: "button",
            title: "{label}",
            aria_label: "{label}",
            disabled,
            onclick: on_click,
            Icon { glyph }
        }
    }
}

#[component]
pub(crate) fn RestoreDisclosure(
    label: &'static str,
    panel_id: &'static str,
    children: Element,
) -> Element {
    let mut expanded = use_signal(|| false);
    rsx! {
        div { class: "restore-disclosure",
            button {
                class: "restore-toggle",
                r#type: "button",
                aria_expanded: expanded(),
                aria_controls: panel_id,
                onclick: move |_| expanded.toggle(),
                "{label}"
            }
            div { id: panel_id, hidden: !expanded(), {children} }
        }
    }
}

#[component]
pub(crate) fn EmptyPanel(title: &'static str, text: &'static str, glyph: Glyph) -> Element {
    rsx! {
        section { class: "panel blank",
            Icon { glyph }
            h2 { "{title}" }
            p { "{text}" }
        }
    }
}

/// Holds the native clipboard on its worker thread for the lifetime of the window.
#[derive(Clone)]
pub(crate) struct Clipboard(tokio::sync::mpsc::Sender<ClipboardRequest>);

struct ClipboardRequest {
    text: String,
    done: tokio::sync::oneshot::Sender<bool>,
}

impl Clipboard {
    pub(crate) fn spawn() -> Self {
        let (sender, mut receiver) = tokio::sync::mpsc::channel::<ClipboardRequest>(4);
        tokio::task::spawn_blocking(move || {
            let mut clipboard = None;
            while let Some(request) = receiver.blocking_recv() {
                if clipboard.is_none() {
                    clipboard = arboard::Clipboard::new().ok();
                }
                let success = clipboard
                    .as_mut()
                    .is_some_and(|current| current.set_text(request.text).is_ok());
                let _ = request.done.send(success);
            }
        });
        Self(sender)
    }

    pub(crate) async fn put(&self, text: String) -> bool {
        let (done, completion) = tokio::sync::oneshot::channel();
        if self.0.send(ClipboardRequest { text, done }).await.is_err() {
            return false;
        }
        completion.await.unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_remain_embedded_and_accessible() {
        let mut dom = VirtualDom::new(Brand);
        dom.rebuild_in_place();
        let markup = dioxus_ssr::render(&dom);
        assert!(markup.contains("/branding/mark.svg"));
        assert!(markup.contains("Forgecrade"));
        assert!(MARK.starts_with(b"<svg"));
        assert!(GEIST.starts_with(b"wOF2"));
        assert!(PLEX.starts_with(b"wOF2"));
    }
}
