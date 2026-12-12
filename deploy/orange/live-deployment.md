> Historical deployment record. Commands below reflect their original source layout; use [the current deployment guide](README.md) for the shared tooling paths.

# Orange AWS deployment record

**The moderation service is live, and report delivery has been verified.**
A synthetic report received a signed service acknowledgment and reached
`ella@orange.me`; the recipient confirmed it arrived in **Spam**. The service
uses the retained identity below. Orange's local Cargo configuration now includes
that public AirName. Both `cargo check` and
`cargo build --offline --bin orange` passed, producing the configured Mac
executable; previously installed app binaries still need an update.

An initial encrypted state snapshot is complete. Domain DKIM verification remains
pending; its exact DNS records are listed below.

## Resources

| Setting | Value |
| --- | --- |
| AWS account | `173652135802` |
| Region | `us-east-2` (Ohio) |
| CloudFormation stack | `orange-moderation` |
| EC2 host | `i-01bcb1e518af36446` |
| Retained encrypted state volume | `vol-072969e069f898ab4` |
| Private source bucket | `orange-moderation-sourcebucket-osqimfesyytf` |
| Private ECR repository | `orange-moderation-repository-3ypxr7posti7` |
| ECR URI | `173652135802.dkr.ecr.us-east-2.amazonaws.com/orange-moderation-repository-3ypxr7posti7` |
| CodeBuild project | `ImageBuild-ExNmtlFj5XQt` |
| Runtime CloudWatch log group | `orange-moderation-ServiceLogs-rLzQ58FZqguh` |
| SES sender and recipient | `ella@orange.me` |
| SES status at setup | Email identity verified; sandbox, 200 messages per rolling 24 hours and 1 message/second |
| Deployed image digest | `sha256:7847ae71bf957c098cf3ecdb5ef0c81c12bea667ebb59cd6035f5ea0ba481ca1` (build 2, runtime PAM update applied) |
| Public moderator AirName | `02dc77140754b3e1780afc6c28a547b9a56e9020761bfb3f81b19e4dd26e4eef0a` |
| Initial encrypted state snapshot | `snap-05b25f577c2be65c6` — completed (100%); manual snapshot only |

These identifiers are not credentials. The moderator private key and report
evidence belong in the encrypted state volume and its private backups. Preserve
the same identity through image updates and server replacement.

## Sign in and open the server shell

The easiest route uses your browser and requires no CLI or plugin installation:

