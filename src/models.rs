#[cfg(feature = "media-models")]
use std::sync::Arc;

/// Pinned classifier assets shared by on-device checks and reported-evidence review.
pub struct Models;

impl Models {
    pub fn sexual_onnx() -> &'static [u8] {
        include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/moderation/model.onnx"))
    }

    #[cfg(feature = "media-models")]
    pub fn gore_onnx() -> &'static [u8] {
        include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/moderation/gore.onnx"))
    }

    #[cfg(feature = "media-models")]
    pub fn fingerprints() -> &'static str {
        include_str!(concat!(env!("OUT_DIR"), "/media-models.sha256"))
    }

    #[cfg(feature = "media-models")]
    pub fn native_sexual_files() -> Vec<(String, Arc<[u8]>)> {
        let directory = include_dir::include_dir!("$CARGO_MANIFEST_DIR/moderation/sexual.mlpackage");
        Models::files(&directory)
    }

    #[cfg(feature = "media-models")]
    pub fn native_gore_files() -> Vec<(String, Arc<[u8]>)> {
        let directory = include_dir::include_dir!("$CARGO_MANIFEST_DIR/moderation/gore.mlpackage");
        Models::files(&directory)
    }

    #[cfg(feature = "media-models")]
    fn files(directory: &include_dir::Dir<'_>) -> Vec<(String, Arc<[u8]>)> {
        let mut files = directory.files().map(|file| {
            (file.path().to_string_lossy().into_owned(), Arc::from(file.contents()))
        }).collect::<Vec<_>>();
        for directory in directory.dirs() {files.extend(Models::files(directory));}
        files
    }
}
