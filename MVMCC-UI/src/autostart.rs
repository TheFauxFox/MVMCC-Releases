//! Start with Windows: a value under the current user's Run key.

#[cfg(windows)]
pub fn set(on: bool) -> Result<(), String> {
    let key = windows_registry::CURRENT_USER
        .create(r"Software\Microsoft\Windows\CurrentVersion\Run")
        .map_err(|err| err.to_string())?;
    if on {
        let exe = std::env::current_exe().map_err(|err| err.to_string())?;
        key.set_string("MVMCC", format!("\"{}\"", exe.display()))
            .map_err(|err| err.to_string())
    } else {
        // Absent already is the goal.
        let _ = key.remove_value("MVMCC");
        Ok(())
    }
}

#[cfg(not(windows))]
pub fn set(_on: bool) -> Result<(), String> {
    Err("starting with the system is only built for Windows".into())
}
