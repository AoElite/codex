use codex_exec_server::ExecutorFileSystem;
use codex_protocol::user_input::UserInput;
use codex_utils_image::PROMPT_IMAGE_PATCH_SIZE;
use codex_utils_image::PromptImageMode;
use codex_utils_image::PromptImageResizeLimits;
use codex_utils_image::load_for_prompt_bytes;
use codex_utils_path_uri::LegacyAppPathString;
use codex_utils_path_uri::PathUri;
use futures::StreamExt;

use super::turn_context::TurnContext;

const MAX_REMOTE_IMAGES_PER_MESSAGE: usize = 8;
const MAX_REMOTE_IMAGE_BYTES: u64 = 20 * 1024 * 1024;
const MAX_REMOTE_IMAGE_TOTAL_BYTES: u64 = 50 * 1024 * 1024;
// User images are represented in model context as 32px patches. Bound both each image and the
// complete message so remote files cannot expand the context beyond the attachment budget.
const MAX_REMOTE_IMAGE_CONTEXT_PATCHES: usize = 8_000;
const MAX_REMOTE_IMAGE_PATCHES: usize = 1_000;
const MAX_REMOTE_IMAGE_DIMENSION: u32 = 1_024;
const MAX_REMOTE_IMAGE_PATH_DISPLAY_CHARS: usize = 512;

#[derive(Clone, Copy)]
enum ImageSourceEnvironment {
    Local,
    Remote,
}

#[cfg(test)]
#[path = "local_images_tests.rs"]
mod tests;

pub(super) async fn materialize_local_images(
    items: Vec<UserInput>,
    turn_context: &TurnContext,
) -> Vec<UserInput> {
    let Some(environment) = turn_context.environments.primary() else {
        return items;
    };
    let file_system = environment.environment.get_filesystem();
    let source_environment = if environment.environment.is_remote() {
        ImageSourceEnvironment::Remote
    } else {
        ImageSourceEnvironment::Local
    };
    materialize_local_images_from_file_system(
        items,
        environment.cwd(),
        file_system.as_ref(),
        source_environment,
    )
    .await
}

