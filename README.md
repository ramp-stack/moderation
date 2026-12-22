# Moderation

Shared moderation contracts, classifier assets, service runtime and deployment
tooling. This crate has no CHK, Orange, UI, or native application dependency.

## Features

- Default: AIR ban/report contracts and the app's `ModerationConfig`.
- `media-models`: pinned ONNX and Core ML models plus stable fingerprints for
  on-device verdict caches. `models::Models` supplies bytes and native package
  files; the consuming application handles playback and display.
- `server`: AIR report receiver, selected-evidence review, SES/SMTP forwarding,
  and manual ban/unban commands through `service::Operator`.

Apps provide a `ModerationConfig` with a stable app ID, app name, moderator AirName
and report recipient. Pelican-CHK apps register it through the existing `run!` setup
callback using `ctx.set_resource`. Apps without moderation omit that resource.
No app-specific scope type or server crate is needed.

The client API `ModerationConfig::initialize(identities)` activates saved report
contracts and resumes their AIR delivery for the supplied identities. Pelican-CHK
calls it for every saved account at startup and after account changes. Root builders
do not initialize reports, and this operation creates no new reports.

Export that exact configuration with `Orange::moderation().export(path)`.
The JSON contains public settings, never signing keys or
mail credentials. The shared executable reads it without linking any app or UI code:

```sh
cargo build --manifest-path moderation/Cargo.toml --release --features server --bin moderation
moderation/target/release/moderation --config /tmp/orange-moderation.json --env-prefix ORANGE init
moderation/target/release/moderation --config /tmp/orange-moderation.json --env-prefix ORANGE serve
```

Use `init` only for a new deployment with `authority: None`. It prints the new public
AirName; configure that in the app and export again. Keep the signing key and SMTP/SES
credentials on the server. The default environment prefix is `MODERATION`.
Distinct apps need distinct IDs and state directories. The server feature is only
needed for the Linux/macOS executable, not client apps.

This protocol replaces the old per-app contract types. AIR's shared contract IDs
identify the ban/report schemas; the app ID is part of each instance's signed initialization
and the derived discovery mailbox. Clients and services check both app ID and authority.
Existing scope-based service state and clients are incompatible: migrate them before
rollout. This change does not deploy, migrate, delete or reset existing state.

CHK owns the reporting/appeal pages, ban alerts and received-media UI integration.
Apps retain their own terms, branding, moderator identity, report recipient and
deployment settings. The shared deployment tooling lives in `deploy/` and takes
an application-owned configuration file.

Updated CHK apps send reports containing the reporter's and subject's AirNames,
the selected reason, and reporter-written details. They do not attach message
text, media, attachments, message metadata, or room access. Their evidence vector
is empty, so there is no message content for the service to classify. Normal
on-device filtering is unchanged.

Evidence support is retained in the new scoped report schema. For reports with
explicitly attached evidence, only those copies are screened on the service host; the service does
not fetch conversations. The existing sexual-imagery and abusive-text checks
assist human review and never automatically ban an AirName. The on-device gore
model does not change the deployed server's checks.

See [model notices](moderation/model-NOTICE.txt) for source, licensing and limits.
No ordinary message content is used to train these models by this code.
