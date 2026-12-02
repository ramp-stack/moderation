#[cfg(feature = "media-models")]
use sha2::{Digest, Sha256};
#[cfg(feature = "media-models")]
use std::path::PathBuf;

#[cfg(feature = "media-models")]
struct MediaModels;

#[cfg(feature = "media-models")]
impl MediaModels {
    fn fingerprint() {
        let root = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
        let output = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        let mut fingerprints = String::new();
        // Stable names and order preserve saved verdicts when assets move crates.
        for model in [
            "moderation/model.onnx", "moderation/gore.onnx",
            "moderation/sexual.mlpackage/Data/com.apple.CoreML/model.mlmodel",
            "moderation/sexual.mlpackage/Data/com.apple.CoreML/weights/weight.bin",
            "moderation/gore.mlpackage/Data/com.apple.CoreML/model.mlmodel",
            "moderation/gore.mlpackage/Data/com.apple.CoreML/weights/weight.bin",
        ] {
            println!("cargo:rerun-if-changed={model}");
            let bytes = std::fs::read(root.join(model)).expect("bundled media model is missing");
            fingerprints.push_str(&format!("{model} {:x}\n", Sha256::digest(bytes)));
        }
        std::fs::write(output.join("media-models.sha256"), fingerprints)
            .expect("could not write media model fingerprints");
    }
}

fn main() {
    #[cfg(feature = "media-models")]
    MediaModels::fingerprint();
}
