//! Unpackaged networkless quota fixture.
mod common;
fn main() -> std::process::ExitCode {
    common::run(forgecrade_t3::StopCode::Quota)
}
