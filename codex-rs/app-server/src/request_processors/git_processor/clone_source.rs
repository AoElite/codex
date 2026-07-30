#[derive(Debug, PartialEq, Eq)]
pub(super) struct NormalizedCloneSource {
    pub(super) url: String,
    pub(super) directory_name: String,
}

pub(super) fn normalize_clone_source(source: &str) -> Result<NormalizedCloneSource, String> {
    let source = source.trim();
    if source.is_empty() || source.starts_with('-') {
        return Err("Git source must not be empty or option-like".to_string());
    }

    if is_github_shorthand(source) {
        let directory_name = repository_directory_name(source)?;
        return Ok(NormalizedCloneSource {
            url: if source.ends_with(".git") {
                format!("https://github.com/{source}")
            } else {
                format!("https://github.com/{source}.git")
            },
            directory_name,
        });
    }

    if let Ok(url) = url::Url::parse(source) {
        match url.scheme() {
            "https" => {
                if !url.username().is_empty() || url.password().is_some() {
                    return Err("HTTPS Git URLs must not contain credentials".to_string());
                }
            }
            "ssh" => {}
            _ => return Err("Git source must use HTTPS or SSH".to_string()),
        }
        let directory_name = repository_directory_name(url.path())?;
        return Ok(NormalizedCloneSource {
            url: source.to_string(),
            directory_name,
        });
    }

    let Some((host, path)) = source.split_once(':') else {
        return Err("Git source must be a GitHub shorthand, HTTPS URL, or SSH URL".to_string());
    };
    if !host.contains('@') || host.contains('/') || path.starts_with('/') {
        return Err("Git source must be a GitHub shorthand, HTTPS URL, or SSH URL".to_string());
    }
    let directory_name = repository_directory_name(path)?;
    Ok(NormalizedCloneSource {
        url: source.to_string(),
        directory_name,
    })
}

fn is_github_shorthand(source: &str) -> bool {
    let mut components = source.split('/');
    matches!(
        (components.next(), components.next(), components.next()),
        (Some(owner), Some(repository), None)
            if valid_repository_component(owner) && valid_repository_component(repository)
    )
}

fn repository_directory_name(path: &str) -> Result<String, String> {
    let final_component = path
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default();
    let name = final_component
        .strip_suffix(".git")
        .unwrap_or(final_component);
    if !valid_repository_component(name) {
        return Err("Git source has an unsafe repository name".to_string());
    }
    Ok(name.to_string())
}

fn valid_repository_component(component: &str) -> bool {
    !component.is_empty()
        && component != "."
        && component != ".."
        && !component.starts_with('-')
        && component
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}
