use air::{Contract, DefaultResolver, Id, Instance, Location, Name, Request, RequestType, Resolver, Response, Secret};
use air_server::Client;
use crossfire::{AsyncRx, spsc};
use futures::{StreamExt, stream::FuturesUnordered};
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
use lettre::message::{Mailbox, header::ContentType};
use lettre::transport::smtp::authentication::Credentials;
use serde::{Deserialize, Serialize};
use std::{collections::{BTreeMap, BTreeSet, HashMap}, fs::{self, File, OpenOptions}, io::Write,
    path::{Path, PathBuf}, sync::{Arc, Mutex}, time::{Duration, Instant}};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use crate::ModerationConfig;
use crate::contracts::{BanAction, BanDecision, BanRegistry, ReportAction, ReportKind, ReportedContent, UserReport};
mod review;
use review::{ReportReviewer, ReviewSummary};

pub type Failure = Box<dyn std::error::Error + Send + Sync>;
type Responses = AsyncRx<spsc::List<Response>>;

/// App-owned moderation namespace, branding and deployment configuration.
#[derive(Clone, Debug)]
pub struct ServiceConfig {
    pub moderation: ModerationConfig,
    pub env_prefix: String,
    pub default_directory: PathBuf,
    pub binary_name: String,
    pub message_id_domain: String,
    pub server: Name,
}

impl ServiceConfig {
    pub fn new(moderation: ModerationConfig, env_prefix: String) -> Result<Self, Failure> {
        let _: lettre::Address = moderation.recipient.parse()?;
        let message_id_domain = moderation.recipient.rsplit_once('@').unwrap().1.to_string();
        if env_prefix.is_empty()
            || !env_prefix.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_') {
            return Err("The environment prefix must contain uppercase letters, digits or underscores.".into());
        }
        Ok(ServiceConfig {
            moderation, env_prefix, default_directory: "state".into(),
            binary_name: "moderation".into(), message_id_domain, server: Name::orange_me(),
        })
    }

    fn variable(&self, suffix: &str) -> String {format!("{}_{suffix}", self.env_prefix)}
    fn env(&self, suffix: &str) -> Result<String, std::env::VarError> {
        std::env::var(self.variable(suffix))
    }
}

pub struct Operator;
impl Operator {
    pub async fn run(config: ServiceConfig, arguments: Vec<String>) -> Result<(), Failure> {
        let directory = std::env::var_os(config.variable("MODERATION_DIR")).map(PathBuf::from)
            .unwrap_or_else(|| config.default_directory.clone());
        match arguments.first().map(String::as_str) {
            Some("init") => Operator::initialize(&directory, &config),
            Some("serve") => {
                let _lock = ServerLock::acquire(&directory)?;
                let mailer = Mailer::configured(config.clone()).await?;
                Engine::open(directory, mailer).await?.run().await
            }
            Some("ban") if arguments.len() >= 3 => {
                let subject = arguments[1].parse::<Name>()?;
                let reason = arguments[2..].join(" ");
                if reason.trim().is_empty() || reason.chars().count() > 500 {
                    return Err("Use a ban reason of 1–500 characters.".into());
                }
                Operator::command(&directory, &config.moderation, BanDecision::Ban {subject, reason})
            }
            Some("unban") if arguments.len() == 2 => {
                Operator::command(&directory, &config.moderation, BanDecision::Unban {subject: arguments[1].parse()?})
            }
            Some("reports") => {
                let state = Store::read(&directory, &config.moderation)?;
                for (id, instance) in &state.reports {
                    if let Some(report) = instance.confirmed().filter(|report| report.valid(config.moderation.id, state.secret.name())) {
                        println!("{id} {:?} reporter={} subject={} received={} evidence={} review={}",
                            report.submission.kind, report.reporter, report.submission.subject, report.received,
                            report.submission.evidence.len(), if state.reviews.contains_key(id) {"recorded"} else {"queued"});
                    }
                }
                Ok(())
            }
            Some("report") if arguments.len() == 2 => {
                let id = arguments[1].parse::<Id>()?;
                let state = Store::read(&directory, &config.moderation)?;
                let report = state.reports.get(&id).and_then(Instance::confirmed)
                    .filter(|report| report.valid(config.moderation.id, state.secret.name())).ok_or("No confirmed report with that reference.")?;
                println!("{}", Operator::printable(&Mailer::body(&config, id, report, state.reviews.get(&id))));
                Ok(())
            }
            Some("export-report") if arguments.len() == 3 => {
                Operator::export(&directory, arguments[1].parse()?, Path::new(&arguments[2]), &config)
            }
            Some("bans") => Operator::bans(&directory, &config),
            Some("--help") | Some("help") | None => {
                println!("{} init | serve | reports | report REFERENCE | export-report REFERENCE NEW_DIRECTORY | bans | ban AIRNAME REASON | unban AIRNAME\nSet {} to the protected service data directory. See README.md for SMTP and app configuration.", config.binary_name, config.variable("MODERATION_DIR"));
                Ok(())
            }
            _ => Err(format!("Unknown command. Run {} --help.", config.binary_name).into()),
        }
    }

