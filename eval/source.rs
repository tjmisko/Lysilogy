//! An arXiv e-print unpacked and its main file found. The archive is untrusted: only
//! regular files and directories are accepted, since TeX would follow a link out of
//! the sandboxed directory's name checks.

use std::path::{Path, PathBuf};

use tokio::process::Command;

use crate::tool::{self, ToolError};

/// A source file larger than this is not searched for a document class.
const MAX_TEX_BYTES: u64 = 20_000_000;

#[derive(Debug, thiserror::Error)]
pub enum SourceError {
    #[error(transparent)]
    Tool(#[from] ToolError),
    #[error("could not read or write {}: {source}", path.display())]
    Io { path: PathBuf, source: std::io::Error },
}

/// Why an e-print cannot be compiled, before any compile is tried.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unusable {
    /// The e-print is a PDF or something else that is not gzip.
    NotTex,
    /// The archive holds a link, device or other special member.
    SpecialMember,
    /// No file has both a document class and a document body.
    NoMainFile,
    /// The main file's name has characters a TeX command line would misread.
    AwkwardName,
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> SourceError + '_ {
    move |source| SourceError::Io { path: path.to_owned(), source }
}

/// Unpacks `eprint` into the empty directory `into`.
pub async fn unpack(eprint: &Path, into: &Path) -> Result<Result<(), Unusable>, SourceError> {
    let head = {
        use tokio::io::AsyncReadExt;
        let mut file = tokio::fs::File::open(eprint).await.map_err(io(eprint))?;
        let mut head = [0_u8; 2];
        let read = file.read(&mut head).await.map_err(io(eprint))?;
        head[..read].to_vec()
    };
    if head != [0x1f, 0x8b] {
        return Ok(Err(Unusable::NotTex));
    }
    let listing = tool::finish("tar", Command::new("tar").arg("-tvzf").arg(eprint), tool::SHORT).await?;
    // tar lists nothing, sometimes without an error, when the gzip holds no archive.
    if !listing.success || listing.stdout.iter().all(u8::is_ascii_whitespace) {
        // A single gzipped TeX file, not an archive.
        let text = tool::output("gzip", Command::new("gzip").arg("-dc").arg(eprint), tool::SHORT).await?;
        let main = into.join("main.tex");
        tokio::fs::write(&main, text).await.map_err(io(&main))?;
        return Ok(Ok(()));
    }
    // `tar -tv` starts each line with the member's type: `-` a file, `d` a directory.
    let plain = |line: &str| line.starts_with('-') || line.starts_with('d');
    if !String::from_utf8_lossy(&listing.stdout).lines().all(plain) {
        return Ok(Err(Unusable::SpecialMember));
    }
    let mut extract = Command::new("tar");
    extract.arg("-xzf").arg(eprint).arg("-C").arg(into).args(["--no-same-owner", "--no-same-permissions"]);
    tool::output("tar", &mut extract, tool::SHORT).await?;
    Ok(Ok(()))
}

/// Whether `line` holds `command` outside a comment.
fn has_command(line: &str, command: &str) -> bool {
    let code = line.find('%').map_or(line, |at| &line[..at]);
    code.contains(command)
}

fn is_main(text: &str) -> bool {
    let class = text.lines().any(|line| has_command(line, "\\documentclass"));
    class && text.lines().any(|line| has_command(line, "\\begin{document}"))
}

/// A name TeX reads as one argument on a command line.
fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

