//! Install-relative paths for release builds.

use std::env;
use std::path::PathBuf;

/// Directory containing `tokito-native.exe` (or the dev `target/...` binary).
pub fn exe_dir() -> PathBuf {
    env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."))
}