    fn initialize(directory: &Path, config: &ServiceConfig) -> Result<(), Failure> {
        if directory.join("state.json").exists() {return Err("Already initialized; retain the existing moderation identity.".into());}
        if config.moderation.authority.is_some() {
            return Err("Initialize with no configured moderator, then use the generated AirName in the app configuration.".into());
        }
        Operator::private_directory(directory)?;
        Operator::private_directory(&directory.join("commands"))?;
        let secret = Secret::new();
        let mut air = air::Air::new(secret.clone())?;
        let registry = air.create::<BanRegistry>(config.moderation.id)?;
        let state = Store {secret, air, registry, reports: BTreeMap::new(), emailed: BTreeSet::new(),
            applied: BTreeSet::new(), published: false, reviews: BTreeMap::new()};
        state.save(directory)?;
        println!("Moderation identity initialized locally.\n{}={}", config.variable("MODERATOR_AIRNAME"), state.secret.name());
        println!("Back up this directory securely. No AIR data or email has been sent.");
        Ok(())
    }

    fn command(directory: &Path, config: &ModerationConfig, decision: BanDecision) -> Result<(), Failure> {
        Store::read(directory, config)?;
        let _lock = CommandLock::acquire(directory)?;
        let sequence_path = directory.join("command-sequence.json");
        let previous: u64 = if sequence_path.exists() {
            serde_json::from_slice(&fs::read(&sequence_path)?)?
        } else {0};
        let sequence = previous.checked_add(1).ok_or("Command sequence exhausted.")?;
        Operator::atomic_json(&sequence_path, &sequence)?;
        let id = Id::random();
        let commands = directory.join("commands");
        Operator::private_directory(&commands)?;
        Operator::atomic_json(&commands.join(format!("{id}.json")), &QueuedDecision {sequence, decision})?;
        println!("Decision {id} queued in position {sequence}. It is not a confirmed ban-list change yet. The running service will sign and publish it; run bans to check confirmation.");
        Ok(())
    }

    fn bans(directory: &Path, config: &ServiceConfig) -> Result<(), Failure> {
        let state = Store::read(directory, &config.moderation)?;
        if let Some(registry) = state.registry.confirmed() {
            println!("Confirmed ban-list revision {}", registry.revision);
            if registry.bans.is_empty() {println!("No confirmed messaging bans.");}
            for (name, ban) in &registry.bans {println!("{name}: {}", Operator::printable(&ban.reason));}
        } else {println!("No confirmed ban list yet. Start the service and wait for AIR confirmation.");}
        if let Some(pending) = state.registry.pending()
            && state.registry.confirmed().is_none_or(|confirmed| confirmed.revision != pending.revision) {
            println!("Pending AIR confirmation: revision {}", pending.revision);
        }
        let mut queued = Vec::new();
        for file in fs::read_dir(directory.join("commands"))? {
            let path = file?.path();
            if path.extension().and_then(|extension| extension.to_str()) == Some("json") {
                queued.push(serde_json::from_slice::<QueuedDecision>(&fs::read(path)?)?);
            }
        }
        queued.sort_by_key(|command| command.sequence);
        for command in queued {
            match command.decision {
                BanDecision::Ban {subject, reason} => println!("Queued #{}: ban {subject}: {}", command.sequence, Operator::printable(&reason)),
                BanDecision::Unban {subject} => println!("Queued #{}: unban {subject}", command.sequence),
            }
        }
        Ok(())
    }

