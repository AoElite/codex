use super::daemon_version_is_compatible;
use super::implicit_wsl_desktop_daemon_socket;
use codex_app_server::AppServerTransport;
use codex_utils_absolute_path::AbsolutePathBuf;
use pretty_assertions::assert_eq;
use std::path::Path;

#[test]
fn desktop_wsl_stdio_selects_the_native_daemon() {
    let native_user_home = Path::new("/home/alice");
    let native_sqlite_home = native_user_home.join(".codex/sqlite");
    let expected =
        codex_app_server::app_server_control_socket_path(native_user_home.join(".codex").as_path())
            .expect("native daemon socket");

    assert_eq!(
        implicit_wsl_desktop_daemon_socket(
            &AppServerTransport::Stdio,
            Path::new("/mnt/c/Users/Alice/.codex"),
            Some(native_sqlite_home.as_path()),
        ),
        Some(expected),
    );
}

#[test]
fn daemon_reuse_requires_the_current_app_server_version() {
    assert!(daemon_version_is_compatible(env!("CARGO_PKG_VERSION")));
    assert!(!daemon_version_is_compatible("0.0.0-stale"));
}

#[test]
fn implicit_proxy_requires_default_stdio_with_a_split_wsl_home() {
    let native_user_home = Path::new("/home/alice");
    let native_sqlite_home = native_user_home.join(".codex/sqlite");
    let configured_codex_home = Path::new("/mnt/c/Users/Alice/.codex");
    let unix_socket = AppServerTransport::UnixSocket {
        socket_path: AbsolutePathBuf::from_absolute_path("/tmp/codex.sock")
            .expect("absolute socket path"),
    };

    assert_eq!(
        implicit_wsl_desktop_daemon_socket(
            &unix_socket,
            configured_codex_home,
            Some(native_sqlite_home.as_path()),
        ),
        None,
    );
    assert_eq!(
        implicit_wsl_desktop_daemon_socket(
            &AppServerTransport::Stdio,
            Path::new("/home/alice/.codex"),
            Some(native_sqlite_home.as_path()),
        ),
        None,
    );
}
