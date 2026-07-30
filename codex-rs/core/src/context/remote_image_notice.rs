use super::ContextualUserFragment;

/// Bounded diagnostic context emitted when a remote image cannot be attached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RemoteImageNotice {
    message: String,
}

impl RemoteImageNotice {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl ContextualUserFragment for RemoteImageNotice {
    fn role(&self) -> &'static str {
        "user"
    }

    fn markers(&self) -> (&'static str, &'static str) {
        Self::type_markers()
    }

    fn type_markers() -> (&'static str, &'static str) {
        ("<remote_image_notice>", "</remote_image_notice>")
    }

    fn body(&self) -> String {
        format!("\n{}\n", self.message)
    }
}
