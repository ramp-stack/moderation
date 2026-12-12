# Moderation service deployment

This tooling builds and hosts the shared `moderation` executable with exported app settings.
It creates one outbound-only SSM-managed EC2 host, retained encrypted state,
private build artifacts, and scoped SES permissions. Nothing here is deployed
by running the packaging or SSM-parameter generators.

The application owns its deployment configuration, moderator identity, mail
recipient, and live deployment records. This directory owns reusable tooling.

## Application configuration

Export the app's `App::moderation()` configuration
with `ModerationConfig::export(path)`. The shared executable reads this JSON; there is no
app-specific Rust service crate or protocol adapter. Keep infrastructure settings and deployment
records here, outside the app crate; Orange's are in [orange](orange/README.md).
A deployment JSON file supplies:

- `binary`: the Cargo binary name.
- `service_name`: stable container/systemd/resource name, e.g. `example-moderation`.
- `env_prefix`: the service's environment prefix, e.g. `EXAMPLE`.
- `region`: region containing the verified SES identity.
- `sender`, `sender_domain`: the verified service sender; the recipient comes from the app export.
- `buildspec_path`: the CodeBuild bootstrap path inside the source archive.
- `runtime_base_image`: optional app-owned immutable image URI for runtime-only updates.

Do not put credentials, AIR private keys, reports, or SMTP passwords in this file.
Retain service names, storage paths, and authority state during upgrades.

## Infrastructure

`infrastructure.json` retains its state volume, private source bucket and ECR
repository. It gives the runtime role SES access only for the configured sender
and recipient. No inbound ports or SSH access are opened. The host has temporary
IAM credentials, and needs no stored AWS access key. Use an authenticated CLI
session and an existing public subnet with outbound access.

Deploy with the app's values for `ServiceName`, `DeploymentRegion`, `SenderEmail`,
`RecipientEmail`, `SenderDomain`, and `BuildspecPath`, plus `VpcId` and `SubnetId`.
For replacement hosts, provide `ExistingStateVolumeId` and retain the existing
moderation identity. Do not run two hosts against one state volume.

The selected SES sender must be verified in that region. In SES sandbox mode,
the recipient must be verified too. Successful API delivery is not proof of
inbox delivery. EC2, storage, public IPv4, builds, and logging incur charges.

The standalone `ses-api-policy.json` and `ses-send-policy.json` are templates for
manual IAM/SMTP setups. Substitute their `${...}` placeholders before use. The
CloudFormation template already contains the equivalent parameterized API policy.

## Package and build

From the workspace containing both checkouts:

```sh
python3 moderation/deploy/package-source.py \
  --config moderation/deploy/APP/config.json \
  --app-config /tmp/app-moderation.json /tmp/moderation-source.zip
```

This writes only the shared crate's allowlisted source, lockfile, model, license inputs
and exported public app settings. It places the buildspec at the configured bootstrap path.
The destination must be
new and outside the source workspace. Inspect the archive and printed SHA256.
Upload it to the stack's private source bucket at `source/SERVICE_NAME.zip`, then
start the stack's CodeBuild project. Use the emitted immutable image digest for
installation. Review image scan findings before deployment.

Use this generated archive, extracted into an otherwise empty directory, for
local Docker builds too. The build requires `SERVICE_BINARY`, `SERVICE_NAME`, and
`APP_ENV_PREFIX` build arguments from its generated `deployment.json`. The image
retains the original binary name for operator commands; a generic entrypoint
sets the app's default state-directory environment variable.

## Install through SSM

```sh
python3 moderation/deploy/ssm-install.py \
  --config moderation/deploy/APP/config.json \
  --volume vol-REPLACE \
  --image ACCOUNT.dkr.ecr.REGION.amazonaws.com/REPOSITORY@sha256:DIGEST \
  --log-group RUNTIME_LOG_GROUP --output /tmp/install-parameters.json
```

Only the very first deployment should pass `--initialize-new-state`. The script
writes an SSM payload; it does not transmit or execute it. Review it, then send
it using `AWS-RunShellScript` to the intended instance. It requires the matching
bootstrap marker and exact state-volume ID, refuses unexpected filesystems or
existing mounts, preserves private file permissions, and stops the previous
service before starting the replacement. Existing identity/report data is never
reinitialized during a normal update.

`Dockerfile.runtime-refresh` updates Debian packages around an already-reviewed
image without rebuilding its binary. It requires the app's immutable
`MODERATION_BASE_IMAGE` build argument; it has no baked-in account or repository.
Keep chosen image references and deployment history with the app.
