mod byte_prefix_tree;
#[cfg(unix)]
mod low_level;
// Asciiverse: the Windows console (low_level_windows.rs)
#[cfg(windows)]
#[path = "low_level_windows.rs"]
mod low_level;
mod term_info_cache;
mod ansi_terminal;
mod terminal;
pub use self::terminal::{DrainInput, Terminal};
