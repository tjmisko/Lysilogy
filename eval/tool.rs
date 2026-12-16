//! Running the command-line tools the harness leans on (Poppler, tar, `ImageMagick`,
//! bubblewrap), each with a time limit and no standard input.

use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

/// The limit for a tool that reads one file.
pub const SHORT: Duration = Duration::from_mins(2);

#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    #[error("could not run {program}: {source}")]
    Spawn { program: &'static str, source: std::io::Error },
    #[error("{program} failed ({status}): {stderr}")]
    Failed { program: &'static str, status: String, stderr: String },
    #[error("{program} took longer than {} seconds", limit.as_secs())]
    TimedOut { program: &'static str, limit: Duration },
}

/// What a finished command printed, whether or not it succeeded.
pub struct Finished {
    pub success: bool,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    status: String,
}

/// Runs `command` to its end, or kills it at `limit`.
pub async fn finish(
    program: &'static str,
    command: &mut Command,
    limit: Duration,
) -> Result<Finished, ToolError> {
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|source| ToolError::Spawn { program, source })?;
    let output = tokio::time::timeout(limit, child.wait_with_output())
        .await
        .map_err(|_| ToolError::TimedOut { program, limit })?
        .map_err(|source| ToolError::Spawn { program, source })?;
    Ok(Finished {
        success: output.status.success(),
        stdout: output.stdout,
        stderr: output.stderr,
        status: output.status.to_string(),
    })
}

/// Runs `command` and returns what it printed; a non-zero exit is an error.
pub async fn output(
    program: &'static str,
    command: &mut Command,
    limit: Duration,
) -> Result<Vec<u8>, ToolError> {
    let finished = finish(program, command, limit).await?;
    if !finished.success {
        let stderr = String::from_utf8_lossy(&finished.stderr).trim().chars().take(500).collect();
        return Err(ToolError::Failed { program, status: finished.status, stderr });
    }
    Ok(finished.stdout)
}