async fn materialize_local_images_from_file_system(
    items: Vec<UserInput>,
    cwd: &PathUri,
    file_system: &dyn ExecutorFileSystem,
    source_environment: ImageSourceEnvironment,
) -> Vec<UserInput> {
    let mut materialized = Vec::with_capacity(items.len());
    let mut image_index = 0;
    let mut remote_image_count = 0;
    let mut remote_image_bytes: u64 = 0;
    let mut remote_image_patches: usize = 0;
    let mut attachment_limit_notice_emitted = false;
    for item in items {
        let UserInput::LocalImage { path, detail } = item else {
            if matches!(item, UserInput::Image { .. }) {
                image_index += 1;
            }
            materialized.push(item);
            continue;
        };
        image_index += 1;
        let display_path = remote_image_display_path(&path);
        if matches!(source_environment, ImageSourceEnvironment::Local)
            && tokio::fs::metadata(&path).await.is_ok()
        {
            materialized.push(UserInput::LocalImage { path, detail });
            continue;
        }
        if remote_image_count >= MAX_REMOTE_IMAGES_PER_MESSAGE {
            if !attachment_limit_notice_emitted {
                materialized.push(UserInput::Text {
                    text: format!(
                        "Codex omitted additional local images: at most {MAX_REMOTE_IMAGES_PER_MESSAGE} remote images may be attached per message."
                    ),
                    text_elements: Vec::new(),
                });
                attachment_limit_notice_emitted = true;
            }
            continue;
        }
        remote_image_count += 1;

        let api_path = LegacyAppPathString::from_path(&path);
        let path_uri = PathUri::parse(api_path.as_str()).or_else(|_| {
            api_path
                .to_inferred_path_uri()
                .map_or_else(|| cwd.join(api_path.as_str()), Ok)
        });
        let path_uri = match path_uri {
            Ok(path_uri) => path_uri,
            Err(error) => {
                tracing::debug!(%error, path = %api_path, "failed to resolve attached image path");
                materialized.push(UserInput::Text {
                    text: format!(
                        "Codex could not attach the local image at `{display_path}`: the path is invalid in the selected environment."
                    ),
                    text_elements: Vec::new(),
                });
                continue;
            }
        };
        match file_system.get_metadata(&path_uri, /*sandbox*/ None).await {
            Ok(metadata) => {
                if !metadata.is_file {
                    materialized.push(UserInput::Text {
                        text: format!(
                            "Codex could not attach the local image at `{display_path}`: the path is not a file."
                        ),
                        text_elements: Vec::new(),
                    });
                    continue;
                }
                if metadata.size > MAX_REMOTE_IMAGE_BYTES {
                    materialized.push(UserInput::Text {
                        text: format!(
                            "Codex omitted the local image at `{}`: file is {} bytes; the maximum remote image size is {MAX_REMOTE_IMAGE_BYTES} bytes.",
                            display_path,
                            metadata.size
                        ),
                        text_elements: Vec::new(),
                    });
                    continue;
                }
                if remote_image_bytes.saturating_add(metadata.size) > MAX_REMOTE_IMAGE_TOTAL_BYTES {
                    materialized.push(UserInput::Text {
                        text: format!(
                            "Codex omitted the local image at `{display_path}`: remote image attachments may total at most {MAX_REMOTE_IMAGE_TOTAL_BYTES} bytes per message."
                        ),
                        text_elements: Vec::new(),
                    });
                    continue;
                }
            }
            Err(error) => {
                tracing::debug!(
                    %error,
                    path = %path_uri,
                    "failed to preflight attached image metadata; using bounded stream"
                );
            }
        }

        let mut stream = match file_system
            .read_file_stream(&path_uri, /*sandbox*/ None)
            .await
        {
            Ok(stream) => stream,
            Err(error) => {
                tracing::debug!(%error, path = %path_uri, "failed to read attached image");
                materialized.push(UserInput::Text {
                    text: format!(
                        "Codex could not attach the local image at `{display_path}` from the selected environment."
                    ),
                    text_elements: Vec::new(),
                });
                continue;
            }
        };
        let remaining_total =
            MAX_REMOTE_IMAGE_TOTAL_BYTES.saturating_sub(remote_image_bytes) as usize;
        let mut bytes = Vec::new();
        let mut stream_error = None;
        let mut exceeded_file_limit = false;
        let mut exceeded_total_limit = false;
        while let Some(chunk) = stream.next().await {
            let chunk = match chunk {
                Ok(chunk) => chunk,
                Err(error) => {
                    stream_error = Some(error);
                    break;
                }
            };
            if bytes.len().saturating_add(chunk.len()) > MAX_REMOTE_IMAGE_BYTES as usize {
                exceeded_file_limit = true;
                break;
            }
            if bytes.len().saturating_add(chunk.len()) > remaining_total {
                exceeded_total_limit = true;
                break;
            }
            bytes.extend_from_slice(&chunk);
        }
        if exceeded_file_limit {
            materialized.push(UserInput::Text {
                text: format!(
                    "Codex omitted the local image at `{display_path}`: file exceeds the maximum remote image size of {MAX_REMOTE_IMAGE_BYTES} bytes."
                ),
                text_elements: Vec::new(),
            });
            continue;
        }
        if exceeded_total_limit {
            materialized.push(UserInput::Text {
                text: format!(
                    "Codex omitted the local image at `{display_path}`: remote image attachments may total at most {MAX_REMOTE_IMAGE_TOTAL_BYTES} bytes per message."
                ),
                text_elements: Vec::new(),
            });
            continue;
        }
        if let Some(error) = stream_error {
            tracing::debug!(%error, path = %path_uri, "failed while streaming attached image");
            materialized.push(UserInput::Text {
                text: format!(
                    "Codex could not attach the local image at `{display_path}` from the selected environment."
                ),
                text_elements: Vec::new(),
            });
            continue;
        }
        let bytes_len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        let remote_image_bytes_before_read = remote_image_bytes;
        remote_image_bytes = remote_image_bytes.saturating_add(bytes_len);

        let mode = PromptImageMode::ResizeWithLimits(PromptImageResizeLimits {
            max_dimension: MAX_REMOTE_IMAGE_DIMENSION,
            max_patches: MAX_REMOTE_IMAGE_PATCHES,
        });
        let image_path = path.clone();
        let processed =
            tokio::task::spawn_blocking(move || load_for_prompt_bytes(&image_path, bytes, mode))
                .await;
        match processed {
            Ok(Ok(image)) => {
                let encoded_bytes_len = u64::try_from(image.bytes.len()).unwrap_or(u64::MAX);
                if encoded_bytes_len > MAX_REMOTE_IMAGE_BYTES {
                    materialized.push(UserInput::Text {
                        text: format!(
                            "Codex omitted the local image at `{display_path}`: processed image exceeds the maximum remote image size of {MAX_REMOTE_IMAGE_BYTES} bytes."
                        ),
                        text_elements: Vec::new(),
                    });
                    continue;
                }
                let next_remote_image_bytes =
                    remote_image_bytes_before_read.saturating_add(bytes_len.max(encoded_bytes_len));
                if next_remote_image_bytes > MAX_REMOTE_IMAGE_TOTAL_BYTES {
                    materialized.push(UserInput::Text {
                        text: format!(
                            "Codex omitted the local image at `{display_path}`: remote image attachments may total at most {MAX_REMOTE_IMAGE_TOTAL_BYTES} bytes per message."
                        ),
                        text_elements: Vec::new(),
                    });
                    continue;
                }
                remote_image_bytes = next_remote_image_bytes;
                let image_patches = usize::try_from(
                    image.width.div_ceil(PROMPT_IMAGE_PATCH_SIZE)
                        * image.height.div_ceil(PROMPT_IMAGE_PATCH_SIZE),
                )
                .unwrap_or(usize::MAX);
                if remote_image_patches.saturating_add(image_patches)
                    > MAX_REMOTE_IMAGE_CONTEXT_PATCHES
                {
                    materialized.push(UserInput::Text {
                        text: format!(
                            "Codex omitted the local image at `{display_path}`: remote image attachments may use at most {MAX_REMOTE_IMAGE_CONTEXT_PATCHES} context patches per message."
                        ),
                        text_elements: Vec::new(),
                    });
                    continue;
                }
                remote_image_patches = remote_image_patches.saturating_add(image_patches);
                materialized.push(UserInput::Text {
                    text: codex_protocol::models::local_image_open_tag_text_with_path(
                        image_index,
                        std::path::Path::new(&display_path),
                    ),
                    text_elements: Vec::new(),
                });
                materialized.push(UserInput::Image {
                    image_url: image.into_data_url(),
                    detail,
                });
                materialized.push(UserInput::Text {
                    text: codex_protocol::models::image_close_tag_text(),
                    text_elements: Vec::new(),
                });
            }
            Ok(Err(error)) => {
                tracing::debug!(%error, path = %path_uri, "failed to process attached image");
                materialized.push(UserInput::Text {
                    text: format!(
                        "Codex could not attach the local image at `{display_path}`: the selected file is not a supported image."
                    ),
                    text_elements: Vec::new(),
                });
            }
            Err(error) => {
                tracing::warn!(%error, path = %path_uri, "attached image processing task failed");
                materialized.push(UserInput::Text {
                    text: format!(
                        "Codex could not attach the local image at `{display_path}` from the selected environment."
                    ),
                    text_elements: Vec::new(),
                });
            }
        }
    }
    materialized
}

fn remote_image_display_path(path: &std::path::Path) -> String {
    // This text is sent to the model when an attachment cannot be materialized.
    let path = path.to_string_lossy();
    let mut display_path = path
        .chars()
        .take(MAX_REMOTE_IMAGE_PATH_DISPLAY_CHARS)
        .collect::<String>();
    if path
        .chars()
        .nth(MAX_REMOTE_IMAGE_PATH_DISPLAY_CHARS)
        .is_some()
    {
        display_path.push('…');
    }
    display_path.replace('"', "'")
}
