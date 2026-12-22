#[cfg(feature = "client")]
use prism::{air::{Air, Instance}, service::{ContractDelivery, Service}};
#[cfg(feature = "client")]
use air::Contract;
use air::{Id, Name};
use serde::{Deserialize, Serialize};

use std::{io, path::Path};

#[cfg(feature = "client")]
use crate::contracts::{BanRegistry, ReportKind, ReportSubmission, UserReport};

pub mod contracts;

#[cfg(feature = "media-models")]
pub mod filtering;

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

#[cfg(feature = "client")]
impl ModerationConfig {
    pub fn initialize(identities: impl IntoIterator<Item = Air>) {
        for air in identities {air.instances::<UserReport>();}
    }

    pub fn registry(&self, air: &Air) -> Option<Instance<BanRegistry>> {
        let authority = self.authority?;
        air.instances::<BanRegistry>().list().into_values().find(|instance| {
            instance.confirmed().is_some_and(|registry| {
                registry.moderation == self.id && registry.authority == authority
            })
        })
    }

    pub fn restricted(&self, air: &Air) -> bool {
        self.registry(air).and_then(|registry| registry.confirmed()
            .map(|registry| registry.bans.contains_key(&air.me()))).unwrap_or(false)
    }

    pub fn reasons() -> [&'static str; 7] {
        ["Spam or scam", "Bullying or harassment", "Hate or threats", "Sexual content",
         "Graphic violence or gore", "Child safety", "Something else"]
    }

    pub fn submit(
        &self, air: &Air, owner: Name, subject: Name, kind: ReportKind, reason: &str, details: &str,
    ) -> Result<Instance<UserReport>, String> {
        if air.me() != owner {
            return Err("Your AirName changed. Open a new report before submitting.".into());
        }
        let reason = reason.trim();
        let details = details.trim();
        if reason.is_empty() || (kind == ReportKind::User && !ModerationConfig::reasons().contains(&reason)) {
            return Err("Choose a report reason.".into());
        }
        if kind == ReportKind::Appeal && details.is_empty() {
            return Err("Provide details for your appeal.".into());
        }
        if reason.chars().count() > 160 || details.chars().count() > 8000 {
            return Err("Please provide a reason and details within the displayed limits.".into());
        }
        if kind == ReportKind::Appeal && subject != owner {
            return Err("You can only appeal a restriction on your own AirName.".into());
        }
        let authority = self.authority.unwrap();
        let report = air.instances::<UserReport>().create(ReportSubmission {
            moderation: self.id, nonce: Id::random(), moderator: authority, subject, kind,
            reason: reason.into(), details: details.into(), evidence: vec![],
        });
        if authority != owner {report.share(authority);}
        Ok(report)
    }
}

#[cfg(feature = "client")]
pub struct ModerationDiscovery;
#[cfg(feature = "client")]
impl Service for ModerationDiscovery {
    type Init = (Id, Name);
    type Predicate = ();

    async fn init(air: Air, (moderation, authority): (Id, Name)) -> Self {
        if !air.instances::<BanRegistry>().list().into_values().any(|registry| {
            registry.confirmed().is_some_and(|registry| {
                registry.moderation == moderation && registry.authority == authority
            })
        }) {
            ContractDelivery::receive_from::<BanRegistry>(
                air, ContractDelivery::connect().await, authority,
                BanRegistry::mailbox(moderation), move |location| {
                    location.contract == BanRegistry::id()
                        && location.instance == Id::hash(&(moderation, authority))
                }).await;
        }
        ModerationDiscovery
    }
    async fn predicate(&mut self) {std::future::pending::<()>().await;}
    async fn handle(&mut self, _: ()) {}
}
