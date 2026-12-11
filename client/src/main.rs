#![cfg_attr(windows, windows_subsystem = "windows")]
fn main() {
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!(
            "EvoParseq {} / EvoParseq protocol",
            env!("CARGO_PKG_VERSION")
        );
        return;
    }
    #[cfg(windows)]
    if let Err(error) = evoparseq_client::gui::run() {
        evoparseq_client::gui::show_error(&error.to_string());
    }
    #[cfg(not(windows))]
    eprintln!("This desktop build currently requires Windows.");
}
