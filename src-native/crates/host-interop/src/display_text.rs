// Shared desktop display labels; no protocol or platform runtime.
pub const MIRROR_LABEL: &str = "Mirror display";
pub const MIRROR_CHOICES: &[&str] = &["Off", "On"];
pub const MIRROR_HELP: &str =
    "Request virtual displays on the host.\nMay replace host displays. Next connection.";
pub const DISPLAY_COUNT_LABEL: &str = "Virtual display count";
pub const DISPLAY_COUNT_HELP: &str =
    "Number of displays to request at startup.\nThe host decides which displays to create.";
pub const RESOLUTION_LABEL: &str = "Virtual display resolution";
pub const RESOLUTION_HELP: &str =
    "Requested host desktop size.\nThe host selects the actual mode. Next connection.";
