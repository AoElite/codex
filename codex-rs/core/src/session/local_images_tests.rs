use super::ImageSourceEnvironment;
use super::materialize_local_images_from_file_system;
use super::remote_image_notice;
use crate::session::tests::make_session_and_context;
use codex_exec_server::CopyOptions;
use codex_exec_server::CreateDirectoryOptions;
use codex_exec_server::ExecutorFileSystem;
use codex_exec_server::ExecutorFileSystemFuture;
use codex_exec_server::FileMetadata;
use codex_exec_server::FileSystemReadStream;
use codex_exec_server::FileSystemSandboxContext;
use codex_exec_server::LOCAL_FS;
use codex_exec_server::ReadDirectoryEntry;
use codex_exec_server::RemoveOptions;
use codex_protocol::models::LocalImagePreparation;
use codex_protocol::models::ResponseInputItem;
use codex_protocol::user_input::UserInput;
use codex_utils_path_uri::PathUri;
use futures::stream;
use image::ImageEncoder;
use pretty_assertions::assert_eq;

const TINY_PNG_BYTES: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0,
    0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 240, 31, 0,
    5, 0, 1, 255, 137, 153, 61, 29, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];
const TINY_PNG_DATA_URL: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==";

struct ImageFileSystem {
    metadata: std::io::Result<FileMetadata>,
    chunks: Vec<Vec<u8>>,
}

impl ImageFileSystem {
    fn unsupported<T>() -> ExecutorFileSystemFuture<'static, T> {
        Box::pin(async {
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "unused image filesystem operation",
            ))
        })
    }
}

impl ExecutorFileSystem for ImageFileSystem {
    fn canonicalize<'a>(
        &'a self,
        _path: &'a PathUri,
        _sandbox: Option<&'a FileSystemSandboxContext>,
    ) -> ExecutorFileSystemFuture<'a, PathUri> {
        Self::unsupported()
    }

    fn read_file<'a>(
        &'a self,
        _path: &'a PathUri,
        _sandbox: Option<&'a FileSystemSandboxContext>,
    ) -> ExecutorFileSystemFuture<'a, Vec<u8>> {
        panic!("bounded image reads must use read_file_stream")
    }

    fn read_file_stream<'a>(
        &'a self,
        _path: &'a PathUri,
        _sandbox: Option<&'a FileSystemSandboxContext>,
    ) -> ExecutorFileSystemFuture<'a, FileSystemReadStream> {
        let chunks = self.chunks.clone();
        Box::pin(async move {
            Ok(FileSystemReadStream::new(stream::iter(
                chunks.into_iter().map(|chunk| Ok(chunk.into())),
            )))
        })
    }

    fn write_file<'a>(
        &'a self,
        _path: &'a PathUri,
        _contents: Vec<u8>,
        _sandbox: Option<&'a FileSystemSandboxContext>,
    ) -> ExecutorFileSystemFuture<'a, ()> {
        Self::unsupported()
    }

    fn create_directory<'a>(
        &'a self,
        _path: &'a PathUri,
        _options: CreateDirectoryOptions,
        _sandbox: Option<&'a FileSystemSandboxContext>,
    ) -> ExecutorFileSystemFuture<'a, ()> {
        Self::unsupported()
    }

    fn get_metadata<'a>(
        &'a self,
        _path: &'a PathUri,
        _sandbox: Option<&'a FileSystemSandboxContext>,
    ) -> ExecutorFileSystemFuture<'a, FileMetadata> {
        let result = self
            .metadata
            .as_ref()
            .map(Clone::clone)
            .map_err(|error| std::io::Error::new(error.kind(), error.to_string()));
        Box::pin(async move { result })
    }

    fn read_directory<'a>(
        &'a self,
        _path: &'a PathUri,
        _sandbox: Option<&'a FileSystemSandboxContext>,
    ) -> ExecutorFileSystemFuture<'a, Vec<ReadDirectoryEntry>> {
        Self::unsupported()
    }

    fn remove<'a>(
        &'a self,
        _path: &'a PathUri,
        _options: RemoveOptions,
        _sandbox: Option<&'a FileSystemSandboxContext>,
    ) -> ExecutorFileSystemFuture<'a, ()> {
        Self::unsupported()
    }

    fn copy<'a>(
        &'a self,
        _source_path: &'a PathUri,
        _destination_path: &'a PathUri,
        _options: CopyOptions,
        _sandbox: Option<&'a FileSystemSandboxContext>,
    ) -> ExecutorFileSystemFuture<'a, ()> {
        Self::unsupported()
    }
}

