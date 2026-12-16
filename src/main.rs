//! Warp Flow — the desktop app over the flow engine.
// no console window behind the packaged Windows exe; debug builds keep it for logs
#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

use warp_flow::{app, instance, logging};

fn main() {
    // The support contract, before logging or a window: `--version` answers with
    // the same line the About screen copies. A sibling's About list is filled by
    // asking every installed family member this way and killing it at the
    // deadline, so an app that boots its window instead of answering makes the
    // flash the probe was designed to avoid.
    if std::env::args_os()
        .skip(1)
        .any(|arg| arg == "--version" || arg == "-V")
    {
        let build = warpui_kit_core::build_info!();
        println!(
            "{}",
            build.version_line(warpui_kit_core::about::app(
                warpui_kit_core::about::AppId::Flow
            ))
        );
        return;
    }
    // One window per user. A second launch would publish over the running
    // instance's door endpoint and the two would disagree about the records
    // they drive. The kernel releases this lock when the process ends.
    //
    // A lock error must not be survivable. The lock has two answers — "mine"
    // and "someone else's" — and a filesystem error is the failure to know
    // which; booting anyway turns it into a third, two windows behind one door
    // writing two sets of records into the same issue folders, with no window
    // of the running instance on screen to explain the split. A transient
    // error costs one launch, so it exits like "already running" does, with
    // the error named so the cause is visible.
    let _instance = match instance::InstanceLock::acquire() {
        Ok(Some(lock)) => Some(lock),
        Ok(None) => {
            eprintln!("warp-flow is already running; leaving its window alone.");
            return;
        }
        Err(error) => {
            eprintln!(
                "warp-flow could not take its instance lock, so it cannot tell whether its \
                 window is already running; not starting: {error}"
            );
            return;
        }
    };
    // The logging guard stays alive for the process lifetime.
    let _log_guard = logging::initialize();
    let launch = app::parse_launch(std::env::args_os().skip(1));
    app::run(launch);
}
