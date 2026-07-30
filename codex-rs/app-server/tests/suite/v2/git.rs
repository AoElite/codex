use anyhow::Context;
use anyhow::Result;
use app_test_support::TestAppServer;
use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::GitCloneParams;
use codex_app_server_protocol::GitCloneResponse;
use codex_app_server_protocol::GitStatusParams;
use codex_app_server_protocol::GitStatusResponse;
use codex_app_server_protocol::GitWorkingTreeStatus;
use codex_exec_server::Environment;
use codex_exec_server::ExecOutputStream;
use codex_exec_server::ExecParams;
use codex_exec_server::ProcessId;
use codex_protocol::config_types::ShellEnvironmentPolicyInherit;
use codex_utils_absolute_path::AbsolutePathBuf;
use codex_utils_path_uri::PathUri;
use pretty_assertions::assert_eq;
use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;
use tokio::time::Duration;
use tokio::time::sleep;
use uuid::Uuid;

#[tokio::test]
async fn git_status_reports_branch_origin_and_worktree_counts() -> Result<()> {
    let repository = TempDir::new()?;
    git(repository.path(), ["init", "-b", "main"])?;
    git(
        repository.path(),
        ["config", "user.email", "codex@example.com"],
    )?;
    git(repository.path(), ["config", "user.name", "Codex Test"])?;
    std::fs::write(repository.path().join("both.txt"), "initial\n")?;
    std::fs::write(repository.path().join("staged.txt"), "initial\n")?;
    git(repository.path(), ["add", "."])?;
    git(repository.path(), ["commit", "-m", "initial"])?;
    git(
        repository.path(),
        ["remote", "add", "origin", "git@github.com:openai/codex.git"],
    )?;

    std::fs::write(repository.path().join("both.txt"), "staged\n")?;
    std::fs::write(repository.path().join("staged.txt"), "staged\n")?;
    git(repository.path(), ["add", "both.txt", "staged.txt"])?;
    std::fs::write(repository.path().join("both.txt"), "unstaged\n")?;
    std::fs::write(repository.path().join("untracked.txt"), "new\n")?;

    let codex_home = TempDir::new()?;
    let mut app_server = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .build_initialized()
        .await?;
    let cwd = AbsolutePathBuf::try_from(repository.path().to_path_buf())?;
    let response: GitStatusResponse = app_server
        .request(|request_id| ClientRequest::GitStatus {
            request_id,
            params: GitStatusParams {
                environment_id: None,
                cwd: cwd.into(),
            },
        })
        .await?;

    assert_eq!(
        response,
        GitStatusResponse {
            environment_id: "local".to_string(),
            status: Some(GitWorkingTreeStatus {
                branch: Some("main".to_string()),
                head_sha: response
                    .status
                    .as_ref()
                    .and_then(|status| status.head_sha.clone()),
                upstream: None,
                ahead: 0,
                behind: 0,
                origin_url: Some("git@github.com:openai/codex.git".to_string()),
                staged_file_count: 2,
                unstaged_file_count: 2,
                untracked_file_count: 1,
                conflicted_file_count: 0,
            }),
        }
    );
    Ok(())
}

#[tokio::test]
async fn git_status_returns_null_for_non_repository_and_rejects_unknown_environment() -> Result<()>
{
    let cwd = TempDir::new()?;
    let codex_home = TempDir::new()?;
    let mut app_server = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .build_initialized()
        .await?;
    let cwd = AbsolutePathBuf::try_from(cwd.path().to_path_buf())?;
    let response: GitStatusResponse = app_server
        .request(|request_id| ClientRequest::GitStatus {
            request_id,
            params: GitStatusParams {
                environment_id: None,
                cwd: cwd.clone().into(),
            },
        })
        .await?;
    assert_eq!(
        response,
        GitStatusResponse {
            environment_id: "local".to_string(),
            status: None,
        }
    );

    let error = app_server
        .request_error(|request_id| ClientRequest::GitStatus {
            request_id,
            params: GitStatusParams {
                environment_id: Some("missing-wsl".to_string()),
                cwd: cwd.into(),
            },
        })
        .await?;
    assert_eq!(
        error.error.message,
        "environment `missing-wsl` is not configured"
    );
    Ok(())
}

