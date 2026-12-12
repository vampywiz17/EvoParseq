#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    let output = std::env::args_os()
        .nth(1)
        .map(std::path::PathBuf::from)
        .ok_or_else(|| {
            anyhow::anyhow!("Pass an empty output directory for isolated screenshots")
        })?;
    evoparseq_client::gui::preview::run(&output)
}
#[cfg(not(windows))]
fn main() {
    eprintln!("The isolated desktop preview currently requires Windows.");
}
