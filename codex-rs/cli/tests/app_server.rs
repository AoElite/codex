use std::path::Path;
#[cfg(unix)]
use std::process::Stdio;
#[cfg(unix)]
use std::time::Duration;

#[cfg(unix)]
use anyhow::Context;
use anyhow::Result;
use app_test_support::app_server_json_shutdown_event;
use predicates::str::contains;
use pretty_assertions::assert_eq;
use serde_json::json;
use tempfile::TempDir;
#[cfg(unix)]
use tokio::io::AsyncBufReadExt;
#[cfg(unix)]
use tokio::io::AsyncReadExt;
#[cfg(unix)]
use tokio::io::AsyncWriteExt;
#[cfg(unix)]
use tokio::io::BufReader;
#[cfg(unix)]
use tokio::process::Command;
#[cfg(unix)]
use tokio::time::timeout;

fn codex_command(codex_home: &Path) -> Result<assert_cmd::Command> {
    let mut cmd = assert_cmd::Command::new(codex_utils_cargo_bin::cargo_bin("codex")?);
    cmd.env("CODEX_HOME", codex_home);
    Ok(cmd)
}

#[test]
fn strict_config_rejects_unknown_config_fields_for_app_server() -> Result<()> {
    let codex_home = TempDir::new()?;
    std::fs::write(
        codex_home.path().join("config.toml"),
        r#"
foo = "bar"
"#,
    )?;

    let mut cmd = codex_command(codex_home.path())?;
    cmd.args(["app-server", "--strict-config", "--listen", "off"])
        .assert()
        .failure()
        .stderr(contains("unknown configuration field"));

    Ok(())
}

#[test]
fn app_server_emits_json_info_events() -> Result<()> {
    let codex_home = TempDir::new()?;
    let event = app_server_json_shutdown_event("codex", &["app-server"], codex_home.path())?;

    assert_eq!(
        event,
        json!({
            "level": "INFO",
            "fields": {
                "message": "processor task exited",
                "exit_reason": "stdio_connection_closed",
                "remaining_connection_count": 0,
                "shutdown_forced": false,
            },
            "target": "codex_app_server",
        })
    );

    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn app_server_proxy_forwards_initialize_to_daemon() -> Result<()> {
    let temp_dir = TempDir::new()?;
    let native_codex_home = temp_dir.path().join(".codex");
    let native_sqlite_home = native_codex_home.join("sqlite");
    std::fs::create_dir_all(&native_sqlite_home)?;
    let socket_path =
        codex_app_server::app_server_control_socket_path(native_codex_home.as_path())?;
    let codex_bin = codex_utils_cargo_bin::cargo_bin("codex")?;
    let listen_arg = format!("unix://{}", socket_path.display());

    let mut daemon = Command::new(&codex_bin)
        .env("CODEX_HOME", &native_codex_home)
        .env("CODEX_SQLITE_HOME", &native_sqlite_home)
        .env_remove("CODEX_INTERNAL_ORIGINATOR_OVERRIDE")
        .args(["app-server", "--listen", &listen_arg])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .context("spawn daemon app-server")?;

    timeout(Duration::from_secs(10), async {
        loop {
            if codex_app_server_daemon::probe_app_server_version(socket_path.as_path())
                .await
                .is_ok()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .context("daemon app-server did not become ready")?;

    let mut proxy = Command::new(&codex_bin)
        .env("CODEX_HOME", &native_codex_home)
        .env("CODEX_SQLITE_HOME", &native_sqlite_home)
        .env_remove("CODEX_INTERNAL_ORIGINATOR_OVERRIDE")
        .args([
            "app-server",
            "proxy",
            "--sock",
            socket_path.as_path().to_string_lossy().as_ref(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("spawn app-server proxy")?;
    let mut proxy_stdin = proxy.stdin.take().context("proxy stdin")?;
    let proxy_stdout = proxy.stdout.take().context("proxy stdout")?;
    let mut proxy_stderr = proxy.stderr.take().context("proxy stderr")?;
    proxy_stdin
        .write_all(
            serde_json::to_string(&json!({
                "id": 1,
                "method": "initialize",
                "params": {
                    "clientInfo": {
                        "name": "wsl-desktop-proxy-test",
                        "title": "WSL Desktop proxy test",
                        "version": "0.0.0"
                    }
                }
            }))?
            .as_bytes(),
        )
        .await?;
    proxy_stdin.write_all(b"\n").await?;
    proxy_stdin.flush().await?;

    let mut response_line = String::new();
    let bytes_read = timeout(
        Duration::from_secs(10),
        BufReader::new(proxy_stdout).read_line(&mut response_line),
    )
    .await
    .context("proxy did not forward initialize response")??;
    if bytes_read == 0 {
        let mut stderr = String::new();
        proxy_stderr.read_to_string(&mut stderr).await?;
        anyhow::bail!("proxy exited before forwarding initialize: {stderr}");
    }
    let response: serde_json::Value =
        serde_json::from_str(&response_line).context("parse initialize response")?;
    assert_eq!(response["id"], 1);
    assert!(
        response["result"]["userAgent"]
            .as_str()
            .is_some_and(|user_agent| user_agent.contains(env!("CARGO_PKG_VERSION"))),
        "initialize response must come from the compatible daemon app-server"
    );

    drop(proxy_stdin);
    let _ = proxy.start_kill();
    let _ = proxy.wait().await;
    let _ = daemon.start_kill();
    let _ = daemon.wait().await;
    Ok(())
}