fn image_metadata(size: usize) -> FileMetadata {
    FileMetadata {
        is_directory: false,
        is_file: true,
        is_symlink: false,
        size: u64::try_from(size).expect("image size fits u64"),
        created_at_ms: 0,
        modified_at_ms: 0,
    }
}

#[tokio::test]
async fn remote_image_materialization_does_not_use_colliding_host_path() {
    let host_dir = tempfile::tempdir().expect("host image dir");
    let path = host_dir.path().join("collision.png");
    std::fs::write(&path, b"host-only bytes").expect("write colliding host image");
    let file_system = ImageFileSystem {
        metadata: Ok(image_metadata(TINY_PNG_BYTES.len())),
        chunks: vec![TINY_PNG_BYTES.to_vec()],
    };

    let actual = materialize_local_images_from_file_system(
        vec![UserInput::LocalImage {
            path: path.clone(),
            detail: None,
        }],
        &PathUri::parse("file:///workspace").expect("remote cwd"),
        &file_system,
        ImageSourceEnvironment::Remote,
    )
    .await;

    assert_eq!(
        actual,
        vec![
            UserInput::Text {
                text: format!("<image name=[Image #1] path=\"{}\">", path.display()),
                text_elements: Vec::new(),
            },
            UserInput::Image {
                image_url: TINY_PNG_DATA_URL.to_string(),
                detail: None,
            },
            UserInput::Text {
                text: "</image>".to_string(),
                text_elements: Vec::new(),
            },
        ]
    );
}

#[tokio::test]
async fn remote_image_materialization_bounds_reads_when_metadata_fails() {
    let file_system = ImageFileSystem {
        metadata: Err(std::io::Error::other("metadata unavailable")),
        chunks: (0..21).map(|_| vec![0; 1024 * 1024]).collect(),
    };
    let path = std::path::PathBuf::from("/workspace/oversized.png");

    let actual = materialize_local_images_from_file_system(
        vec![UserInput::LocalImage {
            path: path.clone(),
            detail: None,
        }],
        &PathUri::parse("file:///workspace").expect("remote cwd"),
        &file_system,
        ImageSourceEnvironment::Remote,
    )
    .await;

    assert_eq!(
        actual,
        vec![remote_image_notice(format!(
            "Codex omitted the local image at `{}`: file exceeds the maximum remote image size of 20971520 bytes.",
            path.display()
        ))]
    );
}

