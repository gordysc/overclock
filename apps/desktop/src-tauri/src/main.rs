//! Native shell for the Overclock workbench.

// Windows opens a console window beside a GUI application unless the `windows` subsystem is set.
// `cfg_attr` sets it in release builds only, so debug builds keep the console for log output.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

/// Opens the main window and runs the event loop until the application exits.
///
/// # Panics
///
/// Panics when Tauri cannot start, for example when it cannot create the webview.
fn main() {
    tauri::Builder::default()
        // `generate_context!` is a macro. It embeds tauri.conf.json, the icons and the built
        // frontend into the executable at compile time.
        .run(tauri::generate_context!())
        // `run` returns a `Result`. The application cannot work without a window, so stop here.
        .expect("the desktop shell should start");
}
