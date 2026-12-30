//! What differs per operating system in protecting daemon state (FR-14). Both modules provide
//! `fill_random`, `check_state_location`, `verify_private_dir`, `verify_private_file` and
//! `default_socket_path`.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub(crate) use unix::*;
#[cfg(windows)]
pub use windows::write_new_token_file;
#[cfg(windows)]
pub(crate) use windows::*;