#[tokio::test]
async fn remote_image_materialization_caps_images_per_message() {
    let (_session, turn_context) = make_session_and_context().await;
    let image_dir = tempfile::tempdir().expect("image dir");
    let image_path = image_dir.path().join("attached.png");
    std::fs::write(&image_path, TINY_PNG_BYTES).expect("write image");
    let image_uri = codex_utils_path_uri::PathUri::from_abs_path(
        &codex_utils_absolute_path::AbsolutePathBuf::try_from(image_path)
            .expect("absolute image path"),
    );
    let source_path = std::path::PathBuf::from(image_uri.to_string());
    let items = (0..9)
        .map(|_| UserInput::LocalImage {
            path: source_path.clone(),
            detail: None,
        })
        .collect();

    let actual = materialize_local_images_from_file_system(
        items,
        turn_context
            .environments
            .primary()
            .expect("primary environment")
            .cwd(),
        LOCAL_FS.as_ref(),
        ImageSourceEnvironment::Remote,
    )
    .await;
    let mut expected = Vec::new();
    for image_number in 1..=8 {
        expected.extend([
            UserInput::Text {
                text: format!(
                    "<image name=[Image #{image_number}] path=\"{}\">",
                    source_path.display()
                ),
                text_elements: Vec::new(),
            },
            UserInput::Image {
                image_url: TINY_PNG_DATA_URL.to_string(),
                detail: None,
            },
            UserInput::Text {
                text: "</image>".to_string(),
                text_elements: Vec::new(),
            },
        ]);
    }
    expected.push(remote_image_notice(
        "Codex omitted additional local images: at most 8 remote images may be attached per message."
            .to_string(),
    ));

    assert_eq!(actual, expected);
}

#[tokio::test]
async fn remote_image_materialization_emits_one_notice_after_attachment_limit() {
    let file_system = ImageFileSystem {
        metadata: Ok(image_metadata(TINY_PNG_BYTES.len())),
        chunks: vec![TINY_PNG_BYTES.to_vec()],
    };
    let path = std::path::PathBuf::from("/workspace/attached.png");

    let actual = materialize_local_images_from_file_system(
        (0..10)
            .map(|_| UserInput::LocalImage {
                path: path.clone(),
                detail: None,
            })
            .collect(),
        &PathUri::parse("file:///workspace").expect("remote cwd"),
        &file_system,
        ImageSourceEnvironment::Remote,
    )
    .await;

    assert_eq!(
        actual
            .iter()
            .filter(|item| matches!(item, UserInput::Text { text, .. } if text.contains("at most 8 remote images")))
            .count(),
        1,
    );
}

#[tokio::test]
async fn remote_image_materialization_bounds_paths_in_model_visible_text() {
    let file_system = ImageFileSystem {
        metadata: Ok(image_metadata(TINY_PNG_BYTES.len())),
        chunks: vec![TINY_PNG_BYTES.to_vec()],
    };
    let path = std::path::PathBuf::from(format!("/workspace/{}.png", "a".repeat(2_048)));

    let actual = materialize_local_images_from_file_system(
        vec![UserInput::LocalImage { path, detail: None }],
        &PathUri::parse("file:///workspace").expect("remote cwd"),
        &file_system,
        ImageSourceEnvironment::Remote,
    )
    .await;

    let UserInput::Text { text, .. } = &actual[0] else {
        panic!("remote image materialization should emit an opening text item");
    };
    assert!(
        text.len() <= 600,
        "opening item must bound the displayed path"
    );
}

#[tokio::test]
async fn remote_image_materialization_bounds_each_image_patch_budget() {
    let image = image::ImageBuffer::from_pixel(1_025, 1_025, image::Rgb([0, 0, 0]));
    let mut image_bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut image_bytes)
        .write_image(
            image.as_raw(),
            image.width(),
            image.height(),
            image::ExtendedColorType::Rgb8,
        )
        .expect("encode image");
    let file_system = ImageFileSystem {
        metadata: Ok(image_metadata(image_bytes.len())),
        chunks: vec![image_bytes],
    };

    let actual = materialize_local_images_from_file_system(
        vec![UserInput::LocalImage {
            path: std::path::PathBuf::from("/workspace/large.png"),
            detail: Some(codex_protocol::models::ImageDetail::Original),
        }],
        &PathUri::parse("file:///workspace").expect("remote cwd"),
        &file_system,
        ImageSourceEnvironment::Remote,
    )
    .await;

    let UserInput::Image { image_url, detail } = &actual[1] else {
        panic!("remote image materialization should emit an image item");
    };
    let image_url = image_url.clone();
    let image = tokio::task::spawn_blocking(move || {
        codex_utils_image::load_data_url_for_prompt(
            &image_url,
            codex_utils_image::PromptImageMode::Original,
        )
    })
    .await
    .expect("join image decode")
    .expect("decode materialized image");
    let patches = usize::try_from(
        image
            .width
            .div_ceil(codex_utils_image::PROMPT_IMAGE_PATCH_SIZE)
            * image
                .height
                .div_ceil(codex_utils_image::PROMPT_IMAGE_PATCH_SIZE),
    )
    .expect("patch count fits usize");

    assert_eq!(*detail, Some(codex_protocol::models::ImageDetail::Original));
    assert!(patches <= 1_000, "remote image must fit its patch budget");
}