    fn export(directory: &Path, id: Id, output: &Path, config: &ServiceConfig) -> Result<(), Failure> {
        let state = Store::read(directory, &config.moderation)?;
        let report = state.reports.get(&id).and_then(Instance::confirmed)
            .filter(|report| report.valid(config.moderation.id, state.secret.name())).ok_or("No confirmed report with that reference.")?;
        Operator::write_export(config, id, report, state.reviews.get(&id), output)?;
        println!("Exported {} explicitly reported item(s) to {}. Files are private; original authorship is a reporter claim, not independently verified.", report.submission.evidence.len(), output.display());
        Ok(())
    }

    fn write_export(config: &ServiceConfig, id: Id, report: &UserReport, review: Option<&ReviewSummary>, output: &Path) -> Result<(), Failure> {
        // A fresh private directory and fixed filenames avoid following supplied
        // filenames, overwriting operator files, or exposing submitted media.
        fs::DirBuilder::new().mode(0o700).create(output)?;
        Operator::private_file(&output.join("report.txt"), Mailer::body(config, id, report, review).as_bytes())?;
        for (index, evidence) in report.submission.evidence.iter().enumerate() {
            let filename = format!("{:02}-{}", index + 1, evidence.id);
            match &evidence.content {
                ReportedContent::Text(text) => Operator::private_file(&output.join(format!("{filename}.txt")), text.as_bytes())?,
                ReportedContent::Media(media) => {
                    let extension = match image::guess_format(&media.bytes) {
                        Ok(image::ImageFormat::Jpeg) => "jpg",
                        Ok(image::ImageFormat::Png) => "png",
                        Ok(image::ImageFormat::Gif) => "gif",
                        Ok(image::ImageFormat::WebP) => "webp",
                        _ if media.bytes.get(4..8) == Some(b"ftyp") => "mp4",
                        _ => "bin",
                    };
                    Operator::private_file(&output.join(format!("{filename}.{extension}")), &media.bytes)?;
                }
            }
        }
        Ok(())
    }

    fn private_file(path: &Path, bytes: &[u8]) -> Result<(), Failure> {
        let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    }

    fn printable(value: &str) -> String {
        value.chars().filter(|character| !character.is_control() || matches!(character, '\n' | '\t')).collect()
    }

    fn private_directory(path: &Path) -> Result<(), Failure> {
        fs::create_dir_all(path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
        Ok(())
    }

    fn atomic_json(path: &Path, value: &impl Serialize) -> Result<(), Failure> {
        let bytes = serde_json::to_vec(value)?;
        let temporary = path.with_extension(format!("{}.tmp", Id::random()));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        options.mode(0o600);
        let mut file = options.open(&temporary)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::rename(&temporary, path)?;
        if let Some(parent) = path.parent() {File::open(parent)?.sync_all()?;}
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
struct QueuedDecision {
    sequence: u64,
    decision: BanDecision,
}

struct CommandLock {
    _file: File,
}
impl CommandLock {
    fn acquire(directory: &Path) -> Result<Self, Failure> {
        Self::try_acquire(directory)?.ok_or_else(|| "Another command is being queued; retry after it completes.".into())
    }

    fn try_acquire(directory: &Path) -> Result<Option<Self>, Failure> {
        let file = OpenOptions::new().create(true).truncate(false).read(true).write(true)
            .mode(0o600).open(directory.join("commands.lock"))?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Self {_file: file})),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(std::fs::TryLockError::Error(error)) => Err(error.into()),
        }
    }
}

