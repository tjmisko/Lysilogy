//! The configuration file, `~/.config/lysilogy/config.toml` unless `--config` names
//! another. It says where the library, data, notes, Vimrc and built frontend are, where
//! the server listens, how to reach OpenAlex and the model providers, and the model
//! budget. Command-line flags override it. Paths may start with `~/`; other relative
//! paths are relative to the file's directory.
//!
//! API keys are never in the file: it names the files that hold them, which are read
//! only when a command needs the key.

use std::fmt;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::fields::ModelAlias;
use crate::model::{Task, Usd};

/// The longest API key file read; a key is far shorter.
const MAX_KEY_BYTES: u64 = 4096;

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("no config file at {}; copy config.example.toml there or pass --config", path.display())]
    Missing { path: PathBuf },
    #[error(
        "cannot find the config file: neither XDG_CONFIG_HOME nor a home directory is known; pass --config"
    )]
    NoDefaultPath,
    #[error("could not read the config file {}: {source}", path.display())]
    Read { path: PathBuf, source: std::io::Error },
    #[error("config file {}: {source}", path.display())]
    Parse { path: PathBuf, source: Box<toml::de::Error> },
    #[error("config file {}: `{field}` is not set; set it in the file or pass --{field}", path.display())]
    Unset { path: PathBuf, field: &'static str },
    #[error("config file {}: `{field}` {problem}", path.display())]
    Path { path: PathBuf, field: &'static str, problem: PathProblem },
    #[error("API key file {}: {source}", path.display())]
    KeyRead { path: PathBuf, source: std::io::Error },
    #[error("API key file {} is empty", path.display())]
    KeyEmpty { path: PathBuf },
    #[error("API key file {} is larger than {MAX_KEY_BYTES} bytes or not UTF-8", path.display())]
    KeyMalformed { path: PathBuf },
}

type Result<T> = std::result::Result<T, ConfigError>;

/// Settings after the file and the command line are combined.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// The library root that copies' paths are relative to.
    pub library: PathBuf,
    /// The data directory: `graph.db` and the response caches.
    pub data: PathBuf,
    /// The directory of reader notes.
    pub notes: PathBuf,
    /// The Vim configuration for the notes editor; a missing file is read as empty.
    pub vimrc: PathBuf,
    /// The built frontend (`web/dist`); without it the server answers the API alone.
    pub web: Option<PathBuf>,
    pub bind: SocketAddr,
    pub openalex: OpenAlex,
    pub providers: Providers,
    pub models: Models,
    pub budget: Budget,
}

/// `[openalex]`
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenAlex {
    /// Sent as `mailto` on every request.
    pub contact_email: Option<ContactEmail>,
    /// OpenAlex's free key raises the daily budget from $0.10 to $1.
    pub api_key_file: Option<KeyFile>,
}

/// `[providers.anthropic]` and `[providers.openrouter]`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Providers {
    pub anthropic: Option<Provider>,
    pub openrouter: Option<Provider>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provider {
    pub api_key_file: KeyFile,
}

/// `[models]`: the model for each task; Opus 5.5 when a task is not named.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Models {
    pub structure: Option<ModelAlias>,
    pub glance: Option<ModelAlias>,
    pub glossary: Option<ModelAlias>,
}

impl Models {
    #[must_use]
    pub fn for_task(self, task: Task) -> ModelAlias {
        let chosen = match task {
            Task::Structure => self.structure,
            Task::Glance => self.glance,
            Task::Glossary => self.glossary,
        };
        chosen.unwrap_or(ModelAlias::Opus)
    }
}

/// `[budget]`
#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Budget {
    /// The most the store may spend on models over its lifetime. Zero, the default,
    /// allows no model calls.
    #[serde(default)]
    pub max_usd: Usd,
}

/// Flags that override the file.
#[derive(Debug, Clone, Default, clap::Args)]
pub struct Overrides {
    /// The library of PDFs and EPUBs.
    #[arg(long, global = true)]
    pub library: Option<PathBuf>,
    /// The data directory (graph.db and caches).
    #[arg(long, global = true)]
    pub data: Option<PathBuf>,
    /// The directory of Markdown notes.
    #[arg(long, global = true)]
    pub notes: Option<PathBuf>,
    /// The Vim configuration for the notes editor.
    #[arg(long, global = true)]
    pub vimrc: Option<PathBuf>,
    /// The built frontend.
    #[arg(long, global = true)]
    pub web: Option<PathBuf>,
    /// The address `serve` listens on.
    #[arg(long, global = true)]
    pub bind: Option<SocketAddr>,
}

