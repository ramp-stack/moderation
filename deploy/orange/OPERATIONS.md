# Orange moderation service

The executable and runtime live in the shared `moderation` crate. This directory
retains Orange's deployment settings and records; it is no longer a Rust package.
Orange supplies its ID, moderator AirName and report email through `App::moderation()`
in `src/lib.rs`. Export that configuration with `Orange::moderation().unwrap().export(path)`
(with `chk::App` in scope) for the shared executable.

The new app-ID protocol is incompatible with the previously deployed scope-based
contracts and state. Migrate existing state and clients before rollout. This source
change does not deploy, reset or migrate the current service.

This Linux/macOS service receives explicit in-app reports and appeals over AIR,
forwards them to **ella@orange.me**, and publishes operator-approved messaging
bans. Reports from updated Orange builds contain the reporter's AirName, subject
AirName, selected reason, and reporter-written details. Reporting from a message
does not attach its text, media, attachments, or message metadata. Profile reports
and appeals also contain no conversation content. Conversation history, room
access, room keys, other members, and media URLs are not included. The server
never downloads media from a reported URL or fetches the rest of a conversation.

Updated apps submit an empty evidence vector. The new report schema still supports
up to 10 explicitly attached items with an 8 MiB total raw evidence limit. The server
retains its bundled classifier for those submitted copies only. New reports
without evidence require human review of the reporter's explanation, not a
message-content scan. Normal on-device filtering is unchanged. Automated results
never add an AirName to the ban list.

The service uses a dedicated AIR identity. Keep its secret on the service host;
only its public AirName goes into Orange. A transport server or APNs deployment
identity is not a substitute for this identity.

## Configure and start

From the RAMP workspace, build the shared executable and use the exported JSON:

```sh
cargo build --manifest-path moderation/Cargo.toml --release --features server --bin moderation
export ORANGE_MODERATION_DIR=/var/lib/orange-moderation
moderation/target/release/moderation --config /tmp/orange-moderation.json --env-prefix ORANGE init
```

`init` requires an export with `authority: None` and creates local state and prints `ORANGE_MODERATOR_AIRNAME=...`. It does not
connect to AIR or send email. Back up the complete state directory securely.
Do not reinitialize or change the authority to get a clean inbox: existing
clients must continue trusting the same identity.

Set that printed public value in Orange's build environment and rebuild the app:

```sh
export ORANGE_MODERATOR_AIRNAME=YOUR_PRINTED_PUBLIC_AIRNAME
cargo build --manifest-path orange/Cargo.toml
```

Export the configuration again after setting the moderator AirName.

Configure the service host using `.env.example` as a reference. The executable
reads process environment variables; it does not automatically source `.env`.
Use `ORANGE_MAIL_TRANSPORT=ses`, `AWS_REGION=us-east-2`, and
`ORANGE_MAIL_FROM=ella@orange.me` on AWS. The official AWS SDK uses its standard
credential provider chain, including an EC2 instance role. No SMTP password or
long-lived AWS access key is needed on a host with the appropriate role.

### Amazon SES (Ohio)

Verify the existing `ella@orange.me` email identity in SES in **us-east-2** using its
verification email before sending. This needs no new mailbox or domain DNS
changes. A verified `orange.me` domain identity also works. The recommended SES
API transport does not need SMTP credentials.