#[tokio::test]
async fn git_status_runs_in_the_explicit_auto_environment() -> Result<()> {
    let codex_home = TempDir::new()?;
    let mut app_server = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .build_initialized()
        .await?;
    let selection = app_server.auto_env()?.selection().clone();
    let environment = app_server.auto_env()?.environment();
    environment
        .get_filesystem()
        .write_file(
            &selection.cwd.join("tracked.txt")?,
            b"initial\n".to_vec(),
            /*sandbox*/ None,
        )
        .await?;
    exec_git(environment, &selection.cwd, ["init", "-b", "main"]).await?;
    exec_git(environment, &selection.cwd, ["add", "tracked.txt"]).await?;
    exec_git(
        environment,
        &selection.cwd,
        [
            "-c",
            "user.name=Codex Test",
            "-c",
            "user.email=codex@example.com",
            "commit",
            "-m",
            "initial",
        ],
    )
    .await?;
    environment
        .get_filesystem()
        .write_file(
            &selection.cwd.join("tracked.txt")?,
            b"modified\n".to_vec(),
            /*sandbox*/ None,
        )
        .await?;

    let response: GitStatusResponse = app_server
        .request(|request_id| ClientRequest::GitStatus {
            request_id,
            params: GitStatusParams {
                environment_id: Some(selection.environment_id.clone()),
                cwd: selection.cwd.clone().into(),
            },
        })
        .await?;
    assert_eq!(response.environment_id, selection.environment_id);
    assert_eq!(
        response.status.map(|status| (
            status.branch,
            status.staged_file_count,
            status.unstaged_file_count,
        )),
        Some((Some("main".to_string()), 0, 1))
    );
    Ok(())
}

#[tokio::test]
async fn git_status_cache_expires_after_short_responsiveness_window() -> Result<()> {
    let repository = TempDir::new()?;
    git(repository.path(), ["init", "-b", "main"])?;
    git(
        repository.path(),
        ["config", "user.email", "codex@example.com"],
    )?;
    git(repository.path(), ["config", "user.name", "Codex Test"])?;
    std::fs::write(repository.path().join("tracked.txt"), "initial\n")?;
    git(repository.path(), ["add", "."])?;
    git(repository.path(), ["commit", "-m", "initial"])?;
    let cwd = AbsolutePathBuf::try_from(repository.path().to_path_buf())?;

    let codex_home = TempDir::new()?;
    let mut app_server = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .build_initialized()
        .await?;
    let initial: GitStatusResponse = app_server
        .request(|request_id| ClientRequest::GitStatus {
            request_id,
            params: GitStatusParams {
                environment_id: None,
                cwd: cwd.clone().into(),
            },
        })
        .await?;
    assert_eq!(
        initial.status.map(|status| status.unstaged_file_count),
        Some(0)
    );

    std::fs::write(repository.path().join("tracked.txt"), "modified\n")?;
    let cached: GitStatusResponse = app_server
        .request(|request_id| ClientRequest::GitStatus {
            request_id,
            params: GitStatusParams {
                environment_id: None,
                cwd: cwd.clone().into(),
            },
        })
        .await?;
    assert_eq!(
        cached.status.map(|status| status.unstaged_file_count),
        Some(0)
    );

    sleep(Duration::from_millis(550)).await;
    let refreshed: GitStatusResponse = app_server
        .request(|request_id| ClientRequest::GitStatus {
            request_id,
            params: GitStatusParams {
                environment_id: None,
                cwd: cwd.into(),
            },
        })
        .await?;
    assert_eq!(
        refreshed.status.map(|status| status.unstaged_file_count),
        Some(1)
    );
    Ok(())
}