/// The file as written.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    library: Option<PathBuf>,
    data: Option<PathBuf>,
    notes: Option<PathBuf>,
    vimrc: Option<PathBuf>,
    web: Option<PathBuf>,
    #[serde(default = "default_bind")]
    bind: SocketAddr,
    #[serde(default)]
    openalex: OpenAlex,
    #[serde(default)]
    providers: Providers,
    #[serde(default)]
    models: Models,
    #[serde(default)]
    budget: Budget,
}

fn default_bind() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], 7319))
}

/// `$XDG_CONFIG_HOME/lysilogy/config.toml`, else `~/.config/lysilogy/config.toml`.
pub fn default_path() -> Result<PathBuf> {
    let xdg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|dir| dir.is_absolute());
    let base = xdg.or_else(|| std::env::home_dir().map(|home| home.join(".config")));
    Ok(base.ok_or(ConfigError::NoDefaultPath)?.join("lysilogy").join("config.toml"))
}

impl Config {
    /// Reads and checks the file at `path`, then applies `overrides`.
    pub fn load(path: &Path, overrides: Overrides) -> Result<Self> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(ConfigError::Missing { path: path.to_owned() });
            }
            Err(source) => return Err(ConfigError::Read { path: path.to_owned(), source }),
        };
        Self::parse(&text, path, std::env::home_dir().as_deref(), overrides)
    }

    /// Checks the text of the file at `path`; `home` expands `~`.
    fn parse(text: &str, path: &Path, home: Option<&Path>, overrides: Overrides) -> Result<Self> {
        let file: File = toml::from_str(text)
            .map_err(|source| ConfigError::Parse { path: path.to_owned(), source: Box::new(source) })?;
        let base = path.parent().unwrap_or(Path::new(""));
        let expand_at = |field: &'static str, value: &Path| -> Result<PathBuf> {
            expand(value, base, home).map_err(|problem| ConfigError::Path {
                path: path.to_owned(),
                field,
                problem,
            })
        };
        let resolve = |field: &'static str, value: Option<PathBuf>| -> Result<Option<PathBuf>> {
            value.map(|value| expand_at(field, &value)).transpose()
        };
        let required =
            |field: &'static str, flag: Option<PathBuf>, value: Option<PathBuf>| -> Result<PathBuf> {
                let value = flag.map_or_else(|| resolve(field, value), |flag| Ok(Some(flag)))?;
                value.ok_or_else(|| ConfigError::Unset { path: path.to_owned(), field })
            };
        let mut openalex = file.openalex;
        let mut providers = file.providers;
        let key_files = [
            ("openalex.api_key_file", openalex.api_key_file.as_mut()),
            ("providers.anthropic.api_key_file", providers.anthropic.as_mut().map(|p| &mut p.api_key_file)),
            ("providers.openrouter.api_key_file", providers.openrouter.as_mut().map(|p| &mut p.api_key_file)),
        ];
        for (field, key_file) in key_files {
            if let Some(KeyFile(key_path)) = key_file {
                *key_path = expand_at(field, key_path)?;
            }
        }
        Ok(Self {
            library: required("library", overrides.library, file.library)?,
            data: required("data", overrides.data, file.data)?,
            notes: required("notes", overrides.notes, file.notes)?,
            vimrc: required("vimrc", overrides.vimrc, file.vimrc)?,
            web: overrides.web.map_or_else(|| resolve("web", file.web), |web| Ok(Some(web)))?,
            bind: overrides.bind.unwrap_or(file.bind),
            openalex,
            providers,
            models: file.models,
            budget: file.budget,
        })
    }
}

/// Why a path in the file could not be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PathProblem {
    #[error("is empty")]
    Empty,
    #[error("starts with `~` but no home directory is known")]
    NoHome,
    #[error("may start with `~/`, not `~user/`")]
    OtherHome,
}