#[tokio::test]
async fn remote_image_materialization_bounds_the_message_patch_budget() {
    let image = image::ImageBuffer::from_pixel(1_025, 1_025, image::Rgb([0, 0, 0]));
    let mut image_bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut image_bytes)
        .write_image(
            image.as_raw(),
            image.width(),
            image.height(),
            image::ExtendedColorType::Rgb8,
        )
        .expect("encode image");
    let file_system = ImageFileSystem {
        metadata: Ok(image_metadata(image_bytes.len())),
        chunks: vec![image_bytes],
    };

    let actual = materialize_local_images_from_file_system(
        (0..2)
            .map(|index| UserInput::LocalImage {
                path: std::path::PathBuf::from(format!("/workspace/large-{index}.png")),
                detail: Some(codex_protocol::models::ImageDetail::Original),
            })
            .collect(),
        &PathUri::parse("file:///workspace").expect("remote cwd"),
        &file_system,
        ImageSourceEnvironment::Remote,
    )
    .await;

    let image_urls = actual
        .iter()
        .filter_map(|item| match item {
            UserInput::Image { image_url, .. } => Some(image_url.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    let total_patches = tokio::task::spawn_blocking(move || {
        image_urls
            .into_iter()
            .map(|image_url| {
                let image = codex_utils_image::load_data_url_for_prompt(
                    &image_url,
                    codex_utils_image::PromptImageMode::Original,
                )
                .expect("decode materialized image");
                usize::try_from(
                    image
                        .width
                        .div_ceil(codex_utils_image::PROMPT_IMAGE_PATCH_SIZE)
                        * image
                            .height
                            .div_ceil(codex_utils_image::PROMPT_IMAGE_PATCH_SIZE),
                )
                .expect("patch count fits usize")
            })
            .sum::<usize>()
    })
    .await
    .expect("join image decode");

    assert!(
        total_patches <= 900,
        "one user message must stay below the manual context-review threshold"
    );
}

#[tokio::test]
async fn remote_image_materialization_marks_generated_notices_as_context() {
    let file_system = ImageFileSystem {
        metadata: Ok(image_metadata(20 * 1024 * 1024 + 1)),
        chunks: vec![TINY_PNG_BYTES.to_vec()],
    };

    let actual = materialize_local_images_from_file_system(
        vec![UserInput::LocalImage {
            path: std::path::PathBuf::from("/workspace/oversized.png"),
            detail: None,
        }],
        &PathUri::parse("file:///workspace").expect("remote cwd"),
        &file_system,
        ImageSourceEnvironment::Remote,
    )
    .await;
    let ResponseInputItem::Message { content, .. } =
        ResponseInputItem::from_user_input(actual, LocalImagePreparation::Defer)
    else {
        panic!("materialized input should be a user message");
    };

    assert_eq!(content.len(), 1);
    assert!(
        crate::context::is_contextual_user_fragment(&content[0]),
        "generated attachment notice must be registered contextual input"
    );
}

#[tokio::test]
async fn remote_image_materialization_escapes_structural_path_characters() {
    let file_system = ImageFileSystem {
        metadata: Ok(image_metadata(TINY_PNG_BYTES.len())),
        chunks: vec![TINY_PNG_BYTES.to_vec()],
    };
    let path = std::path::PathBuf::from("/workspace/a\nb\r<c>&\"'`\u{0001}.png");

    let actual = materialize_local_images_from_file_system(
        vec![UserInput::LocalImage { path, detail: None }],
        &PathUri::parse("file:///workspace").expect("remote cwd"),
        &file_system,
        ImageSourceEnvironment::Remote,
    )
    .await;

    assert_eq!(
        actual.first(),
        Some(&UserInput::Text {
            text: "<image name=[Image #1] path=\"/workspace/a_b_&lt;c&gt;&amp;&quot;&apos;&#96;_.png\">"
                .to_string(),
            text_elements: Vec::new(),
        })
    );
    assert!(
        actual.iter().all(|item| match item {
            UserInput::Text { text, .. } => !text.chars().any(char::is_control),
            _ => true,
        }),
        "model-visible attachment metadata must not contain control characters"
    );
}

#[tokio::test]
async fn remote_image_materialization_rejects_oversized_files_before_encoding() {
    let (_session, turn_context) = make_session_and_context().await;
    let image_dir = tempfile::tempdir().expect("image dir");
    let image_path = image_dir.path().join("oversized.png");
    std::fs::write(&image_path, TINY_PNG_BYTES).expect("write image");
    let image = std::fs::OpenOptions::new()
        .write(true)
        .open(&image_path)
        .expect("open image");
    image
        .set_len(20 * 1024 * 1024 + 1)
        .expect("size sparse image");
    let image_uri = codex_utils_path_uri::PathUri::from_abs_path(
        &codex_utils_absolute_path::AbsolutePathBuf::try_from(image_path)
            .expect("absolute image path"),
    );
    let source_path = std::path::PathBuf::from(image_uri.to_string());

    let actual = materialize_local_images_from_file_system(
        vec![UserInput::LocalImage {
            path: source_path.clone(),
            detail: None,
        }],
        turn_context
            .environments
            .primary()
            .expect("primary environment")
            .cwd(),
        LOCAL_FS.as_ref(),
        ImageSourceEnvironment::Remote,
    )
    .await;

    assert_eq!(actual.len(), 1);
    assert_eq!(
        actual,
        vec![remote_image_notice(format!(
            "Codex omitted the local image at `{}`: file is 20971521 bytes; the maximum remote image size is 20971520 bytes.",
            source_path.display()
        ))]
    );
}

#[tokio::test]
async fn remote_image_materialization_caps_aggregate_bytes_per_message() {
    let (_session, turn_context) = make_session_and_context().await;
    let image_dir = tempfile::tempdir().expect("image dir");
    let image_path = image_dir.path().join("large.png");
    std::fs::write(&image_path, TINY_PNG_BYTES).expect("write image");
    let image = std::fs::OpenOptions::new()
        .write(true)
        .open(&image_path)
        .expect("open image");
    image.set_len(18 * 1024 * 1024).expect("size sparse image");
    let image_uri = codex_utils_path_uri::PathUri::from_abs_path(
        &codex_utils_absolute_path::AbsolutePathBuf::try_from(image_path)
            .expect("absolute image path"),
    );
    let source_path = std::path::PathBuf::from(image_uri.to_string());

    let actual = materialize_local_images_from_file_system(
        (0..3)
            .map(|_| UserInput::LocalImage {
                path: source_path.clone(),
                detail: None,
            })
            .collect(),
        turn_context
            .environments
            .primary()
            .expect("primary environment")
            .cwd(),
        LOCAL_FS.as_ref(),
        ImageSourceEnvironment::Remote,
    )
    .await;

    assert_eq!(actual.len(), 7);
    assert_eq!(
        actual.last(),
        Some(&remote_image_notice(format!(
            "Codex omitted the local image at `{}`: remote image attachments may total at most 52428800 bytes per message.",
            source_path.display()
        )))
    );
}