#[tokio::test]
async fn git_clone_derives_destination_and_returns_initial_status() -> Result<()> {
    let source = TempDir::new()?;
    git(source.path(), ["init", "-b", "main"])?;
    git(source.path(), ["config", "user.email", "codex@example.com"])?;
    git(source.path(), ["config", "user.name", "Codex Test"])?;
    std::fs::write(source.path().join("README.md"), "fixture\n")?;
    git(source.path(), ["add", "."])?;
    git(source.path(), ["commit", "-m", "initial"])?;

    let fixture_parent = TempDir::new()?;
    let bare_repository = fixture_parent.path().join("fixture.git");
    git(
        fixture_parent.path(),
        [
            "clone",
            "--bare",
            source.path().to_str().context("source path is not UTF-8")?,
            bare_repository
                .to_str()
                .context("bare repository path is not UTF-8")?,
        ],
    )?;
    let git_config = fixture_parent.path().join("gitconfig");
    std::fs::write(
        &git_config,
        format!(
            concat!(
                "[url \"file://{}\"]\n",
                "\tinsteadOf = https://example.invalid/fixture.git\n",
                "[url \"file://{}/missing.git\"]\n",
                "\tinsteadOf = https://example.invalid/missing.git\n"
            ),
            bare_repository.display(),
            fixture_parent.path().display(),
        ),
    )?;

    let destination_parent = TempDir::new()?;
    let codex_home = TempDir::new()?;
    let git_config_string = git_config.to_string_lossy().into_owned();
    let mut app_server = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .with_env_overrides(&[("GIT_CONFIG_GLOBAL", Some(&git_config_string))])
        .build_initialized()
        .await?;
    let destination_parent = AbsolutePathBuf::try_from(destination_parent.path().to_path_buf())?;
    let response: GitCloneResponse = app_server
        .request(|request_id| ClientRequest::GitClone {
            request_id,
            params: GitCloneParams {
                environment_id: None,
                source: "https://example.invalid/fixture.git".to_string(),
                destination_parent: destination_parent.clone().into(),
            },
        })
        .await?;

    assert_eq!(response.environment_id, "local");
    assert_eq!(
        response.project_path.as_str().to_string(),
        destination_parent
            .join("fixture")
            .to_string_lossy()
            .into_owned()
    );
    assert_eq!(
        response.status,
        GitWorkingTreeStatus {
            branch: Some("main".to_string()),
            head_sha: response.status.head_sha.clone(),
            upstream: Some("origin/main".to_string()),
            ahead: 0,
            behind: 0,
            origin_url: Some(format!("file://{}", bare_repository.display())),
            staged_file_count: 0,
            unstaged_file_count: 0,
            untracked_file_count: 0,
            conflicted_file_count: 0,
        }
    );

    let error = app_server
        .request_error(|request_id| ClientRequest::GitClone {
            request_id,
            params: GitCloneParams {
                environment_id: None,
                source: "https://example.invalid/fixture.git".to_string(),
                destination_parent: destination_parent.clone().into(),
            },
        })
        .await?;
    assert_eq!(
        error.error.message,
        format!(
            "clone destination already exists: {}",
            response.project_path.as_str()
        )
    );

    let error = app_server
        .request_error(|request_id| ClientRequest::GitClone {
            request_id,
            params: GitCloneParams {
                environment_id: None,
                source: "https://example.invalid/missing.git".to_string(),
                destination_parent: destination_parent.clone().into(),
            },
        })
        .await?;
    assert!(
        error.error.message.starts_with("git clone failed"),
        "unexpected clone error: {}",
        error.error.message
    );
    assert!(
        !destination_parent.join("missing").exists(),
        "failed clone destination should be removed"
    );
    Ok(())
}

fn git<const N: usize>(cwd: &Path, args: [&str; N]) -> Result<()> {
    let output = Command::new("git").args(args).current_dir(cwd).output()?;
    anyhow::ensure!(
        output.status.success(),
        "git command failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

async fn exec_git<const N: usize>(
    environment: &Environment,
    cwd: &PathUri,
    args: [&str; N],
) -> Result<()> {
    let mut argv = vec!["git".to_string()];
    argv.extend(args.into_iter().map(str::to_string));
    let started = environment
        .get_exec_backend()
        .start(ExecParams {
            process_id: ProcessId::new(format!("git-test-{}", Uuid::now_v7())),
            argv,
            cwd: cwd.clone(),
            env_policy: Some(codex_exec_server::ExecEnvPolicy {
                inherit: ShellEnvironmentPolicyInherit::All,
                ignore_default_excludes: false,
                exclude: Vec::new(),
                r#set: HashMap::new(),
                include_only: Vec::new(),
            }),
            env: HashMap::new(),
            tty: false,
            pipe_stdin: false,
            arg0: None,
            sandbox: None,
            enforce_managed_network: false,
            managed_network: None,
            network_proxy: None,
        })
        .await?;
    let mut after_seq = None;
    let mut stderr = Vec::new();
    loop {
        let response = started
            .process
            .read(after_seq, Some(64 * 1024), Some(1000))
            .await?;
        for chunk in response.chunks {
            if chunk.stream == ExecOutputStream::Stderr {
                stderr.extend_from_slice(&chunk.chunk.0);
            }
        }
        if response.closed {
            anyhow::ensure!(
                response.exit_code == Some(0),
                "git fixture command failed: {}",
                String::from_utf8_lossy(&stderr)
            );
            return Ok(());
        }
        after_seq = response.next_seq.checked_sub(1).or(after_seq);
    }
}
