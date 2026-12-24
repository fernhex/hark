use std::io::Write;
use std::process::ExitStatus;

use anyhow::Context;
use clap::Parser;
use hark::{helpers, notification::Notification, stream::TriggerScanner, Args, Config};
use tokio::io::AsyncReadExt;
use tokio::process::Command;

/// Send a notification for triggers that matched, printing a warning instead
/// of failing when a destination is unreachable
async fn notify_triggers(matched: Vec<String>, args: &Args, config: &Config) {
    if matched.is_empty() {
        return;
    }

    if let Err(err) = Notification::new(
        config,
        &args.profiles,
        args.name.as_deref(),
        "Trigger Detected".to_string(),
        matched.join(","),
    )
    .send_trigger()
    .await
    {
        eprintln!("hark: failed to send trigger notification: {err}");
    }
}

/// Forward a chunk of child output unchanged. Write errors (e.g. the reader of
/// our stdout went away) are ignored so the child keeps being drained and the
/// exit notification is still sent.
fn forward(mut out: impl Write, bytes: &[u8]) {
    let _ = out.write_all(bytes).and_then(|()| out.flush());
}

/// Notification title, message and the exit code hark should return.
/// A child killed by signal N exits with 128 + N, as a shell reports it.
fn exit_outcome(status: ExitStatus) -> (String, String, i32) {
    match status.code() {
        Some(0) => ("Process completed".to_string(), "Success".to_string(), 0),
        Some(code) => (
            "Process errored".to_string(),
            format!("Exited with code {code}"),
            code,
        ),
        None => {
            #[cfg(unix)]
            {
                use std::os::unix::process::ExitStatusExt;
                if let Some(signal) = status.signal() {
                    return (
                        "Process terminated".to_string(),
                        format!("Killed by signal {signal}"),
                        128 + signal,
                    );
                }
            }
            (
                "Process terminated".to_string(),
                "Killed by a signal".to_string(),
                1,
            )
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Parse the command line arguments
    let mut args = Args::parse();

    let config = helpers::get_app_config().await?;

    // clap guarantees at least one value for `run`
    let program = args.run.first().cloned().unwrap();
    let program_args = args.run.split_off(1);

    // Spawn the subprocess and pipe its stdout and stderr
    let mut child = Command::new(&program)
        .args(program_args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .with_context(|| format!("failed to spawn '{program}'"))?;

    let mut stdout = child.stdout.take().context("failed to capture stdout")?;
    let mut stderr = child.stderr.take().context("failed to capture stderr")?;

    let triggers = args.triggers.clone().unwrap_or_default();
    let mut stdout_scanner = TriggerScanner::new(triggers.clone());
    let mut stderr_scanner = TriggerScanner::new(triggers);

    let mut stdout_buf = [0u8; 8192];
    let mut stderr_buf = [0u8; 8192];
    let mut stdout_done = false;
    let mut stderr_done = false;

    // Read both streams until they close. Each chunk is forwarded to the
    // matching parent stream as soon as it arrives, before any trigger
    // notification is sent, so prompts without a newline show up at once
    while !(stdout_done && stderr_done) {
        let matched = tokio::select! {
            read = stdout.read(&mut stdout_buf), if !stdout_done => match read {
                Ok(0) => {
                    stdout_done = true;
                    continue;
                }
                Ok(n) => {
                    forward(std::io::stdout(), &stdout_buf[..n]);
                    stdout_scanner.feed(&stdout_buf[..n])
                }
                Err(err) => {
                    eprintln!("hark: failed to read child stdout: {err}");
                    stdout_done = true;
                    continue;
                }
            },
            read = stderr.read(&mut stderr_buf), if !stderr_done => match read {
                Ok(0) => {
                    stderr_done = true;
                    continue;
                }
                Ok(n) => {
                    forward(std::io::stderr(), &stderr_buf[..n]);
                    stderr_scanner.feed(&stderr_buf[..n])
                }
                Err(err) => {
                    eprintln!("hark: failed to read child stderr: {err}");
                    stderr_done = true;
                    continue;
                }
            },
        };

        notify_triggers(matched, &args, &config).await;
    }

    let status = child.wait().await.context("failed to wait on child")?;
    let (title, msg, exit_code) = exit_outcome(status);

    // Send the notification for the exit status; a failed notification should
    // not mask the child's exit code
    if let Err(err) = Notification::new(&config, &args.profiles, args.name.as_deref(), title, msg)
        .send()
        .await
    {
        eprintln!("hark: failed to send notification: {err}");
    }

    // Propagate the child's exit code to the caller
    std::process::exit(exit_code);
}
