use moderation::{ModerationConfig, service::{Failure, Operator, ServiceConfig}};

use std::{env, fs, path::PathBuf};

#[tokio::main]
async fn main() -> Result<(), Failure> {
    let mut arguments = env::args().skip(1);
    let mut config = None;
    let mut prefix = "MODERATION".to_string();
    let mut command = Vec::new();
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--config" => {
                config = Some(PathBuf::from(arguments.next().ok_or("--config requires a JSON path")?));
            }
            "--env-prefix" => {
                prefix = arguments.next().ok_or("--env-prefix requires a value")?;
            }
            "--help" | "-h" => {
                println!(concat!(
                    "moderation --config APP.json [--env-prefix PREFIX] COMMAND\n\n",
                    "Commands: init, serve, reports, report REFERENCE, ",
                    "export-report REFERENCE NEW_DIRECTORY, bans, ban AIRNAME REASON, unban AIRNAME\n\n",
                    "Export APP.json from the app's ModerationConfig. ",
                    "The prefix defaults to MODERATION; use it for _MODERATION_DIR, ",
                    "_MAIL_TRANSPORT, _MAIL_FROM and _SMTP_* environment settings. ",
                    "Keep signing keys and mail credentials on the server.",
                ));
                return Ok(());
            }
            _ => {
                command.push(argument);
                command.extend(arguments);
                break;
            }
        }
    }
    let path = config.ok_or("Supply --config with the JSON exported from App::moderation()")?;
    let moderation: ModerationConfig = serde_json::from_slice(&fs::read(path)?)?;
    let config = ServiceConfig::new(moderation, prefix)?;
    Operator::run(config, command).await
}
