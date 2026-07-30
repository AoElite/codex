use super::normalize_clone_source;
use super::parse_git_status;
use codex_app_server_protocol::GitWorkingTreeStatus;
use pretty_assertions::assert_eq;

#[test]
fn porcelain_v2_parser_counts_each_worktree_category() {
    let output = concat!(
        "# branch.oid 0123456789abcdef\0",
        "# branch.head feature/ui\0",
        "# branch.upstream origin/feature/ui\0",
        "# branch.ab +2 -1\0",
        "1 M. N... 100644 100644 100644 aaaaaaa bbbbbbb staged.txt\0",
        "1 .M N... 100644 100644 100644 aaaaaaa bbbbbbb unstaged.txt\0",
        "1 MM N... 100644 100644 100644 aaaaaaa bbbbbbb both.txt\0",
        "? untracked.txt\0",
        "u UU N... 100644 100644 100644 100644 aaaaaaa bbbbbbb ccccccc conflicted.txt\0",
    );

    assert_eq!(
        parse_git_status(
            output.as_bytes(),
            Some("git@github.com:openai/codex.git".to_string()),
        ),
        GitWorkingTreeStatus {
            branch: Some("feature/ui".to_string()),
            head_sha: Some("0123456789abcdef".to_string()),
            upstream: Some("origin/feature/ui".to_string()),
            ahead: 2,
            behind: 1,
            origin_url: Some("git@github.com:openai/codex.git".to_string()),
            staged_file_count: 2,
            unstaged_file_count: 4,
            untracked_file_count: 1,
            conflicted_file_count: 1,
        },
    );
}

#[test]
fn porcelain_v2_parser_handles_detached_and_initial_heads() {
    let detached = concat!(
        "# branch.oid 0123456789abcdef\0",
        "# branch.head (detached)\0",
    );
    assert_eq!(
        parse_git_status(detached.as_bytes(), None),
        GitWorkingTreeStatus {
            branch: None,
            head_sha: Some("0123456789abcdef".to_string()),
            upstream: None,
            ahead: 0,
            behind: 0,
            origin_url: None,
            staged_file_count: 0,
            unstaged_file_count: 0,
            untracked_file_count: 0,
            conflicted_file_count: 0,
        },
    );

    let initial = concat!("# branch.oid (initial)\0", "# branch.head main\0");
    assert_eq!(
        parse_git_status(initial.as_bytes(), None),
        GitWorkingTreeStatus {
            branch: Some("main".to_string()),
            head_sha: None,
            upstream: None,
            ahead: 0,
            behind: 0,
            origin_url: None,
            staged_file_count: 0,
            unstaged_file_count: 0,
            untracked_file_count: 0,
            conflicted_file_count: 0,
        },
    );
}

#[test]
fn clone_source_normalization_accepts_supported_remote_forms() {
    for (source, expected_url, expected_directory) in [
        (
            "openai/codex",
            "https://github.com/openai/codex.git",
            "codex",
        ),
        (
            "openai/codex.git",
            "https://github.com/openai/codex.git",
            "codex",
        ),
        (
            "https://github.com/openai/codex.git",
            "https://github.com/openai/codex.git",
            "codex",
        ),
        (
            "ssh://git@github.com/openai/codex.git",
            "ssh://git@github.com/openai/codex.git",
            "codex",
        ),
        (
            "git@github.com:openai/codex.git",
            "git@github.com:openai/codex.git",
            "codex",
        ),
    ] {
        let normalized = normalize_clone_source(source).expect("source should be accepted");
        assert_eq!(normalized.url, expected_url);
        assert_eq!(normalized.directory_name, expected_directory);
    }
}

#[test]
fn clone_source_normalization_rejects_unsafe_sources() {
    for source in [
        "",
        "-uploader/repo",
        "file:///tmp/repo.git",
        "https://token@github.com/openai/codex.git",
        "owner/..",
        "/tmp/repo",
    ] {
        assert!(
            normalize_clone_source(source).is_err(),
            "{source:?} should be rejected",
        );
    }
}
