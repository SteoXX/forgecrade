//! Keep the Dioxus 0.6 link-opening API on the maintained browser implementation.
//! Desktop application commands never use this path.
#![forbid(unsafe_code)]

/// Use the host browser only for the public ForgeCrade project page.
pub fn open(url: &str) -> std::io::Result<()> {
    if url != "https://github.com/SteoXX/forgecrade" {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    webbrowser_current::open(url)
}