Attach a least-privilege role with `ses:SendEmail` and `ses:SendRawEmail` to the service host. The
[shared SES policy template](../ses-api-policy.json) restricts
the sender and recipient; fill its placeholders with Orange's account, region,
verified SES identity, and `ella@orange.me` for both addresses. The service calls SESv2 `SendEmail`
with a raw MIME message, preserving the existing report format. The
[SESv2 operation-to-permission mapping](https://docs.aws.amazon.com/service-authorization/latest/reference/list_sesv2.html)
includes `ses:SendRawEmail` for this operation; allowing only `ses:SendEmail`
does not cover the raw-message path. Keep IMDSv2
tokens required on EC2. A Docker bridge requires the instance metadata response
hop limit to allow the extra network hop; a native systemd process does not.

The destination is fixed to the existing `ella@orange.me` inbox. In SES sandbox
mode, the recipient must also be verified; verifying this email identity covers
both sender and recipient. Check quotas and request production
access for sustained operation. Successful SMTP acceptance does not guarantee
inbox delivery; monitor SES bounces and the destination inbox.

The service needs no other SES or AWS console permissions. Set up the role,
host, verified identity, and monitoring before calling it operational.

For an existing SMTP host, set `ORANGE_MAIL_TRANSPORT=smtp`,
`ORANGE_SMTP_HOST=email-smtp.us-east-2.amazonaws.com`, and the region-specific
`ORANGE_SMTP_USERNAME`/`ORANGE_SMTP_PASSWORD`. `ORANGE_MAIL_FROM` is also used
for SMTP; the old `ORANGE_SMTP_FROM` remains supported. SMTP defaults to TLS
port 465; `ORANGE_SMTP_SECURITY=starttls` requires STARTTLS on port 587.
Certificate verification is always enabled. Store credentials only on the
host. The [shared SMTP policy template](../ses-send-policy.json)
limits the SMTP principal. Omit both
credentials only for an authenticated-by-host trusted TLS relay.

```sh
moderation/target/release/moderation --config /tmp/orange-moderation.json --env-prefix ORANGE serve
```

Run one service process for a state directory, under a process supervisor that
restarts it after transport failure. An operating-system lock on `serve.lock`
prevents concurrent writers and is released automatically when the process
exits, including after a crash. The lock file itself remains in place and must
not be deleted while the service is running. SIGINT and SIGTERM save the latest
state before exit. The directory is private (`0700`) and state
files are private (`0600`); state contains the authority key and report content.
Deploy behind your normal host access controls and use encrypted backups.

The service publishes its initial empty ban registry after AIR confirms it.
Configure and start it before distributing an app with its authority configured;
a fresh app loads that registry in the background and permits messaging unless
it has a confirmed ban for the current AirName. The rest of the app remains
usable. An app built without an authority displays an honest
"moderation unavailable" page for reports and appeals; it cannot receive bans.

## Review, ban, and appeal

After authenticating a report, the service forwards the reporter's reason and
details for human review. Reports from updated apps contain no message content
for automated classification. The reporter's explanation is not treated as
content authored by the reported person.

For older-client or stored reports with evidence, the service validates the
evidence limits, checks only the attached text/media on a background worker, and
saves the result. Each item receives **Flagged for human review**, **No classifier flag**,
or **Review incomplete**, with coverage details. English-focused language checks
and a sexual-imagery model can produce mistakes; audio, text inside images,
context, and original authorship are not independently verified. Unsupported,
corrupt, or over-budget content is marked incomplete, not safe. The reporter's
reason and details are not treated as content authored by the reported person.

The service emails the case to ella@orange.me. For reports without evidence, the
email contains no copied message content or media. Older-client reports with
evidence retain their selected text and automatic review summary; binary media
stays in the private service store rather than being attached to the email.
The service acknowledges a submission to the app only after SES or the SMTP
server accepts that notification.
"Received" means received by the moderation service, not reviewed by a human.
Email failures are retried. A crash between provider acceptance and saving progress
can duplicate an email; every email has a stable case reference in its subject
and body. SES can replace the MIME Message-ID during delivery.

### Exact operator workflow

Run these commands **on the server**, as the same operating-system user that runs
the service, with the same state directory. Replace `CASE_REFERENCE` with the
reference in the email and `AIRNAME` with the report's **Subject AirName**, not the
reporter's AirName. These commands queue a signed service decision; do not edit
the state JSON or add entries to an unrelated local text file.

```sh
export ORANGE_MODERATION_DIR=/var/lib/orange-moderation
cd /path/to/ramp

# List cases and read the selected text plus the automatic findings.
moderation/target/release/moderation --config /tmp/orange-moderation.json --env-prefix ORANGE reports
moderation/target/release/moderation --config /tmp/orange-moderation.json --env-prefix ORANGE report CASE_REFERENCE

# Export only this report's selected files for manual inspection.
# The destination must not already exist; its parent directory must exist.
moderation/target/release/moderation --config /tmp/orange-moderation.json --env-prefix ORANGE export-report CASE_REFERENCE /secure/cases/CASE_REFERENCE

# After reviewing the evidence and deciding a ban is appropriate:
moderation/target/release/moderation --config /tmp/orange-moderation.json --env-prefix ORANGE ban AIRNAME "Reason shown to the user"

# Check that the AirName appears under a CONFIRMED revision.
moderation/target/release/moderation --config /tmp/orange-moderation.json --env-prefix ORANGE bans

# If an appeal is accepted, remove the messaging ban:
moderation/target/release/moderation --config /tmp/orange-moderation.json --env-prefix ORANGE unban AIRNAME
moderation/target/release/moderation --config /tmp/orange-moderation.json --env-prefix ORANGE bans
```

`bans` distinguishes confirmed entries, decisions still waiting for AIR
confirmation, and commands that the service has not processed yet. Keep `serve`
running. A queued command is not a confirmed ban, and devices must receive the
confirmed update before their messaging controls change.

If you deployed the Docker example below, the container already has the correct
binary and state directory. On the AWS host, use these equivalent commands:

```sh
docker exec orange-moderation orange-moderation reports
docker exec orange-moderation orange-moderation report CASE_REFERENCE
docker exec orange-moderation orange-moderation ban AIRNAME "Reason shown to the user"
docker exec orange-moderation orange-moderation bans
docker exec orange-moderation orange-moderation unban AIRNAME
```

To inspect media in that setup, export into a new directory on the mounted private
state volume. This example makes an `exports` parent once, then creates a distinct
directory for the case:

```sh
docker exec orange-moderation mkdir -p -m 700 /var/lib/orange-moderation/exports
docker exec orange-moderation orange-moderation export-report CASE_REFERENCE /var/lib/orange-moderation/exports/CASE_REFERENCE
```

With the example bind mount, those files are available on the host under
`/secure/orange-moderation-state/exports/CASE_REFERENCE`. Keep that directory private.

Exports use a new `0700` directory and generated `0600` filenames. Only the
selected evidence is exported. Treat these files as private user report data.
The submitted sender and timestamp are reporter claims: the private report
authenticates who submitted the case, not who originally authored its copies.

`ban` and `unban` write commands to the private queue in a persisted sequence.
The operating-system command lock prevents concurrent operators from reversing
that order and is automatically released if a command is interrupted. Do not
delete `commands.lock` while commands or the service are running.
Decisions carry signed increasing revisions; clients reject repeated or older
decisions. Commands do not overwrite the
running service's state. The service signs the decision and queues it for AIR
confirmation. They do not ban anyone solely because a report exists or a report
count was reached. Review reports as allegations before taking action.

Appeals are a separate submission kind and remain available while messaging is
restricted. Review the appeal, then run `unban` if appropriate. Updated clients
observe the authenticated decision and restore sending when it arrives. The
public ban registry includes banned AirNames, ban times, and the reasons shown
to them, so do not put private report contents into a ban reason.

## Operational limits

- Offline devices use their last confirmed registry. A first installation with a
  configured moderator permits messaging while its first registry downloads;
  only a confirmed ban restricts messaging. Cached decisions cannot establish
  whether an unseen newer decision exists while offline.
- This controls official Orange clients. Older or modified clients can bypass
  client-side sending restrictions; AIR's encrypted transport does not enforce
  this app's ban list. A person can create a different AirName. Do not describe
  this as a transport-level or device-level ban.
- Report storage has no automatic retention/deletion job. Restrict access and
  establish a retention policy before operating at scale. AIR's report channel
  records and recipients' existing copies are not erased by a messaging ban.
- This service sends only explicit reports and appeals. It is not an online
  scanner for ordinary conversations and does not automatically delete media.
- Automated classification and email delivery run outside the AIR event loop.
  The service does not rewrite stored media on every idle polling tick.
- The shared ban/report contract schemas include the app moderation ID. Old
  `Orange.Moderation.*` contracts and service state require explicit migration;
  keep the deployed identity and reports intact until that migration is ready.
- Host monitoring, the SES role or SMTP credentials, final deployment, and a real delivery check
  are operator setup steps. Building this code does not perform them.

## Verification without live traffic

`cargo check --manifest-path moderation/Cargo.toml --features server` compiles the service. `--help`, `init`, `reports`, `report`, `export-report`, `bans`,
`ban`, and `unban` operate only on local state; use a temporary
`ORANGE_MODERATION_DIR` for probes. Only `serve` opens AIR/email connections.
Do not use production AirNames or real user report contents in local probes.
For a live setup check, use a fresh disposable reporter and subject, clearly
label the report as a setup test, and submit only synthetic text/media. Verify
the same reference in the service's `reports` output, the reporter's confirmed
`received` field, and the email delivered to `ella@orange.me`.

## Container deployment

Use the shared source packager from the workspace containing Orange and the
standalone moderation crate. It includes only the needed source, manifests,
model, and notice; local environment files, credentials, state, and build caches
are excluded. Build from its extracted archive:

```sh
python3 moderation/deploy/package-source.py \
  --config moderation/deploy/orange/config.json \
  --app-config /tmp/orange-moderation.json /tmp/orange-moderation-source.zip
mkdir /tmp/orange-moderation-source
unzip /tmp/orange-moderation-source.zip -d /tmp/orange-moderation-source
cd /tmp/orange-moderation-source
docker build -f moderation/deploy/Dockerfile \
  --build-arg SERVICE_BINARY=orange-moderation \
  --build-arg SERVICE_NAME=orange-moderation --build-arg APP_ENV_PREFIX=ORANGE \
  -t orange-moderation .
docker run --rm --env-file /secure/orange-moderation.env \
  -v /secure/orange-moderation-state:/var/lib/orange-moderation \
  orange-moderation init
docker run --name orange-moderation --restart unless-stopped \
  --env-file /secure/orange-moderation.env \
  -v /secure/orange-moderation-state:/var/lib/orange-moderation \
  orange-moderation serve
```

The runtime stage upgrades installed Debian packages before installing its CA
certificates. To refresh runtime security updates without recompiling Rust, use
the shared `Dockerfile.runtime-refresh` with an already verified, digest-pinned
service image. From the original source workspace:

```sh
docker build -f moderation/deploy/Dockerfile.runtime-refresh \
  --build-arg MODERATION_BASE_IMAGE=YOUR_ECR_IMAGE@sha256:VERIFIED_DIGEST \
  -t orange-moderation:runtime-refresh .
```

Scan the resulting image and use its new digest for deployment. Package updates
only address fixes available in Debian's configured repositories; they do not
guarantee a scan with no findings.

Prepare the mounted directory for UID/GID 10001 and protect it from other users.
It must persist across restarts and replacements. Do not run `init` again on an
existing deployment. Only one service may use the same identity/state directory;
do not horizontally scale this process. Network access is outbound AIR WebSocket
traffic and SES HTTPS (or optional SMTP); the service has no public HTTP listener or admin endpoint.
The image embeds the model and copies its license notice. `media2` builds its
FFmpeg libraries statically with external-library autodetection disabled; no
FFmpeg command-line program is invoked to review reports. The build image includes
the C compiler, make, pkg-config, NASM, libclang, and CMake needed by the native
media and AWS TLS dependencies. Verify the
Linux container build and runtime on the chosen AWS architecture before deployment;
the local compile/runtime checks were performed on macOS.
The container is a deployment recipe, not an already deployed service.