/// The state contains the authority secret and report content; keep it private.
#[derive(Serialize, Deserialize)]
struct Store {
    secret: Secret,
    air: air::Air,
    registry: Instance<BanRegistry>,
    reports: BTreeMap<Id, Instance<UserReport>>,
    emailed: BTreeSet<Id>,
    applied: BTreeSet<Id>,
    published: bool,
    #[serde(default)]
    reviews: BTreeMap<Id, ReviewSummary>,
}
impl Store {
    fn read(directory: &Path, config: &ModerationConfig) -> Result<Self, Failure> {
        let value: Self = serde_json::from_slice(&fs::read(directory.join("state.json"))?)?;
        if !value.secret.path().is_empty()
            || value.secret.name().to_string() != value.secret.public(None).public_key().to_string()
            || config.authority.is_some_and(|authority| authority != value.secret.name())
            || value.registry.location().contract != BanRegistry::id()
            || value.registry.location().instance != Id::hash(&(config.id, value.secret.name()))
            || value.registry.pending().is_none_or(|registry| {
                registry.moderation != config.id || registry.authority != value.secret.name()
            }) {
            return Err("The saved moderation identity or registry does not match this configuration and protocol. Check the configuration; older protocol state needs migration.".into());
        }
        Ok(value)
    }
    fn save(&self, directory: &Path) -> Result<(), Failure> {
        Operator::atomic_json(&directory.join("state.json"), self)
    }
}