/// The main file among the top-level `.tex` files of `dir`: one that has a document
/// class and a body. Of several, the one with a `.bbl` of its own name wins, then the
/// largest.
pub fn main_file(dir: &Path) -> Result<Result<String, Unusable>, SourceError> {
    let mut best: Option<(bool, u64, String)> = None;
    for entry in std::fs::read_dir(dir).map_err(io(dir))? {
        let entry = entry.map_err(io(dir))?;
        let path = entry.path();
        let tex = path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("tex"));
        let size = entry.metadata().map_err(io(&path))?.len();
        if !tex || size > MAX_TEX_BYTES {
            continue;
        }
        let bytes = std::fs::read(&path).map_err(io(&path))?;
        if !is_main(&String::from_utf8_lossy(&bytes)) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let candidate = (path.with_extension("bbl").exists(), size, name);
        if best.as_ref().is_none_or(|best| (candidate.0, candidate.1) > (best.0, best.1)) {
            best = Some(candidate);
        }
    }
    Ok(match best {
        None => Err(Unusable::NoMainFile),
        Some((_, _, name)) if !plain_name(&name) => Err(Unusable::AwkwardName),
        Some((_, _, name)) => Ok(name),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAPER: &str = "\\documentclass{article}\n\\begin{document}\nHello.\n\\end{document}\n";

    #[test]
    fn should_pick_the_file_with_a_class_and_a_body_when_others_are_fragments() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("intro.tex"), "\\section{Intro}\n".repeat(500)).unwrap();
        std::fs::write(dir.path().join("paper.tex"), PAPER).unwrap();
        std::fs::write(dir.path().join("notes.txt"), PAPER).unwrap();
        assert_eq!(main_file(dir.path()).unwrap(), Ok("paper.tex".to_owned()));
    }

    #[test]
    fn should_prefer_the_file_with_a_bibliography_then_the_largest() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("supplement.tex"), format!("{PAPER}{}", "% pad\n".repeat(100)))
            .unwrap();
        std::fs::write(dir.path().join("main.tex"), PAPER).unwrap();
        assert_eq!(main_file(dir.path()).unwrap(), Ok("supplement.tex".to_owned()));
        std::fs::write(dir.path().join("main.bbl"), "").unwrap();
        assert_eq!(main_file(dir.path()).unwrap(), Ok("main.tex".to_owned()));
    }

    #[test]
    fn should_ignore_commented_commands_and_refuse_awkward_names() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("old.tex"), "% \\documentclass{article}\n\\begin{document}\n")
            .unwrap();
        assert_eq!(main_file(dir.path()).unwrap(), Err(Unusable::NoMainFile));
        std::fs::write(dir.path().join("my paper;x.tex"), PAPER).unwrap();
        assert_eq!(main_file(dir.path()).unwrap(), Err(Unusable::AwkwardName));
    }

    #[tokio::test]
    async fn should_refuse_an_eprint_that_is_a_pdf_and_unpack_a_single_gzipped_file() {
        let dir = tempfile::tempdir().unwrap();
        let pdf = dir.path().join("eprint-pdf");
        std::fs::write(&pdf, b"%PDF-1.5").unwrap();
        assert_eq!(unpack(&pdf, dir.path()).await.unwrap(), Err(Unusable::NotTex));
        let empty = dir.path().join("eprint-empty");
        std::fs::write(&empty, b"").unwrap();
        assert_eq!(unpack(&empty, dir.path()).await.unwrap(), Err(Unusable::NotTex));

        let tex = dir.path().join("only.tex");
        std::fs::write(&tex, PAPER).unwrap();
        let gzip = std::process::Command::new("gzip").arg("-k").arg(&tex).status().unwrap();
        assert!(gzip.success());
        let into = dir.path().join("src");
        std::fs::create_dir(&into).unwrap();
        assert_eq!(unpack(&dir.path().join("only.tex.gz"), &into).await.unwrap(), Ok(()));
        assert_eq!(std::fs::read_to_string(into.join("main.tex")).unwrap(), PAPER);
    }

    #[tokio::test]
    async fn should_refuse_an_archive_that_holds_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let tree = dir.path().join("tree");
        std::fs::create_dir(&tree).unwrap();
        std::fs::write(tree.join("main.tex"), PAPER).unwrap();
        std::os::unix::fs::symlink("/etc/hostname", tree.join("leak.tex")).unwrap();
        let archive = dir.path().join("eprint");
        let tar = std::process::Command::new("tar")
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(&tree)
            .arg(".")
            .status();
        assert!(tar.unwrap().success());
        let into = dir.path().join("src");
        std::fs::create_dir(&into).unwrap();
        assert_eq!(unpack(&archive, &into).await.unwrap(), Err(Unusable::SpecialMember));
        assert!(std::fs::read_dir(&into).unwrap().next().is_none(), "nothing was unpacked");

        std::fs::remove_file(tree.join("leak.tex")).unwrap();
        let tar = std::process::Command::new("tar")
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(&tree)
            .arg(".")
            .status();
        assert!(tar.unwrap().success());
        assert_eq!(unpack(&archive, &into).await.unwrap(), Ok(()));
        assert!(into.join("main.tex").exists());
    }
}
