use air::{Contract, Id, Metadata, Name, Secret};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, marker::PhantomData};

/// App-owned protocol identifiers keep moderation decisions and reports isolated.
/// Keep these identifiers stable once an app has published a moderation service.
pub trait ModerationScope: Clone + std::fmt::Debug + std::hash::Hash + Send + Sync + 'static {
    fn bans_id() -> Id;
    fn reports_id() -> Id;
    fn discovery_token() -> Id;
    fn unauthorized_ban_message() -> String {"Only the moderator can change bans.".into()}
}

/// Moderation decisions are separate from existing message/profile storage.
#[derive(Clone, Debug, Hash, Serialize, Deserialize)]
#[serde(bound = "")]
pub struct BanRegistry<S: ModerationScope> {
    pub authority: Name,
    pub bans: BTreeMap<Name, Ban>,
    pub revision: u64,
    // Scope changes the contract identity, never the persisted payload.
    #[serde(skip)]
    scope: PhantomData<S>,
}

#[derive(Clone, Debug, Hash, Serialize, Deserialize)]
pub struct Ban {
    pub reason: String,
    pub since: u64,
}

#[derive(Clone, Debug, Hash, Serialize, Deserialize)]
pub struct BanAction {
    pub revision: u64,
    pub decision: BanDecision,
}

#[derive(Clone, Debug, Hash, Serialize, Deserialize)]
pub enum BanDecision {
    Ban { subject: Name, reason: String },
    Unban { subject: Name },
}

impl<S: ModerationScope> Contract for BanRegistry<S> {
    type Init = ();
    type Message = BanAction;
    type Result = Result<(), String>;

    fn id() -> Id {S::bans_id()}
    fn init(_: (), metadata: Metadata) -> Self {
        Self {authority: metadata.signer, bans: BTreeMap::new(), revision: 0, scope: PhantomData}
    }
    fn apply(&mut self, action: BanAction, metadata: Metadata) -> Self::Result {
        if metadata.signer != self.authority {return Err(S::unauthorized_ban_message());}
        if action.revision <= self.revision {return Err("This moderation decision is older than the current revision.".into());}
        match action.decision {
            BanDecision::Ban {subject, reason} => {
                let reason = reason.trim();
                if reason.is_empty() || reason.chars().count() > 500 {
                    return Err("A ban reason must contain 1–500 characters.".into());
                }
                self.bans.insert(subject, Ban {reason: reason.into(), since: metadata.timestamp});
            }
            BanDecision::Unban {subject} => {self.bans.remove(&subject);}
        }
        self.revision = action.revision;
        Ok(())
    }
}

impl<S: ModerationScope> BanRegistry<S> {
    pub fn mailbox_token() -> Id {S::discovery_token()}

    /// Public discovery access; this key never signs moderation decisions.
    pub fn mailbox() -> Secret {
        let key = air::names::secp256k1::SecretKey::from_array(
            *Id::hash(&("CHK.Invitation.Mailbox.v1", Self::mailbox_token())),
        ).expect("A derived public mailbox key is valid");
        serde_json::from_value(serde_json::json!({
            "name": key.public_key().to_string(), "temporary": key, "path": [],
        })).expect("The public mailbox has a valid AIR identity format")
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReportKind {User, Appeal}

/// A copy explicitly selected by the reporter, not access to a chat or media channel.
/// Sender and timestamp are claims from that copy, not independent authorship proof.
#[derive(Clone, Debug, Hash, Serialize, Deserialize)]
pub struct ReportedMessage {
    pub id: Id,
    pub author: Name,
    pub timestamp: u64,
    pub content: ReportedContent,
}

#[derive(Clone, Debug, Hash, Serialize, Deserialize)]
pub enum ReportedContent {
    Text(String),
    Media(ReportedMedia),
}

#[derive(Clone, Copy, Debug, Hash, Serialize, Deserialize, PartialEq, Eq)]
pub enum ReportedMediaKind {Photo, Sticker, Gif, Video}

#[derive(Clone, Hash, Serialize, Deserialize)]
pub struct ReportedMedia {
    pub kind: ReportedMediaKind,
    pub bytes: Vec<u8>,
}

impl std::fmt::Debug for ReportedMedia {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("ReportedMedia").field("kind", &self.kind)
            .field("bytes", &self.bytes.len()).finish()
    }
}

#[derive(Clone, Debug, Hash, Serialize, Deserialize)]
pub struct ReportSubmission {
    pub nonce: Id,
    pub moderator: Name,
    pub subject: Name,
    pub kind: ReportKind,
    pub reason: String,
    pub details: String,
    pub evidence: Vec<ReportedMessage>,
}

impl ReportSubmission {
    pub fn max_evidence() -> usize {10}

    // Keep the complete report comfortably inside AIR's 16 MiB write limit.
    pub fn max_evidence_bytes() -> usize {8 * 1024 * 1024}

    pub fn validate_evidence(&self) -> Result<(), String> {
        if self.kind == ReportKind::Appeal && !self.evidence.is_empty() {
            return Err("Appeals cannot attach another user's messages.".into());
        }
        if self.evidence.len() > Self::max_evidence() {
            return Err("Select no more than 10 messages for one report.".into());
        }
        let mut ids = std::collections::BTreeSet::new();
        let mut total = 0usize;
        for message in &self.evidence {
            if message.author != self.subject || !ids.insert(message.id) {
                return Err("Only distinct messages from the reported AirName can be included.".into());
            }
            let size = match &message.content {
                ReportedContent::Text(text) => {
                    if text.trim().is_empty() || text.len() > 128 * 1024 {
                        return Err("A reported text message is empty or too long.".into());
                    }
                    text.len()
                }
                ReportedContent::Media(media) => {
                    if media.bytes.is_empty() {
                        return Err("A selected attachment is unavailable. Remove it or try again.".into());
                    }
                    media.bytes.len()
                }
            };
            total = total.checked_add(size).ok_or("The selected evidence is too large.")?;
            if total > Self::max_evidence_bytes() {
                return Err("Selected messages and media must total no more than 8 MiB. Select fewer or smaller items.".into());
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Hash, Serialize, Deserialize)]
#[serde(bound = "")]
pub struct UserReport<S: ModerationScope> {
    pub reporter: Name,
    pub submitted: u64,
    pub submission: ReportSubmission,
    pub received: bool,
    #[serde(skip)]
    scope: PhantomData<S>,
}

#[derive(Clone, Debug, Hash, Serialize, Deserialize)]
pub enum ReportAction {Received}

impl<S: ModerationScope> Contract for UserReport<S> {
    type Init = ReportSubmission;
    type Message = ReportAction;
    type Result = Result<(), String>;

    fn id() -> Id {S::reports_id()}
    fn init(submission: ReportSubmission, metadata: Metadata) -> Self {
        Self {reporter: metadata.signer, submitted: metadata.timestamp, submission, received: false, scope: PhantomData}
    }
    fn apply(&mut self, _: ReportAction, metadata: Metadata) -> Self::Result {
        if metadata.signer != self.submission.moderator {
            return Err("Only the moderation service can acknowledge this report.".into());
        }
        self.received = true;
        Ok(())
    }
}

impl<S: ModerationScope> UserReport<S> {
    pub fn valid(&self, moderator: Name) -> bool {
        let data = &self.submission;
        data.moderator == moderator
            && (data.kind != ReportKind::Appeal || data.subject == self.reporter)
            && !data.reason.trim().is_empty() && data.reason.chars().count() <= 160
            && !data.details.trim().is_empty() && data.details.chars().count() <= 8000
            && data.validate_evidence().is_ok()
    }
}