1. Sign in to AWS account `173652135802` and open the
   [Orange moderation EC2 host](https://us-east-2.console.aws.amazon.com/ec2/home?region=us-east-2#InstanceDetails:instanceId=i-01bcb1e518af36446).
2. Choose **Connect → Session Manager → Connect**.
3. Paste the `sudo docker exec` commands below into the browser's server shell.
   Use `exit` to close the session.

The host has no inbound ports or SSH key; Session Manager authenticates the
connection. The [AWS session instructions](https://docs.aws.amazon.com/systems-manager/latest/userguide/session-manager-working-with-sessions-start.html)
cover both browser and CLI access.

### Optional: connect from your terminal

For the CLI route, use an AWS CLI v2 version that supports browser sign-in and
install the
[Session Manager plugin](https://docs.aws.amazon.com/systems-manager/latest/userguide/session-manager-working-with-install-plugin.html).
The named profile below is an example local profile; browser sign-in creates or
updates it without copying access keys into this document. Select account
`173652135802` during sign-in. AWS documents this flow in
[CLI browser sign-in](https://docs.aws.amazon.com/cli/latest/userguide/cli-configure-sign-in.html).

Run on your computer:

```sh
aws login --profile orange-moderation --region us-east-2
aws sts get-caller-identity --profile orange-moderation --query Account --output text
```

The account output must be `173652135802`. Then open the host:

```sh
aws ssm start-session --profile orange-moderation --region us-east-2 --target i-01bcb1e518af36446
```

Run the remaining Docker commands **inside the browser or CLI server shell**.
Use `exit` to close the shell.

## Verification and current status

The host bootstrap and CloudFormation update completed. The actual Linux image
is running, the retained moderator identity and signed registry are available,
and the report path was tested through AIR and SES. The synthetic case reference
is `666d5a3f6fbdca08ee787ba6f870a7f1f586ee40a4bfae31961edb14166eff8a`.
Its signed acknowledgment and email arrival were verified; inbox placement was
not successful because the email arrived in Spam.

The initial SES authorization failure was corrected by granting
`ses:SendRawEmail` alongside `ses:SendEmail`, retaining the same sender, recipient,
and identity restrictions. The service uses raw MIME through SESv2.

Observed runtime memory after the synthetic report was approximately 68 MiB.
This is not a measurement of peak image/video review memory or sustained load.
The service was stopped for a consistent snapshot and restarted afterward. The
final post-backup health check passed: systemd is active, Docker is running
since `2026-11-28T21:27:03Z`, and the confirmed ban registry is revision 0 with
no bans. Runtime `libpam0g` is `1.5.2-6+deb12u3`.
Snapshot `snap-05b25f577c2be65c6` is encrypted and completed. Scheduled backups
have not been configured.

The configured Mac binary built successfully offline in 1 minute 54 seconds.
The build retained the existing `block` future-compatibility and debug linker
unwind-section warnings; neither prevented this build.

The deployed image includes the available PAM security update. Five HIGH Debian
package scanner findings remain without a Bookworm fix at the deployment review.
The affected operations and relevant runtime restrictions are recorded in
[Runtime vulnerability findings](./vulnerability-findings.md). Those assessments
do not mean the affected packages are patched or prove exploitation impossible.

To check the service now, run inside the SSM shell:

```sh
sudo test -f /etc/orange-moderation/bootstrap-ready && echo 'Host bootstrap ready'
sudo systemctl status orange-moderation --no-pager
sudo docker exec orange-moderation orange-moderation bans
```

To inspect recent runtime logs from your computer:

```sh
aws logs tail orange-moderation-ServiceLogs-rLzQ58FZqguh --profile orange-moderation --region us-east-2 --since 1h
```

## Pending domain DKIM records

The SES email identity `ella@orange.me` is **SUCCESS** in Ohio. The separate
`orange.me` domain identity remains **PENDING**. No DNS changes have been made by
this deployment. To finish the pending domain verification, add these three
**CNAME** records in Namecheap for `orange.me`:

| Host (Namecheap adds `.orange.me`) | Value |
| --- | --- |
| `dqxfettoii67oks36hoshj2jqypsg3zi._domainkey` | `dqxfettoii67oks36hoshj2jqypsg3zi.dkim.amazonses.com` |
| `bm5r2haxmmqe3gbu3qssm5notbecpiru._domainkey` | `bm5r2haxmmqe3gbu3qssm5notbecpiru.dkim.amazonses.com` |
| `gdwun7swacitg4b2j2bhpf4y6pnop5iu._domainkey` | `gdwun7swacitg4b2j2bhpf4y6pnop5iu.dkim.amazonses.com` |

After adding them, wait for SES to show successful domain/DKIM verification and
check that DKIM signing is enabled for the separately verified `ella@orange.me`
identity too. Then send another clearly labeled synthetic report. Missing domain
DKIM may contribute to spam placement; enabling it cannot guarantee delivery to
Inbox. Continue checking Spam while monitoring report delivery. See
[AWS DKIM authentication](https://docs.aws.amazon.com/ses/latest/dg/send-email-authentication-dkim.html)
and [identity override troubleshooting](https://docs.aws.amazon.com/ses/latest/dg/troubleshoot-dkim.html).

## Read a report

Each report email includes a case reference and the **subject AirName**. The
subject is the person reported; the reporter AirName is the person who submitted
it. Appeals use the same inbox. To list received cases:

```sh
sudo docker exec orange-moderation orange-moderation reports
```

Replace `CASE_REFERENCE` below with the reference from the email or list:

```sh
sudo docker exec orange-moderation orange-moderation report CASE_REFERENCE
```

This shows the reason, details, explicitly selected text, attachment information,
and automatic screening results. Normal conversation content is not fetched.
Media is kept privately on the server, not attached to the email. To create a
private export of only that case's submitted evidence:

```sh
sudo docker exec orange-moderation orange-moderation export-report CASE_REFERENCE /var/lib/orange-moderation/review-CASE_REFERENCE
```

Replace both occurrences of `CASE_REFERENCE`. The output directory must not
already exist. It contains the case summary and selected evidence, not the
moderator key. Inspect or retrieve that case directory through your approved
private admin workflow; never share or download `state.json` as a case export.

Automatic screening helps you review the report; it never bans someone. The
submitted evidence is the reporter's copy, so verify context and the subject
AirName before making a decision. A classifier flag is not proof of a violation.

## Ban an AirName from Orange messaging

Replace `SUBJECT_AIRNAME` with the reported person's exact AirName. Supply a clear
reason of 1–500 characters; Orange shows this reason to that person.

```sh
sudo docker exec orange-moderation orange-moderation ban SUBJECT_AIRNAME "Reason for the messaging ban"
sudo docker exec orange-moderation orange-moderation bans
```

The first command queues your decision. It does not mean the ban is confirmed
yet. Run `bans` again until the AirName appears in the **confirmed** ban list and
the queued/pending change has cleared. The running service signs and publishes
the updated registry over AIR; it must remain online to process queued commands.

Configured Orange builds read this registry. A banned person can still use the
rest of the app, but messaging shows the ban and appeal guidance. Builds that
were distributed without this moderation setup need an app update.

## Remove a ban after review or appeal

```sh
sudo docker exec orange-moderation orange-moderation unban SUBJECT_AIRNAME
sudo docker exec orange-moderation orange-moderation bans
```

Check again until the confirmed list no longer contains that AirName. The
appeal email itself does not change a ban; you make and confirm this decision.

## App configuration

The existing `[env]` section in
`/Users/ellamae/ramp/orange/.cargo/config.toml` now contains this public AirName;
the existing GIPHY setting is preserved:

```toml
ORANGE_MODERATOR_AIRNAME = "02dc77140754b3e1780afc6c28a547b9a56e9020761bfb3f81b19e4dd26e4eef0a"
```

Rebuild Orange from its project directory. Cargo tracks this compile-time value;
an already-installed binary will not discover it automatically. This setting
contains only the public identity, never the service's secret or AWS credentials.

## Keep the service healthy

Review outstanding reports and inbox delivery regularly. SES currently permits
200 emails per rolling day; failed deliveries are retried, and a case is only
acknowledged after the provider accepts its notification. Provider acceptance
does not prove inbox delivery. Request a higher SES quota when needed.

Monitor service restarts, memory, and disk space. Historical report evidence is
currently retained in the service state; the per-report size limit does not cap
total history. Keep encrypted, private state backups and retain the same moderator
identity. Detailed image update and state recovery steps are in `README.md` in
this directory.