struct ServerLock {
    _file: File,
}
impl ServerLock {
    fn acquire(directory: &Path) -> Result<Self, Failure> {
        if !directory.join("state.json").is_file() {return Err("Run init before serve.".into());}
        let file = OpenOptions::new().create(true).truncate(false).read(true).write(true)
            .mode(0o600).open(directory.join("serve.lock"))?;
        match file.try_lock() {
            Ok(()) => Ok(Self {_file: file}),
            Err(std::fs::TryLockError::WouldBlock) => Err("Another moderation service is using this state directory.".into()),
            Err(std::fs::TryLockError::Error(error)) => Err(error.into()),
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Route {Account(RequestType), Registry, Report(Id)}

struct Engine {
    directory: PathBuf,
    state: Store,
    resolver: DefaultResolver,
    client: Client,
    streams: HashMap<Route, Responses>,
    mailer: Mailer,
    retry: HashMap<Id, Instant>,
    reviewer: Arc<Mutex<ReportReviewer>>,
    reviewing: Option<(Id, tokio::task::JoinHandle<ReviewSummary>)>,
    mailing: Option<(Id, tokio::task::JoinHandle<Result<(), ()>>)>,
    next_mail: Instant,
}
impl Engine {
    async fn open(directory: PathBuf, mailer: Mailer) -> Result<Self, Failure> {
        let state = Store::read(&directory, &mailer.config.moderation)?;
        let mut resolver = DefaultResolver::default();
        let identity = resolver.resolve(mailer.config.server, None).await;
        let client = Client::new((*identity).clone(), "wss").await?;
        let mut engine = Engine {directory, state, resolver, client, streams: HashMap::new(), mailer, retry: HashMap::new(),
            reviewer: Arc::new(Mutex::new(ReportReviewer::default())), reviewing: None, mailing: None, next_mail: Instant::now()};
        for (route, request) in engine.state.air.start() {
            engine.send(Route::Account(route), request).await;
        }
        let request = engine.state.registry.start();
        engine.send(Route::Registry, request).await;
        let requests: Vec<_> = engine.state.reports.iter_mut().map(|(id, report)| (Route::Report(*id), report.start())).collect();
        for (route, request) in requests {engine.send(route, request).await;}
        engine.state.save(&engine.directory)?;
        Ok(engine)
    }

    async fn send(&mut self, route: Route, request: Request) {
        self.streams.insert(route, self.client.send(request).await);
    }

    async fn run(&mut self) -> Result<(), Failure> {
        println!("{} moderation service is running as {}. Reports and appeals are forwarded to {}.", self.mailer.config.moderation.app_name, self.state.secret.name(), self.mailer.config.moderation.recipient);
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        loop {
            let response = {
                let mut pending: FuturesUnordered<_> = self.streams.iter_mut()
                    .map(|(route, stream)| async move {(*route, stream.recv().await)}).collect();
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {self.state.save(&self.directory)?; return Ok(());}
                    _ = terminate.recv() => {self.state.save(&self.directory)?; return Ok(());}
                    _ = tick.tick() => None,
                    response = pending.next(), if !pending.is_empty() => response,
                }
            };
            if let Some((route, response)) = response {
                let response = response.map_err(|_| "AIR transport closed. Restart the service to reconnect; queued state is retained.")?;
                if !matches!(response, Response::Read(_, None)) {self.streams.remove(&route);}
                match route {
                    Route::Account(route) => {
                        if let Some(location) = self.state.air.response(&mut self.resolver, route, response).await {
                            self.receive(location).await?;
                        }
                    }
                    Route::Registry => {self.state.registry.response(&mut self.resolver, response).await;}
                    Route::Report(id) => {
                        if let Some(report) = self.state.reports.get_mut(&id) {
                            report.response(&mut self.resolver, response).await;
                        }
                    }
                }
                self.state.save(&self.directory)?;
            }
            self.decisions()?;
            self.publish().await?;
            self.review().await?;
            self.forward().await?;
            self.flush().await?;
        }
    }

    async fn receive(&mut self, location: Location) -> Result<(), Failure> {
        if location.server != self.mailer.config.server || location.contract != UserReport::id() {return Ok(());}
        let id = Id::hash(&location);
        if self.state.reports.contains_key(&id) {return Ok(());}
        let mut report = Instance::<UserReport>::receive(self.state.secret.clone(), location)?;
        let request = report.start();
        self.state.reports.insert(id, report);
        self.state.save(&self.directory)?;
        self.send(Route::Report(id), request).await;
        Ok(())
    }

    fn decisions(&mut self) -> Result<(), Failure> {
        let Some(_lock) = CommandLock::try_acquire(&self.directory)? else {return Ok(());};
        let commands = self.directory.join("commands");
        let mut pending = Vec::new();
        for file in fs::read_dir(commands)? {
            let path = file?.path();
            if path.extension().and_then(|value| value.to_str()) != Some("json") {continue;}
            let Some(id) = path.file_stem().and_then(|value| value.to_str()).and_then(|value| value.parse::<Id>().ok()) else {continue;};
            let queued: QueuedDecision = serde_json::from_slice(&fs::read(&path)?)?;
            pending.push((queued.sequence, id, path, queued.decision));
        }
        pending.sort_by_key(|(sequence, id, _, _)| (*sequence, *id));
        for (_, id, path, decision) in pending {
            if !self.state.applied.contains(&id) {
                let revision = self.state.registry.pending().ok_or("The registry has no state.")?
                    .revision.checked_add(1).ok_or("Moderation revision exhausted.")?;
                self.state.registry.send(BanAction {revision, decision}).map_err(|error| -> Failure {error.into()})?;
                self.state.applied.insert(id);
                self.state.save(&self.directory)?;
                println!("Decision {id} queued for AIR confirmation.");
            }
            fs::remove_file(path)?;
        }
        Ok(())
    }

    async fn publish(&mut self) -> Result<(), Failure> {
        if !self.state.published && self.state.registry.confirmed().is_some() {
            self.state.air.share(&mut self.resolver, BanRegistry::mailbox(self.mailer.config.moderation.id).name(), *self.state.registry.location()).await;
            self.state.published = true;
            self.state.save(&self.directory)?;
        }
        Ok(())
    }

    async fn review(&mut self) -> Result<(), Failure> {
        if self.reviewing.as_ref().is_some_and(|(_, task)| task.is_finished()) {
            let (id, task) = self.reviewing.take().expect("A finished review task exists");
            let summary = task.await.unwrap_or_else(|_| ReviewSummary::incomplete("The server check could not finish. Manual review is required."));
            self.state.reviews.insert(id, summary);
            self.state.save(&self.directory)?;
            println!("Automated review recorded for submission {id}; no ban decision was made.");
        }
        if self.reviewing.is_none() {
            let next = self.state.reports.iter().filter_map(|(id, instance)| {
                if self.state.reviews.contains_key(id) {return None;}
                instance.confirmed().filter(|report| report.valid(self.mailer.config.moderation.id, self.state.secret.name()))
                    .map(|report| (*id, report.clone()))
            }).min_by_key(|(_, report)| report.submitted);
            if let Some((id, report)) = next {
                let reviewer = self.reviewer.clone();
                self.reviewing = Some((id, tokio::task::spawn_blocking(move || {
                    // The standalone report contains only the user's explicit
                    // evidence snapshot. This worker has no AIR client or URLs.
                    match reviewer.lock() {
                        Ok(mut reviewer) => reviewer.review(&report),
                        Err(_) => ReviewSummary::incomplete("The server check is unavailable. Manual review is required."),
                    }
                })));
            }
        }
        Ok(())
    }

    async fn forward(&mut self) -> Result<(), Failure> {
        if self.mailing.as_ref().is_some_and(|(_, task)| task.is_finished()) {
            let (id, task) = self.mailing.take().expect("A finished email task exists");
            if matches!(task.await, Ok(Ok(()))) {
                self.state.emailed.insert(id);
                self.state.save(&self.directory)?;
                self.retry.remove(&id);
                println!("Submission {id} forwarded to the moderation inbox.");
            } else {
                // Provider errors may contain credentials or report text.
                eprintln!("Email delivery failed for submission {id}; retrying in 60 seconds.");
                self.retry.insert(id, Instant::now() + Duration::from_secs(60));
            }
        }
        let moderator = self.state.secret.name();
        if self.mailing.is_none() && Instant::now() >= self.next_mail {
            let next = self.state.reports.iter().filter_map(|(id, instance)| {
                if self.state.emailed.contains(id) || self.retry.get(id).is_some_and(|retry| *retry > Instant::now()) {return None;}
                let review = self.state.reviews.get(id)?;
                instance.confirmed().filter(|report| report.valid(self.mailer.config.moderation.id, moderator))
                    .map(|report| (*id, report.clone(), review.clone()))
            }).min_by_key(|(_, report, _)| report.submitted);
            if let Some((id, report, review)) = next {
                let mailer = self.mailer.clone();
                self.next_mail = Instant::now() + Duration::from_secs(1);
                self.mailing = Some((id, tokio::spawn(async move {
                    mailer.send(id, &report, &review).await.map_err(|_| ())
                })));
            }
        }
        // Also recover after a crash between saving email acceptance and queuing acknowledgement.
        let mut acknowledged = false;
        for id in &self.state.emailed {
            if let Some(report) = self.state.reports.get_mut(id)
                && report.pending().is_some_and(|report| {
                    report.valid(self.mailer.config.moderation.id, moderator) && !report.received
                }) {
                report.send(ReportAction::Received).map_err(|error| -> Failure {error.into()})?;
                acknowledged = true;
            }
        }
        if acknowledged {self.state.save(&self.directory)?;}
        Ok(())
    }

    async fn flush(&mut self) -> Result<(), Failure> {
        let mut requests: Vec<_> = self.state.air.requests().into_iter()
            .map(|(route, request)| (Route::Account(route), request)).collect();
        if let Some(request) = self.state.registry.request() {requests.push((Route::Registry, request));}
        for (id, report) in &mut self.state.reports {
            if let Some(request) = report.request() {requests.push((Route::Report(*id), request));}
        }
        if !requests.is_empty() {
            for (route, request) in requests {self.send(route, request).await;}
            self.state.save(&self.directory)?;
        }
        Ok(())
    }
}

#[derive(Clone)]
struct Mailer {
    config: ServiceConfig,
    recipient: Mailbox,
    transport: MailTransport,
    from: Mailbox,
}

#[derive(Clone)]
enum MailTransport {
    Smtp(AsyncSmtpTransport<Tokio1Executor>),
    Ses(aws_sdk_sesv2::Client),
}

impl Mailer {
    async fn configured(config: ServiceConfig) -> Result<Self, Failure> {
        let recipient = config.moderation.recipient.parse()?;
        let from = config.env("MAIL_FROM").or_else(|_| config.env("SMTP_FROM"))
            .map_err(|_| format!("Set {} to a verified sending address.", config.variable("MAIL_FROM")))?.parse()?;
        match config.env("MAIL_TRANSPORT").as_deref().unwrap_or("smtp") {
            "ses" => {
                // The default provider uses the host's IAM role; no SMTP key is needed.
                let aws = aws_config::load_defaults(aws_config::BehaviorVersion::latest()).await;
                if aws.region().is_none() {return Err("Set AWS_REGION to the SES identity's region.".into());}
                return Ok(Mailer {transport: MailTransport::Ses(aws_sdk_sesv2::Client::new(&aws)), from, recipient, config});
            }
            "smtp" => {},
            _ => return Err(format!("{} must be ses or smtp.", config.variable("MAIL_TRANSPORT")).into()),
        }
        let host = config.env("SMTP_HOST").map_err(|_| format!("Set {} before starting the service.", config.variable("SMTP_HOST")))?;
        let mut builder = match config.env("SMTP_SECURITY").as_deref().unwrap_or("tls") {
            "tls" => AsyncSmtpTransport::<Tokio1Executor>::relay(&host)?,
            "starttls" => AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&host)?,
            _ => return Err(format!("{} must be tls or starttls; unencrypted SMTP is disabled.", config.variable("SMTP_SECURITY")).into()),
        };
        if let Ok(port) = config.env("SMTP_PORT") {builder = builder.port(port.parse()?);}
        match (config.env("SMTP_USERNAME"), config.env("SMTP_PASSWORD")) {
            (Ok(username), Ok(password)) if !username.is_empty() && !password.is_empty() => {
                builder = builder.credentials(Credentials::new(username, password));
            }
            (Err(_), Err(_)) => {},
            _ => return Err("Set both SMTP username and password, or omit both for a trusted TLS relay.".into()),
        }
        Ok(Mailer {transport: MailTransport::Smtp(builder.timeout(Some(Duration::from_secs(30))).build()), from, recipient, config})
    }

    fn body(config: &ServiceConfig, id: Id, report: &UserReport, review: Option<&ReviewSummary>) -> String {
        let mut body = format!("{} moderation submission\nReference: {id}\nKind: {:?}\nReporter AirName: {}\nSubject AirName: {}\nSubmitted timestamp (nanoseconds): {}\n\nReason:\n{}\n\nDetails:\n{}\n\n",
            config.moderation.app_name, report.submission.kind, report.reporter, report.submission.subject, report.submitted,
            report.submission.reason, report.submission.details);
        if report.submission.evidence.is_empty() {
            body.push_str("Message content and media are not included. Review the reporter's explanation manually before making a moderation decision.\n");
            return body;
        }
        body.push_str("Explicitly selected evidence:\n");
        for (index, evidence) in report.submission.evidence.iter().enumerate() {
            body.push_str(&format!("\nItem {} — message {}\nReported author (reporter's claim): {}\nReported timestamp (nanoseconds): {}\n",
                index + 1, evidence.id, evidence.author, evidence.timestamp));
            match &evidence.content {
                ReportedContent::Text(text) => {
                    body.push_str("Selected message text:\n");
                    body.push_str(text);
                    body.push('\n');
                }
                ReportedContent::Media(media) => body.push_str(&format!(
                    "Selected {:?}: {} bytes. Media remains in the private service store; use export-report to inspect this item.\n", media.kind, media.bytes.len(),
                )),
            }
        }
        body.push_str("\nAutomated review of selected evidence only:\n");
        body.push_str(&review.map(ReviewSummary::description).unwrap_or_else(|| "Queued; no automated result yet.".into()));
        body.push_str("\n\nThe report is an allegation. Submitted snapshots do not independently prove who originally sent the content; automated flags are not a ban decision. Report reason/details are not treated as evidence authored by the reported user. Review the case before making a manual ban decision. No other conversation history, room access, media URLs, or media email attachments were included.\n");
        body
    }

    async fn send(&self, id: Id, report: &UserReport, review: &ReviewSummary) -> Result<(), Failure> {
        let kind = if report.submission.kind == ReportKind::Appeal {"appeal"} else {"report"};
        let message = Message::builder().from(self.from.clone()).to(self.recipient.clone())
            .subject(format!("{} {kind} [{id}]", self.config.moderation.app_name))
            .message_id(Some(format!("{}-{id}@{}", self.config.binary_name, self.config.message_id_domain)))
            .header(ContentType::TEXT_PLAIN).body(Mailer::body(&self.config, id, report, Some(review)))?;
        match &self.transport {
            MailTransport::Smtp(transport) => {transport.send(message).await?;}
            MailTransport::Ses(client) => {
                use aws_sdk_sesv2::{primitives::Blob, types::{Destination, EmailContent, RawMessage}};
                let content = EmailContent::builder().raw(
                    RawMessage::builder().data(Blob::new(message.formatted())).build()?
                ).build();
                tokio::time::timeout(Duration::from_secs(30), client.send_email()
                    .from_email_address(self.from.email.to_string())
                    .destination(Destination::builder().to_addresses(self.recipient.email.to_string()).build())
                    .content(content).send()).await??;
            }
        }
        Ok(())
    }
}
