//! Optional diagnostic log for display selection and the 3D view transport.
//! Writes only when `130R_DEBUG_LOG` names a file; otherwise every call is a
//! single environment lookup. Used while measuring real terminals.

use std::io::Write as _;

pub fn log(message: &str) {
    let Some(path) = std::env::var_os("130R_DEBUG_LOG") else {
        return;
    };
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{message}");
    }
}
