use codex_app_server::AppServerTransport;
use codex_utils_absolute_path::AbsolutePathBuf;
use std::path::Path;
use std::path::PathBuf;
#[cfg(unix)]
use std::time::Duration;

/// Returns the native WSL daemon socket for the split-home layout used by Desktop.
///
/// Desktop keeps `CODEX_HOME` on the Windows mount so it can share configuration with the host,
/// but places SQLite state under the WSL user's `.codex` directory. A CLI-started live thread is
/// owned by the daemon next to that native state, so a second app-server can list the thread but
/// cannot steer it.
pub(crate) fn implicit_wsl_desktop_daemon_socket(
    desktop_proxy_requested: bool,
    transport: &AppServerTransport,
    configured_codex_home: &Path,
    native_sqlite_home: Option<&Path>,
) -> Option<AbsolutePathBuf> {
    if !desktop_proxy_requested
        || !matches!(transport, AppServerTransport::Stdio)
        || !is_windows_mount(configured_codex_home)
    {
        return None;
    }

    let native_sqlite_home = native_sqlite_home?;
    if native_sqlite_home
        .file_name()
        .is_none_or(|name| name != "sqlite")
    {
        return None;
    }
    let native_codex_home = native_sqlite_home.parent()?;
    if native_codex_home
        .file_name()
        .is_none_or(|name| name != ".codex")
        || is_windows_mount(native_codex_home)
    {
        return None;
    }

    codex_app_server::app_server_control_socket_path(native_codex_home).ok()
}

pub(crate) fn candidate_from_environment(
    desktop_proxy_requested: bool,
    transport: &AppServerTransport,
) -> Option<AbsolutePathBuf> {
    if !codex_utils_path::is_wsl() {
        return None;
    }
    let configured_codex_home = codex_core::config::find_codex_home().ok()?;
    let native_sqlite_home = std::env::var_os(codex_state::SQLITE_HOME_ENV).map(PathBuf::from);
    implicit_wsl_desktop_daemon_socket(
        desktop_proxy_requested,
        transport,
        configured_codex_home.as_path(),
        native_sqlite_home.as_deref(),
    )
}

#[cfg(unix)]
pub(crate) async fn socket_has_current_app_server(socket_path: &Path) -> bool {
    matches!(
        tokio::time::timeout(
            Duration::from_secs(3),
            codex_app_server_daemon::probe_app_server_version(socket_path),
        )
        .await,
        Ok(Ok(version)) if version == env!("CARGO_PKG_VERSION")
    )
}

#[cfg(not(unix))]
pub(crate) async fn socket_has_current_app_server(_socket_path: &Path) -> bool {
    false
}

fn is_windows_mount(path: &Path) -> bool {
    path.strip_prefix("/mnt")
        .ok()
        .and_then(|path| path.components().next())
        .is_some_and(|component| {
            let component = component.as_os_str().as_encoded_bytes();
            component.len() == 1 && component[0].is_ascii_alphabetic()
        })
}

#[cfg(all(test, unix))]
#[path = "wsl_desktop_proxy_tests.rs"]
mod tests;