/// `~` and `~/…` under `home`; other relative paths under `base`.
fn expand(value: &Path, base: &Path, home: Option<&Path>) -> std::result::Result<PathBuf, PathProblem> {
    if value.as_os_str().is_empty() {
        return Err(PathProblem::Empty);
    }
    let mut parts = value.components();
    let first = parts.next().map(|part| part.as_os_str().to_string_lossy());
    match first.as_deref() {
        Some("~") => Ok(home.ok_or(PathProblem::NoHome)?.join(parts.as_path())),
        Some(first) if first.starts_with('~') => Err(PathProblem::OtherHome),
        _ => Ok(base.join(value)),
    }
}

/// The address OpenAlex may write to about this client's requests.
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub struct ContactEmail(String);

impl ContactEmail {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Text that is not an e-mail address. The text is left out, so logs never hold it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("contact_email must be one address, like name@example.org")]
pub struct InvalidEmail;

impl TryFrom<String> for ContactEmail {
    type Error = InvalidEmail;

    fn try_from(text: String) -> std::result::Result<Self, InvalidEmail> {
        let address = text.trim();
        let Some((local, domain)) = address.split_once('@') else { return Err(InvalidEmail) };
        let parts_valid =
            !local.is_empty() && domain.contains('.') && !domain.starts_with('.') && !domain.ends_with('.');
        if !parts_valid
            || domain.contains('@')
            || address.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(InvalidEmail);
        }
        Ok(Self(address.to_owned()))
    }
}

impl fmt::Debug for ContactEmail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ContactEmail(..)")
    }
}

/// A file holding one API key.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(transparent)]
pub struct KeyFile(PathBuf);

impl KeyFile {
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.0
    }

    /// The key: the file's text with surrounding whitespace trimmed.
    pub fn read(&self) -> Result<ApiKey> {
        use std::io::Read;
        let path = || self.0.clone();
        let file =
            std::fs::File::open(&self.0).map_err(|source| ConfigError::KeyRead { path: path(), source })?;
        let mut bytes = Vec::new();
        file.take(MAX_KEY_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|source| ConfigError::KeyRead { path: path(), source })?;
        if bytes.len() as u64 > MAX_KEY_BYTES {
            return Err(ConfigError::KeyMalformed { path: path() });
        }
        let text = String::from_utf8(bytes).map_err(|_| ConfigError::KeyMalformed { path: path() })?;
        let key = text.trim();
        if key.is_empty() {
            return Err(ConfigError::KeyEmpty { path: path() });
        }
        Ok(ApiKey(key.to_owned()))
    }
}

/// An API key. Neither `Debug` nor `Display` shows it; only `expose` does.
#[derive(Clone, PartialEq, Eq)]
pub struct ApiKey(String);

impl ApiKey {
    /// The key itself, for the one request header or parameter that carries it.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiKey(redacted)")
    }
}

