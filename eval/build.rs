//! From a downloaded e-print to a paper's truth: unpack, find the main file, compile
//! with position records, and settle each float. Each step's result is kept in the
//! paper's directory, so a rerun repeats only what changed.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::compile::{self, Compiled, TexLive};
use crate::corpus::PaperDir;
use crate::marks;
use crate::source::{self, SourceError, Unusable};
use crate::tool::ToolError;
use crate::truth::{self, Truth, TruthError};

#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    #[error(transparent)]
    Source(#[from] SourceError),
    #[error(transparent)]
    Tool(#[from] ToolError),
    #[error(transparent)]
    Truth(#[from] TruthError),
    #[error("could not read or write {}: {source}", path.display())]
    Io { path: PathBuf, source: std::io::Error },
    #[error("{} does not hold what this version writes: {source}", path.display())]
    Json { path: PathBuf, source: serde_json::Error },
}

/// How a paper's build ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Built {
    /// The e-print has no TeX this pipeline can compile.
    Unusable {
        reason: Unusable,
    },
    CompileFailed {
        preamble: String,
        error: String,
    },
    /// The compiled PDF and its records are in the paper's directory.
    Compiled {
        preamble: String,
        tex_errors: u32,
    },
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> BuildError + '_ {
    move |source| BuildError::Io { path: path.to_owned(), source }
}

pub fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>, BuildError> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io(path)(error)),
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|source| BuildError::Json { path: path.to_owned(), source })
}

pub fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), BuildError> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|source| BuildError::Json { path: path.to_owned(), source })?;
    std::fs::write(path, text).map_err(io(path))
}

/// Unpacks and compiles a paper, unless that was already done with this preamble.
async fn compiled(tex: &TexLive, paper: &PaperDir) -> Result<Built, BuildError> {
    let preamble = compile::preamble_version();
    let known: Option<Built> = read_json(&paper.built())?;
    let current = match &known {
        Some(Built::Unusable { .. }) => true,
        Some(Built::CompileFailed { preamble: with, .. } | Built::Compiled { preamble: with, .. }) => {
            *with == preamble
        }
        None => false,
    };
    if let (true, Some(known)) = (current, known) {
        return Ok(known);
    }
    let dir = paper.source();
    if dir.exists() {
        std::fs::remove_dir_all(&dir).map_err(io(&dir))?;
    }
    std::fs::create_dir_all(&dir).map_err(io(&dir))?;
    let built = match source::unpack(&paper.eprint(), &dir).await? {
        Err(reason) => Built::Unusable { reason },
        Ok(()) => match source::main_file(&dir)? {
            Err(reason) => Built::Unusable { reason },
            Ok(main) => match compile::compile(tex, &dir, &main).await? {
                Compiled::Failed { error } => Built::CompileFailed { preamble, error },
                Compiled::Pdf { pdf, records, errors } => {
                    std::fs::copy(&pdf, paper.pdf()).map_err(io(&pdf))?;
                    std::fs::copy(&records, paper.records()).map_err(io(&records))?;
                    Built::Compiled { preamble, tex_errors: errors }
                }
            },
        },
    };
    write_json(&paper.built(), &built)?;
    Ok(built)
}

/// Builds one paper as far as it goes. Truth is derived again on every call: it is
/// cheap, and it changes whenever the rules in `truth` do.
pub async fn build(tex: &TexLive, paper: &PaperDir) -> Result<(Built, Option<Truth>), BuildError> {
    let built = compiled(tex, paper).await?;
    if !matches!(built, Built::Compiled { .. }) {
        return Ok((built, None));
    }
    let records = paper.records();
    let text = std::fs::read(&records).map_err(io(&records))?;
    let truth = match marks::parse(&String::from_utf8_lossy(&text)) {
        Ok(marks) => truth::build(&paper.pdf(), &marks).await?,
        Err(malformed) => {
            let error = malformed.to_string();
            return Ok((Built::CompileFailed { preamble: compile::preamble_version(), error }, None));
        }
    };
    write_json(&paper.truth(), &truth)?;
    Ok((built, Some(truth)))
}
