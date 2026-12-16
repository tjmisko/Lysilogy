//! Compiling an unpacked paper with pdfLaTeX inside a bubblewrap sandbox, with
//! `truth.tex` read ahead of the main file so the compile records where floats land.
//!
//! The source is untrusted. The sandbox has no network, sees `/usr` and the TeX tree
//! read-only, and can write only the paper's own directory; shell escape is off and
//! TeX's own file checks are at their strictest.

use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest, Sha256};
use tokio::process::Command;

use crate::tool::{self, ToolError};

/// The position-recording preamble, copied beside the main file as `lytruth.tex`.
pub const TRUTH_TEX: &str = include_str!("truth.tex");
/// pdfLaTeX runs this many times so floats and references settle.
const PASSES: u32 = 3;
const PASS_LIMIT: Duration = Duration::from_mins(4);

/// A TeX Live tree: its root, bound read-only into the sandbox, and its binaries.
#[derive(Debug, Clone)]
pub struct TexLive {
    pub root: PathBuf,
    pub bin: PathBuf,
}

impl TexLive {
    /// The tree at `root`, whose binaries are in the one directory under `bin/`.
    pub fn at(root: &Path) -> std::io::Result<Self> {
        let mut platforms = std::fs::read_dir(root.join("bin"))?;
        let platform =
            platforms.next().ok_or_else(|| std::io::Error::other("no platform directory under bin/"))??;
        Ok(Self { root: root.to_owned(), bin: platform.path() })
    }
}

/// The first 16 hex digits of the SHA-256 of `truth.tex`: a compile made with another
/// preamble is redone.
#[must_use]
pub fn preamble_version() -> String {
    hex(&Sha256::digest(TRUTH_TEX)[..8])
}

/// Bytes as lower-case hex digits.
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Compiled {
    /// A PDF and position records, and how many errors TeX reported on the last pass.
    Pdf { pdf: PathBuf, records: PathBuf, errors: u32 },
    /// No PDF, with the first error in the log.
    Failed { error: String },
}

/// The first error of a TeX log (a line starting with `!`) with the line after it, and
/// how many errors the log holds.
fn log_errors(log: &str) -> (Option<String>, u32) {
    let mut lines = log.lines();
    let mut first = None;
    let mut count = 0;
    while let Some(line) = lines.next() {
        if !line.starts_with('!') {
            continue;
        }
        count += 1;
        if first.is_none() {
            let detail = lines.clone().find(|next| !next.trim().is_empty()).unwrap_or_default();
            first = Some(format!("{} {}", line.trim(), detail.trim()).chars().take(200).collect());
        }
    }
    (first, count)
}

/// Compiles `main` (a file name inside `dir`) and returns the PDF beside it.
pub async fn compile(tex: &TexLive, dir: &Path, main: &str) -> Result<Compiled, ToolError> {
    let stem = main.rsplit_once('.').map_or(main, |(stem, _)| stem);
    let write = |name: &str, text: &str| std::fs::write(dir.join(name), text);
    write("lytruth.tex", TRUTH_TEX).map_err(|source| ToolError::Spawn { program: "pdflatex", source })?;
    let (pdf, records, log) = (
        dir.join(format!("{stem}.pdf")),
        dir.join(format!("{stem}.lytruth")),
        dir.join(format!("{stem}.log")),
    );
    for stale in [&pdf, &records] {
        let _ = std::fs::remove_file(stale);
    }
    for pass in 0..PASSES {
        let mut command = Command::new("bwrap");
        command
            .args([
                "--ro-bind",
                "/usr",
                "/usr",
                "--symlink",
                "usr/bin",
                "/bin",
                "--symlink",
                "usr/lib",
                "/lib",
            ])
            .args(["--symlink", "usr/lib64", "/lib64", "--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp"])
            .arg("--ro-bind")
            .arg(&tex.root)
            .arg(&tex.root)
            .arg("--bind")
            .arg(dir)
            .arg(dir)
            .args(["--unshare-all", "--die-with-parent", "--new-session", "--clearenv"])
            .arg("--setenv")
            .arg("PATH")
            .arg(format!("{}:/usr/bin", tex.bin.display()))
            .arg("--setenv")
            .arg("HOME")
            .arg(dir)
            .arg("--setenv")
            .arg("TEXMFVAR")
            .arg(dir.join(".texmf-var"))
            .args(["--setenv", "openin_any", "p", "--setenv", "openout_any", "p"])
            .arg("--chdir")
            .arg(dir)
            .args(["pdflatex", "-no-shell-escape", "-interaction=nonstopmode"])
            .arg(format!("-jobname={stem}"))
            .arg(format!("\\input{{lytruth}}\\input{{{main}}}"));
        match tool::finish("pdflatex", &mut command, PASS_LIMIT).await {
            Ok(_) => {}
            Err(ToolError::TimedOut { .. }) => {
                return Ok(Compiled::Failed { error: format!("pass {} ran past the time limit", pass + 1) });
            }
            Err(error) => return Err(error),
        }
        if !pdf.exists() {
            break;
        }
    }
    let (first, errors) = log_errors(&String::from_utf8_lossy(&std::fs::read(&log).unwrap_or_default()));
    if !pdf.exists() || !records.exists() {
        let error = first.unwrap_or_else(|| "pdflatex wrote no PDF and logged no error".to_owned());
        return Ok(Compiled::Failed { error });
    }
    Ok(Compiled::Pdf { pdf, records, errors })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_report_the_first_error_and_count_all_when_a_log_has_several() {
        let log = "This is pdfTeX\n! LaTeX Error: File `wrapfig.sty' not found.\n\nType X to quit\n\
                   ! Emergency stop.\n<read *>\n";
        let (first, count) = log_errors(log);
        assert_eq!(first.as_deref(), Some("! LaTeX Error: File `wrapfig.sty' not found. Type X to quit"));
        assert_eq!(count, 2);
        assert_eq!(log_errors("fine\n"), (None, 0));
    }

    #[test]
    fn should_give_a_stable_sixteen_digit_preamble_version() {
        let version = preamble_version();
        assert_eq!(version.len(), 16);
        assert_eq!(version, preamble_version());
    }
}