impl fmt::Display for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: &str = "/home/reader";

    fn parse(text: &str) -> Result<Config> {
        parse_with(text, Overrides::default())
    }

    fn parse_with(text: &str, overrides: Overrides) -> Result<Config> {
        Config::parse(text, Path::new("/etc/lysilogy/config.toml"), Some(Path::new(HOME)), overrides)
    }

    const MINIMAL: &str = r#"
        library = "~/papers"
        data = "data"
        notes = "/abs/notes"
        vimrc = "~"
    "#;

    #[test]
    fn should_expand_home_and_resolve_relative_paths_against_the_file_when_loading() {
        let config = parse(MINIMAL).unwrap();
        assert_eq!(config.library, Path::new("/home/reader/papers"));
        assert_eq!(config.data, Path::new("/etc/lysilogy/data"));
        assert_eq!(config.notes, Path::new("/abs/notes"));
        assert_eq!(config.vimrc, Path::new(HOME));
        assert_eq!(config.web, None);
        assert_eq!(config.bind, default_bind());
        assert_eq!(config.budget.max_usd, Usd::ZERO);
        assert_eq!(config.openalex, OpenAlex::default());
        assert_eq!(config.providers, Providers::default());
    }

    #[test]
    fn should_read_every_section_when_the_file_is_complete() {
        let text = format!(
            "{MINIMAL}\nweb = \"~/web/dist\"\nbind = \"127.0.0.1:7320\"\n\
             [openalex]\ncontact_email = \" me@example.org \"\napi_key_file = \"~/.secrets/openalex\"\n\
             [providers.anthropic]\napi_key_file = \"keys/anthropic\"\n\
             [providers.openrouter]\napi_key_file = \"/keys/openrouter\"\n\
             [models]\nglance = \"sonnet\"\nstructure = \"deepseek\"\n[budget]\nmax_usd = 75\n"
        );
        let config = parse(&text).unwrap();
        assert_eq!(config.web.as_deref(), Some(Path::new("/home/reader/web/dist")));
        assert_eq!(config.bind.port(), 7320);
        assert_eq!(config.openalex.contact_email.as_ref().map(ContactEmail::as_str), Some("me@example.org"));
        assert_eq!(
            config.openalex.api_key_file.as_ref().map(KeyFile::path),
            Some(Path::new("/home/reader/.secrets/openalex"))
        );
        let key = |provider: &Option<Provider>| provider.as_ref().map(|p| p.api_key_file.path().to_owned());
        assert_eq!(
            key(&config.providers.anthropic).as_deref(),
            Some(Path::new("/etc/lysilogy/keys/anthropic"))
        );
        assert_eq!(key(&config.providers.openrouter).as_deref(), Some(Path::new("/keys/openrouter")));
        assert_eq!(config.budget.max_usd.to_string(), "$75.00");
        assert_eq!(config.models.for_task(Task::Glance), ModelAlias::Sonnet);
        assert_eq!(config.models.for_task(Task::Structure), ModelAlias::Deepseek);
        assert_eq!(config.models.for_task(Task::Glossary), ModelAlias::Opus, "unnamed tasks use Opus");
    }

    #[test]
    fn should_parse_the_committed_example_when_loading_it() {
        let config = parse(include_str!("../config.example.toml")).unwrap();
        assert_eq!(config.library, Path::new("/home/reader/papers"));
        assert!(config.providers.anthropic.is_some() && config.providers.openrouter.is_some());
        assert_eq!(config.budget.max_usd, Usd::ZERO);
    }

    #[test]
    fn should_prefer_flags_when_both_the_file_and_the_command_line_set_a_value() {
        let overrides = Overrides {
            data: Some("elsewhere".into()),
            web: Some("dist".into()),
            bind: Some("127.0.0.1:9000".parse().unwrap()),
            ..Overrides::default()
        };
        let config = parse_with(MINIMAL, overrides).unwrap();
        assert_eq!(config.data, Path::new("elsewhere"), "a flag is relative to the working directory");
        assert_eq!(config.web.as_deref(), Some(Path::new("dist")));
        assert_eq!(config.bind.port(), 9000);
        assert_eq!(config.library, Path::new("/home/reader/papers"));
    }

    #[test]
    fn should_name_the_field_when_a_required_path_is_unset() {
        let error = parse("library = \"l\"\ndata = \"d\"\nvimrc = \"v\"").unwrap_err();
        assert!(matches!(error, ConfigError::Unset { field: "notes", .. }));
        assert!(error.to_string().contains("`notes` is not set"), "{error}");
        let flagged = Overrides { notes: Some("n".into()), ..Overrides::default() };
        assert!(parse_with("library = \"l\"\ndata = \"d\"\nvimrc = \"v\"", flagged).is_ok());
    }

    #[test]
    fn should_name_the_field_when_a_value_is_unknown_or_malformed() {
        let cases = [
            ("librar = \"x\"", "librar"),
            ("bind = \"localhost\"", "bind"),
            ("bind = 7319", "bind"),
            ("[budget]\nmax_usd = -1", "max_usd"),
            ("[budget]\nmax_usd = \"75\"", "max_usd"),
            ("[budget]\nmax_usd = nan", "max_usd"),
            ("[openalex]\ncontact_email = \"nobody\"", "contact_email"),
            ("[openalex]\ncontact_email = \"a@b@c.org\"", "contact_email"),
            ("[openalex]\ncontact_email = \"a b@c.org\"", "contact_email"),
            ("[openalex]\ncontact_email = \"@c.org\"", "contact_email"),
            ("[openalex]\ncontact_email = \"a@org\"", "contact_email"),
            ("[openalex]\nkey = \"x\"", "key"),
            ("[providers.claude]\napi_key_file = \"x\"", "claude"),
            ("[providers.anthropic]", "api_key_file"),
            ("[providers.anthropic]\napi_key = \"sk-not-here\"", "api_key"),
            ("[models]\nsummary = \"opus\"", "summary"),
            ("[models]\nglance = \"gpt\"", "gpt"),
            ("[models]\nglance = \"Opus\"", "Opus"),
            ("library = ", "library"),
        ];
        for (extra, field) in cases {
            let error = parse(&format!("{MINIMAL}\n{extra}")).unwrap_err();
            assert!(matches!(error, ConfigError::Parse { .. }), "{extra}: {error}");
            let message = error.to_string();
            assert!(message.contains(field), "{extra}: {message}");
            assert!(message.contains("/etc/lysilogy/config.toml"), "{message}");
        }
    }

    #[test]
    fn should_leave_the_address_out_when_a_contact_email_is_debug_printed() {
        let email = ContactEmail::try_from("me@example.org".to_owned()).unwrap();
        assert!(!format!("{email:?}").contains("me@"));
    }

    #[test]
    fn should_refuse_empty_paths_another_users_home_and_a_missing_home_when_expanding() {
        let error = parse(&MINIMAL.replace("~/papers", "~bob/papers")).unwrap_err();
        assert!(matches!(error, ConfigError::Path { field: "library", problem: PathProblem::OtherHome, .. }));
        assert!(error.to_string().contains("`library` may start with `~/`"), "{error}");
        let homeless = Config::parse(MINIMAL, Path::new("c.toml"), None, Overrides::default()).unwrap_err();
        assert!(matches!(homeless, ConfigError::Path { field: "library", problem: PathProblem::NoHome, .. }));
        let key = format!("{MINIMAL}\n[providers.openrouter]\napi_key_file = \"~x/key\"");
        assert!(matches!(
            parse(&key).unwrap_err(),
            ConfigError::Path {
                field: "providers.openrouter.api_key_file",
                problem: PathProblem::OtherHome,
                ..
            }
        ));
        let empty = parse(&MINIMAL.replace("\"data\"", "\"\"")).unwrap_err();
        assert!(
            matches!(empty, ConfigError::Path { field: "data", problem: PathProblem::Empty, .. }),
            "{empty}"
        );
    }

    #[test]
    fn should_report_a_missing_file_with_its_path_when_loading() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let error = Config::load(&path, Overrides::default()).unwrap_err();
        assert!(matches!(error, ConfigError::Missing { .. }));
        assert!(error.to_string().contains("config.example.toml"));
        std::fs::write(&path, MINIMAL).unwrap();
        assert!(Config::load(&path, Overrides::default()).is_ok());
    }

    #[test]
    fn should_trim_the_key_and_never_show_it_when_reading_a_key_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("key");
        std::fs::write(&path, "  sk-test-123\n").unwrap();
        let key = KeyFile(path.clone()).read().unwrap();
        assert_eq!(key.expose(), "sk-test-123");
        assert!(!format!("{key:?} {key}").contains("sk-test"));
    }

    #[test]
    fn should_refuse_a_key_file_when_missing_empty_oversized_or_binary() {
        let dir = tempfile::tempdir().unwrap();
        let read = |bytes: Option<&[u8]>| {
            let path = dir.path().join("key");
            match bytes {
                Some(bytes) => std::fs::write(&path, bytes).unwrap(),
                None => drop(std::fs::remove_file(&path)),
            }
            KeyFile(path).read().unwrap_err()
        };
        assert!(matches!(read(None), ConfigError::KeyRead { .. }));
        assert!(matches!(read(Some(b" \n\t")), ConfigError::KeyEmpty { .. }));
        assert!(matches!(read(Some(&[b'k'; 5000])), ConfigError::KeyMalformed { .. }));
        let error = read(Some(&[0xff, 0xfe, b's', b'k']));
        assert!(matches!(error, ConfigError::KeyMalformed { .. }));
        assert!(!error.to_string().contains("sk"), "{error}");
        assert!(matches!(KeyFile(dir.path().to_owned()).read().unwrap_err(), ConfigError::KeyRead { .. }));
    }
}
