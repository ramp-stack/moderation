use air::{Id, Name};
use serde::{Deserialize, Serialize};

use std::{io, path::Path};

pub mod contracts;

#[cfg(any(feature = "media-models", feature = "server"))]
pub mod models;

#[cfg(feature = "server")]
pub mod service;

/// Public app configuration, shared by the client and standalone moderation server.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModerationConfig {
    pub id: Id,
    pub app_name: String,
    pub authority: Option<Name>,
    pub recipient: String,
}

impl ModerationConfig {
    pub fn new(id: Id, app_name: impl Into<String>, authority: Option<Name>, recipient: impl Into<String>) -> Self {
        ModerationConfig {id, app_name: app_name.into(), authority, recipient: recipient.into()}
    }

    pub fn export(&self, path: impl AsRef<Path>) -> io::Result<()> {
        let json = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        std::fs::write(path, json)
    }
}
