/// A temporary directory that may hold daemon state. Windows accepts daemon state only inside the
/// user profile, and `TEMP` can point elsewhere.
pub fn runtime_dir() -> std::io::Result<tempfile::TempDir> {
    #[cfg(windows)]
    {
        let local = std::env::var_os("LOCALAPPDATA").unwrap_or_default();
        tempfile::tempdir_in(std::path::Path::new(&local).join("Temp"))
    }
    #[cfg(not(windows))]
    {
        tempfile::tempdir()
    }
}
