# Moderation

Shared moderation contracts, classifier assets, service runtime and deployment
tooling. This crate has no CHK, Orange, UI, or native application dependency.

## Features

- Default: AIR ban/report contracts and app-owned `ModerationScope` identifiers.
- `media-models`: pinned ONNX and Core ML models plus stable fingerprints for
  on-device verdict caches. `models::Models` supplies bytes and native package
  files; the consuming application handles playback and display.
- `server`: AIR report receiver, selected-evidence review, SES/SMTP forwarding,
  and manual ban/unban commands through `service::Operator`.

An app's service wrapper supplies `ServiceConfig` and its `ModerationScope`.
Keep protocol identifiers, moderator identity and state storage stable across
updates. Different apps should supply distinct protocol scopes and state paths.
The server feature is intended for Linux/macOS hosts and is not needed by apps.

CHK owns the reporting/appeal pages, ban alerts and received-media UI integration.
Apps retain their own terms, branding, moderator identity, report recipient and
deployment settings. The shared deployment tooling lives in `deploy/` and takes
an application-owned configuration file.

Normal conversation content is not sent to this service. Only evidence explicitly
attached to a report is screened on the service host. Automated results assist
human review and never automatically ban an AirName. The server reviewer retains
its existing sexual-imagery and abusive-text checks; the additional on-device
gore model does not silently change the deployed server's checks.

See [model notices](moderation/model-NOTICE.txt) for source, licensing and limits.
No ordinary message content is used to train these models by this code.
