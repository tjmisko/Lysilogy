//! External identifiers. Parsing normalizes: a value that parses is in the one form the
//! store matches on, so two spellings of one identifier compare equal.

use std::fmt;
use std::hash::Hash;
use std::marker::PhantomData;
use std::str::FromStr;

use super::row::CopyId;

/// Text that does not parse as the identifier it was meant to be.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{input:?} is not a valid {kind}: {problem}")]
pub struct InvalidId {
    /// What the text was parsed as, such as "DOI".
    pub kind: &'static str,
    pub input: String,
    pub problem: IdProblem,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum IdProblem {
    #[error("it is empty")]
    Empty,
    #[error("it has the OpenAlex prefix {found:?} where {expected:?} was expected")]
    WrongOpenAlexPrefix { expected: char, found: char },
    #[error("it does not have the expected shape")]
    Malformed,
    #[error("its check digit is wrong")]
    CheckDigit,
}

fn invalid(kind: &'static str, input: &str, problem: IdProblem) -> InvalidId {
    InvalidId { kind, input: input.to_owned(), problem }
}

/// Strips the first matching prefix, ignoring ASCII case.
fn strip_prefix_ignoring_case<'a>(text: &'a str, prefixes: &[&str]) -> &'a str {
    prefixes
        .iter()
        .find_map(|prefix| {
            let head = text.get(..prefix.len())?;
            head.eq_ignore_ascii_case(prefix).then(|| &text[prefix.len()..])
        })
        .unwrap_or(text)
}

fn all_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// A `YYMM` stamp, as arXiv IDs begin.
fn year_month(text: &str) -> bool {
    all_digits(text) && text.len() == 4 && matches!(text[2..].parse::<u8>(), Ok(1..=12))
}

// OpenAlex

/// The kind of OpenAlex entity an ID names, fixed by its one-letter prefix.
pub trait OpenAlexEntity: Copy + Eq + Ord + Hash + fmt::Debug + private::Sealed + 'static {
    const PREFIX: char;
    const NAME: &'static str;
}

mod private {
    pub trait Sealed {}
}

macro_rules! openalex_entity {
    ($($(#[$meta:meta])* $marker:ident, $alias:ident, $prefix:literal, $name:literal;)*) => {$(
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum $marker {}

        impl private::Sealed for $marker {}

        impl OpenAlexEntity for $marker {
            const PREFIX: char = $prefix;
            const NAME: &'static str = $name;
        }

        pub type $alias = OpenAlexId<$marker>;

        text_codec!($alias);
    )*};
}

openalex_entity! {
    /// An OpenAlex work (`W…`).
    OpenAlexWork, OpenAlexWorkId, 'W', "OpenAlex work ID";
    /// An OpenAlex author (`A…`).
    OpenAlexAuthor, OpenAlexAuthorId, 'A', "OpenAlex author ID";
    /// An OpenAlex source, which is a venue (`S…`).
    OpenAlexSource, OpenAlexSourceId, 'S', "OpenAlex source ID";
    /// An OpenAlex topic (`T…`).
    OpenAlexTopic, OpenAlexTopicId, 'T', "OpenAlex topic ID";
}

/// An OpenAlex ID such as `W2741809807`. The entity kind is part of the type, so a work's
/// ID cannot be stored as an author's. Parsing accepts the bare ID in either case and
/// the `https://openalex.org/` or API URL forms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OpenAlexId<E: OpenAlexEntity> {
    number: u64,
    entity: PhantomData<E>,
}

impl<E: OpenAlexEntity> OpenAlexId<E> {
    #[must_use]
    pub const fn new(number: u64) -> Self {
        Self { number, entity: PhantomData }
    }

    /// The number after the prefix.
    #[must_use]
    pub const fn number(self) -> u64 {
        self.number
    }
}

impl<E: OpenAlexEntity> fmt::Display for OpenAlexId<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", E::PREFIX, self.number)
    }
}

impl<E: OpenAlexEntity> FromStr for OpenAlexId<E> {
    type Err = InvalidId;

    fn from_str(input: &str) -> Result<Self, InvalidId> {
        let fail = |problem| invalid(E::NAME, input, problem);
        let trimmed = input.trim().trim_end_matches('/');
        if trimmed.is_empty() {
            return Err(fail(IdProblem::Empty));
        }
        let last_segment = match trimmed.rsplit_once('/') {
            None => trimmed,
            Some((url, last_segment)) => {
                let host = strip_prefix_ignoring_case(url, &["https://", "http://"]);
                let host = host.split('/').next().unwrap_or(host);
                if !host.eq_ignore_ascii_case("openalex.org")
                    && !host.eq_ignore_ascii_case("api.openalex.org")
                {
                    return Err(fail(IdProblem::Malformed));
                }
                last_segment
            }
        };
        let mut chars = last_segment.chars();
        let prefix =
            chars.next().map(|c| c.to_ascii_uppercase()).ok_or_else(|| fail(IdProblem::Malformed))?;
        let digits = chars.as_str();
        if !prefix.is_ascii_alphabetic() || !all_digits(digits) {
            return Err(fail(IdProblem::Malformed));
        }
        if prefix != E::PREFIX {
            return Err(fail(IdProblem::WrongOpenAlexPrefix { expected: E::PREFIX, found: prefix }));
        }
        let number = digits.parse().map_err(|_| fail(IdProblem::Malformed))?;
        Ok(Self::new(number))
    }
}

// DOI

/// A DOI such as `10.1145/3292500.3330701`, lowercased (DOIs ignore ASCII case) and
/// without a `https://doi.org/` or `doi:` prefix.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Doi(String);

impl Doi {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Doi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for Doi {
    type Err = InvalidId;

    fn from_str(input: &str) -> Result<Self, InvalidId> {
        let fail = |problem| invalid("DOI", input, problem);
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err(fail(IdProblem::Empty));
        }
        let bare = strip_prefix_ignoring_case(
            trimmed,
            &[
                "https://doi.org/",
                "http://doi.org/",
                "https://dx.doi.org/",
                "http://dx.doi.org/",
                "doi.org/",
                "doi:",
            ],
        )
        .trim_start();
        let Some((prefix, suffix)) = bare.split_once('/') else {
            return Err(fail(IdProblem::Malformed));
        };
        let registrant = prefix.strip_prefix("10.").unwrap_or_default();
        let registrant_ok = registrant.split('.').all(all_digits);
        let suffix_ok = !suffix.is_empty() && !suffix.chars().any(|c| c.is_whitespace() || c.is_control());
        if !registrant_ok || !suffix_ok {
            return Err(fail(IdProblem::Malformed));
        }
        Ok(Self(bare.to_ascii_lowercase()))
    }
}

// arXiv

/// An arXiv ID without its version: `2101.00001` or, before 2007, `hep-th/9901001`.
/// Parsing strips an `arXiv:` prefix, an `arxiv.org/abs/` URL and a trailing `v3`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ArxivId(String);

impl ArxivId {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ArxivId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// `2101.00001`: a `YYMM` stamp, a dot and four or five digits.
fn modern_arxiv(id: &str) -> bool {
    id.split_once('.').is_some_and(|(stamp, serial)| {
        year_month(stamp) && all_digits(serial) && (4..=5).contains(&serial.len())
    })
}

/// `hep-th/9901001` or `math.AG/0601001`: an archive, an optional subject class, a slash,
/// a `YYMM` stamp and three digits.
fn legacy_arxiv(id: &str) -> bool {
    let Some((archive, number)) = id.split_once('/') else { return false };
    let (name, class) = archive.split_once('.').unwrap_or((archive, "AA"));
    let name_ok = !name.is_empty() && name.bytes().all(|b| b.is_ascii_lowercase() || b == b'-');
    let class_ok = class.len() == 2 && class.bytes().all(|b| b.is_ascii_uppercase());
    name_ok && class_ok && number.len() == 7 && all_digits(number) && year_month(&number[..4])
}

impl FromStr for ArxivId {
    type Err = InvalidId;

    fn from_str(input: &str) -> Result<Self, InvalidId> {
        let fail = |problem| invalid("arXiv ID", input, problem);
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err(fail(IdProblem::Empty));
        }
        let bare = strip_prefix_ignoring_case(
            trimmed,
            &["https://arxiv.org/abs/", "http://arxiv.org/abs/", "arxiv.org/abs/", "arxiv:"],
        )
        .trim_start();
        let unversioned = match bare.rsplit_once('v') {
            Some((id, version)) if all_digits(version) => id,
            _ => bare,
        };
        if !modern_arxiv(unversioned) && !legacy_arxiv(unversioned) {
            return Err(fail(IdProblem::Malformed));
        }
        Ok(Self(unversioned.to_owned()))
    }
}

// ORCID and ISSN

/// Splits `text` into exactly `N` digits and a check character. Hyphens are optional, but
/// when present they must separate every group of four.
fn grouped_digits<const N: usize>(text: &str) -> Option<([u8; N], u8)> {
    let bytes = text.as_bytes();
    let compact: Vec<u8> = if bytes.contains(&b'-') {
        let hyphens_ok = (bytes.len() + 1).is_multiple_of(5)
            && bytes.iter().enumerate().all(|(at, &b)| (b == b'-') == (at % 5 == 4));
        if !hyphens_ok {
            return None;
        }
        bytes.iter().copied().filter(|&b| b != b'-').collect()
    } else {
        bytes.to_vec()
    };
    let (body, check) = compact.split_first_chunk::<N>()?;
    let [check] = check else { return None };
    let check = match check {
        b'0'..=b'9' => check - b'0',
        b'X' | b'x' => 10,
        _ => return None,
    };
    let mut digits = [0u8; N];
    for (digit, byte) in digits.iter_mut().zip(body) {
        *digit = byte.is_ascii_digit().then(|| byte - b'0')?;
    }
    Some((digits, check))
}

fn check_char(value: u8) -> char {
    if value == 10 { 'X' } else { char::from(b'0' + value) }
}

/// An ORCID iD in its hyphenated form, `0000-0002-1825-0097`. Parsing accepts the
/// `https://orcid.org/` URL and the unhyphenated form, and verifies the check digit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Orcid([u8; 15], u8);

impl fmt::Display for Orcid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (at, digit) in self.0.iter().enumerate() {
            if at > 0 && at % 4 == 0 {
                f.write_str("-")?;
            }
            write!(f, "{digit}")?;
        }
        write!(f, "{}", check_char(self.1))
    }
}

impl FromStr for Orcid {
    type Err = InvalidId;

    fn from_str(input: &str) -> Result<Self, InvalidId> {
        let fail = |problem| invalid("ORCID iD", input, problem);
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err(fail(IdProblem::Empty));
        }
        let bare = strip_prefix_ignoring_case(
            trimmed,
            &["https://orcid.org/", "http://orcid.org/", "orcid.org/", "orcid:"],
        );
        let (digits, check) = grouped_digits::<15>(bare).ok_or_else(|| fail(IdProblem::Malformed))?;
        // ISO 7064 MOD 11-2.
        let total = digits.iter().fold(0u32, |total, &digit| (total + u32::from(digit)) * 2);
        if (12 - total % 11) % 11 != u32::from(check) {
            return Err(fail(IdProblem::CheckDigit));
        }
        Ok(Self(digits, check))
    }
}

/// A linking ISSN, `0028-0836`, which names a serial across its print and online
/// editions. Parsing accepts the unhyphenated form and verifies the check digit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct IssnL([u8; 7], u8);

impl fmt::Display for IssnL {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (at, digit) in self.0.iter().enumerate() {
            if at == 4 {
                f.write_str("-")?;
            }
            write!(f, "{digit}")?;
        }
        write!(f, "{}", check_char(self.1))
    }
}

impl FromStr for IssnL {
    type Err = InvalidId;

    fn from_str(input: &str) -> Result<Self, InvalidId> {
        let fail = |problem| invalid("ISSN-L", input, problem);
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err(fail(IdProblem::Empty));
        }
        let (digits, check) = grouped_digits::<7>(trimmed).ok_or_else(|| fail(IdProblem::Malformed))?;
        let weighted: u32 =
            digits.iter().zip((2..=8).rev()).map(|(&digit, weight)| u32::from(digit) * weight).sum();
        if (11 - weighted % 11) % 11 != u32::from(check) {
            return Err(fail(IdProblem::CheckDigit));
        }
        Ok(Self(digits, check))
    }
}

// Content hash

/// The SHA-256 digest of a copy's file, shown as 64 lowercase hex digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ContentHash([u8; 32]);

impl ContentHash {
    #[must_use]
    pub const fn from_digest(digest: [u8; 32]) -> Self {
        Self(digest)
    }

    #[must_use]
    pub const fn digest(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Display for ContentHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl FromStr for ContentHash {
    type Err = InvalidId;

    fn from_str(input: &str) -> Result<Self, InvalidId> {
        let fail = |problem| invalid("SHA-256 hash", input, problem);
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err(fail(IdProblem::Empty));
        }
        let hex = trimmed.as_bytes();
        if hex.len() != 64 {
            return Err(fail(IdProblem::Malformed));
        }
        let mut digest = [0u8; 32];
        let nibble = |b: u8| char::from(b).to_digit(16).ok_or_else(|| fail(IdProblem::Malformed));
        for (byte, &[high, low]) in digest.iter_mut().zip(hex.as_chunks::<2>().0) {
            *byte = (nibble(high)? * 16 + nibble(low)?) as u8;
        }
        Ok(Self(digest))
    }
}

// Library path

/// A copy's file below the library root: UTF-8, `/`-separated and relative, with no
/// empty, `.` or `..` parts, so joining it to the root cannot leave the library.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LibraryPath(String);

impl LibraryPath {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The path without the file's extension: `Fetched/paper.v2.pdf` gives
    /// `Fetched/paper.v2`. A name whose only dot leads it (`.hidden`) has no extension.
    #[must_use]
    pub fn without_extension(&self) -> &str {
        let name_start = self.0.rfind('/').map_or(0, |slash| slash + 1);
        match self.0[name_start..].rfind('.') {
            Some(dot) if dot > 0 => &self.0[..name_start + dot],
            _ => &self.0,
        }
    }

    /// The file's name without its directory or extension.
    #[must_use]
    pub fn stem(&self) -> &str {
        let path = self.without_extension();
        path.rsplit('/').next().unwrap_or(path)
    }
}

impl fmt::Display for LibraryPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for LibraryPath {
    type Err = InvalidId;

    fn from_str(input: &str) -> Result<Self, InvalidId> {
        if input.is_empty() {
            return Err(invalid("library path", input, IdProblem::Empty));
        }
        let escapes = input.split('/').any(|part| matches!(part, "" | "." | ".."));
        if escapes || input.contains(['\\', '\0']) {
            return Err(invalid("library path", input, IdProblem::Malformed));
        }
        Ok(Self(input.to_owned()))
    }
}

// Note path

/// A Markdown note below the notes root: a library path with its extension replaced by
/// `.md`, so a note sits where its file sits in the library.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NotePath(String);

impl NotePath {
    /// The note for a library file: `papers/Smith.pdf` becomes `papers/Smith.md`.
    #[must_use]
    pub fn for_file(file: &LibraryPath) -> Self {
        Self(format!("{}.md", file.without_extension()))
    }

    /// The note for one copy, for when another work already holds the file's own note:
    /// `papers/Smith.pdf` of copy 12 becomes `papers/Smith (copy 12).md`.
    #[must_use]
    pub fn for_copy(file: &LibraryPath, copy: CopyId) -> Self {
        Self(format!("{} (copy {copy}).md", file.without_extension()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for NotePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for NotePath {
    type Err = InvalidId;

    fn from_str(input: &str) -> Result<Self, InvalidId> {
        let path: LibraryPath =
            input.parse().map_err(|error: InvalidId| InvalidId { kind: "note path", ..error })?;
        let name = path.as_str().rsplit('/').next().unwrap_or_default();
        let markdown =
            name.rsplit_once('.').is_some_and(|(stem, extension)| !stem.is_empty() && extension == "md");
        if !markdown {
            return Err(invalid("note path", input, IdProblem::Malformed));
        }
        Ok(Self(path.0))
    }
}

// Tag colour

/// A tag's colour as `#rrggbb` in lowercase. Parsing accepts uppercase hex digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TagColor([u8; 3]);

impl fmt::Display for TagColor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [red, green, blue] = self.0;
        write!(f, "#{red:02x}{green:02x}{blue:02x}")
    }
}

impl FromStr for TagColor {
    type Err = InvalidId;

    fn from_str(input: &str) -> Result<Self, InvalidId> {
        let fail = || invalid("tag colour", input, IdProblem::Malformed);
        let hex = input.strip_prefix('#').ok_or_else(fail)?;
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(fail());
        }
        let channel = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).map_err(|_| fail());
        Ok(Self([channel(0)?, channel(2)?, channel(4)?]))
    }
}

// Reader session

/// A reading session, named by the browser tab that opened it: 1 to 64 ASCII letters,
/// digits, `-` or `_`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SessionId(String);

impl SessionId {
    pub const MAX_LEN: usize = 64;

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for SessionId {
    type Err = InvalidId;

    fn from_str(input: &str) -> Result<Self, InvalidId> {
        if input.is_empty() {
            return Err(invalid("session ID", input, IdProblem::Empty));
        }
        let allowed = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_');
        if input.len() > Self::MAX_LEN || !input.bytes().all(allowed) {
            return Err(invalid("session ID", input, IdProblem::Malformed));
        }
        Ok(Self(input.to_owned()))
    }
}

text_codec!(Doi, ArxivId, Orcid, IssnL, ContentHash, LibraryPath, NotePath, TagColor, SessionId);

#[cfg(test)]
mod tests {
    use super::*;

    fn problem<T: FromStr<Err = InvalidId> + fmt::Debug>(input: &str) -> IdProblem {
        input.parse::<T>().unwrap_err().problem
    }

    fn normal<T: FromStr<Err = InvalidId> + fmt::Display>(input: &str) -> String {
        match input.parse::<T>() {
            Ok(id) => id.to_string(),
            Err(error) => panic!("{error}"),
        }
    }

    // OpenAlex

    #[test]
    fn should_normalize_openalex_ids_when_given_urls_or_lowercase() {
        assert_eq!(normal::<OpenAlexWorkId>("https://openalex.org/W2741809807"), "W2741809807");
        assert_eq!(normal::<OpenAlexWorkId>("https://api.openalex.org/works/W12/"), "W12");
        assert_eq!(normal::<OpenAlexWorkId>("  w123\n"), "W123");
        assert_eq!(normal::<OpenAlexAuthorId>("A5023888391"), "A5023888391");
        assert_eq!(normal::<OpenAlexSourceId>("https://openalex.org/s137773608"), "S137773608");
        assert_eq!(normal::<OpenAlexTopicId>("T10017"), "T10017");
    }

    #[test]
    fn should_refuse_an_openalex_id_when_its_prefix_names_another_entity() {
        assert_eq!(
            problem::<OpenAlexWorkId>("https://openalex.org/A123"),
            IdProblem::WrongOpenAlexPrefix { expected: 'W', found: 'A' }
        );
        assert_eq!(
            problem::<OpenAlexAuthorId>("w9"),
            IdProblem::WrongOpenAlexPrefix { expected: 'A', found: 'W' }
        );
        assert!(matches!(problem::<OpenAlexTopicId>("S1"), IdProblem::WrongOpenAlexPrefix { .. }));
    }

    #[test]
    fn should_refuse_an_openalex_id_when_it_is_malformed() {
        assert_eq!(problem::<OpenAlexWorkId>(""), IdProblem::Empty);
        assert_eq!(problem::<OpenAlexWorkId>("  \t"), IdProblem::Empty);
        for junk in [
            "not an id",
            "W",
            "W12a",
            "W 12",
            "12",
            "W-12",
            "W１２３",
            "Ω123",
            "https://openalex.org/",
            "W99999999999999999999999",
            "https://doi.org/10.1/W12",
            "https://example.org/works/W12",
            "openalex.org.evil.example/W12",
            "/W12",
        ] {
            assert_eq!(problem::<OpenAlexWorkId>(junk), IdProblem::Malformed, "{junk:?}");
        }
    }

    #[test]
    fn should_store_openalex_ids_as_prefixed_text() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        let id: OpenAlexWorkId = "w42".parse().unwrap();
        let text: String = db.query_row("SELECT ?1", [id], |row| row.get(0)).unwrap();
        assert_eq!(text, "W42");
        let read = |sql: &str| db.query_row(sql, [], |row| row.get::<_, OpenAlexWorkId>(0));
        assert_eq!(read("SELECT 'W42'").unwrap(), id);
        assert!(read("SELECT 'A42'").is_err());
        assert_eq!(serde_json::to_string(&id).unwrap(), "\"W42\"");
        assert!(serde_json::from_str::<OpenAlexAuthorId>("\"W42\"").is_err());
    }

    // DOI

    #[test]
    fn should_normalize_dois_when_given_urls_prefixes_and_case() {
        assert_eq!(normal::<Doi>("https://doi.org/10.1145/ABC.123"), "10.1145/abc.123");
        assert_eq!(normal::<Doi>("doi:10.1/x"), "10.1/x");
        assert_eq!(normal::<Doi>("DOI: 10.1/X"), "10.1/x");
        assert_eq!(normal::<Doi>("HTTPS://DX.DOI.ORG/10.1000/182"), "10.1000/182");
        assert_eq!(normal::<Doi>("  10.1002/(SICI)1097-4571 \n"), "10.1002/(sici)1097-4571");
        assert_eq!(normal::<Doi>("10.5555/a/b/c"), "10.5555/a/b/c");
        assert_eq!(normal::<Doi>("10.1000.10/Ünïcode"), "10.1000.10/Ünïcode", "only ASCII is folded");
    }

    #[test]
    fn should_refuse_a_doi_when_it_is_not_a_doi() {
        assert_eq!(problem::<Doi>(""), IdProblem::Empty);
        for junk in [
            "arXiv:2101.00001",
            "978-3-16-148410-0",
            "ISBN 978-3-16-148410-0",
            "10.1234",
            "10.1234/",
            "10./abc",
            "10.12a4/abc",
            "11.1234/abc",
            "10..1/abc",
            "10.1/a b",
            "10.1/a\u{0}b",
            "https://example.org/10.1/abc",
        ] {
            assert_eq!(problem::<Doi>(junk), IdProblem::Malformed, "{junk:?}");
        }
    }

    // arXiv

    #[test]
    fn should_normalize_arxiv_ids_when_given_prefixes_urls_and_versions() {
        assert_eq!(normal::<ArxivId>("arXiv:2101.00001v3"), "2101.00001");
        assert_eq!(normal::<ArxivId>("ARXIV: 0704.0001"), "0704.0001");
        assert_eq!(normal::<ArxivId>("https://arxiv.org/abs/2312.12345v12"), "2312.12345");
        assert_eq!(normal::<ArxivId>("hep-th/9901001v2"), "hep-th/9901001");
        assert_eq!(normal::<ArxivId>("math.AG/0601001"), "math.AG/0601001");
        assert_eq!(normal::<ArxivId>(" 2101.00001 "), "2101.00001");
    }

    #[test]
    fn should_refuse_an_arxiv_id_when_it_is_malformed() {
        assert_eq!(problem::<ArxivId>("   "), IdProblem::Empty);
        for junk in [
            "2101.00001v",
            "2113.00001",
            "2100.00001",
            "2101.001",
            "2101.000001",
            "21010.0001",
            "978-3-16-148410-0",
            "10.1145/abc",
            "HEP-TH/9901001",
            "hep-th/990100",
            "math.ag/0601001",
            "hep_th/9901001",
            "２１０１.００００１",
            "v3",
        ] {
            assert_eq!(problem::<ArxivId>(junk), IdProblem::Malformed, "{junk:?}");
        }
    }

    // ORCID

    #[test]
    fn should_normalize_an_orcid_when_given_a_url_or_no_hyphens() {
        assert_eq!(normal::<Orcid>("https://orcid.org/0000-0002-1825-0097"), "0000-0002-1825-0097");
        assert_eq!(normal::<Orcid>("0000000218250097"), "0000-0002-1825-0097");
        assert_eq!(normal::<Orcid>(" 0000-0002-1694-233x "), "0000-0002-1694-233X");
    }

    #[test]
    fn should_refuse_an_orcid_when_its_shape_or_check_digit_is_wrong() {
        assert_eq!(problem::<Orcid>(""), IdProblem::Empty);
        assert_eq!(problem::<Orcid>("0000-0002-1825-0098"), IdProblem::CheckDigit);
        for junk in [
            "0000-0001",
            "0000-0002-1825-00970",
            "00000-002-1825-0097",
            "0000--0002-1825-0097",
            "0000-0002-18250097",
            "0000-000X-1825-0097",
            "０000-0002-1825-0097",
            "978-3-16-148410-0",
        ] {
            assert_eq!(problem::<Orcid>(junk), IdProblem::Malformed, "{junk:?}");
        }
    }

    // ISSN-L

    #[test]
    fn should_normalize_an_issn_when_given_no_hyphen_or_a_lowercase_x() {
        assert_eq!(normal::<IssnL>("0028-0836"), "0028-0836");
        assert_eq!(normal::<IssnL>("00280836"), "0028-0836");
        assert_eq!(normal::<IssnL>("1050-124x"), "1050-124X");
    }

    #[test]
    fn should_refuse_an_issn_when_its_shape_or_check_digit_is_wrong() {
        assert_eq!(problem::<IssnL>("0028-0837"), IdProblem::CheckDigit);
        for junk in ["0028-083", "0028_0836", "002-80836", "978-3-16-148410-0", "ISSN 0028-0836", "Ⅰ028-0836"]
        {
            assert_eq!(problem::<IssnL>(junk), IdProblem::Malformed, "{junk:?}");
        }
    }

    // Content hash

    #[test]
    fn should_parse_a_content_hash_when_given_64_hex_digits_in_either_case() {
        let lower = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        assert_eq!(normal::<ContentHash>(&lower.to_ascii_uppercase()), lower);
        let hash: ContentHash = lower.parse().unwrap();
        assert_eq!(hash.digest()[0], 0xe3);
        assert_eq!(ContentHash::from_digest(*hash.digest()), hash);
    }

    #[test]
    fn should_refuse_a_content_hash_when_its_length_or_digits_are_wrong() {
        assert_eq!(problem::<ContentHash>(""), IdProblem::Empty);
        let short = "e3b0c44298fc1c149afbf4c8996fb924";
        let wrong_digit = format!("{}g", "0".repeat(63));
        let unicode = format!("{}é", "0".repeat(63));
        for junk in [short, wrong_digit.as_str(), unicode.as_str(), "0".repeat(65).as_str()] {
            assert_eq!(problem::<ContentHash>(junk), IdProblem::Malformed, "{junk:?}");
        }
    }

    #[test]
    fn should_describe_the_kind_and_input_when_parsing_fails() {
        let error = "10.1234".parse::<Doi>().unwrap_err();
        assert_eq!(error.to_string(), "\"10.1234\" is not a valid DOI: it does not have the expected shape");
    }

    #[test]
    fn should_refuse_a_library_path_when_it_is_absolute_empty_or_climbs_out() {
        assert_eq!(normal::<LibraryPath>("Fetched/a b.pdf"), "Fetched/a b.pdf");
        assert_eq!(problem::<LibraryPath>(""), IdProblem::Empty);
        for junk in
            ["/etc/passwd", "../a.pdf", "a/../../b.pdf", "a//b.pdf", "./a.pdf", "a/", "a\\b.pdf", "a\0.pdf"]
        {
            assert_eq!(problem::<LibraryPath>(junk), IdProblem::Malformed, "{junk:?}");
        }
    }

    // Reader session

    #[test]
    fn should_refuse_a_session_id_when_it_is_empty_long_or_has_other_characters() {
        assert_eq!(normal::<SessionId>("tab-3f2a_9"), "tab-3f2a_9");
        assert_eq!(problem::<SessionId>(""), IdProblem::Empty);
        for input in ["a b", "a/b", "ä", "x".repeat(65).as_str(), "../x", "a\n"] {
            assert_eq!(problem::<SessionId>(input), IdProblem::Malformed, "{input:?}");
        }
        assert!("x".repeat(64).parse::<SessionId>().is_ok());
    }

    // Note path

    #[test]
    fn should_replace_the_extension_with_md_when_naming_a_files_note() {
        let note = |path: &str| NotePath::for_file(&path.parse().unwrap()).to_string();
        assert_eq!(note("Author - Paper.pdf"), "Author - Paper.md");
        assert_eq!(note("Fetched/日本語 - Author.PDF"), "Fetched/日本語 - Author.md");
        assert_eq!(note("v1.2/paper"), "v1.2/paper.md");
        assert_eq!(note("a/.hidden"), "a/.hidden.md");
        assert_eq!(note("Paper.v2.epub"), "Paper.v2.md");
        let copy = NotePath::for_copy(&"Fetched/Paper.pdf".parse().unwrap(), CopyId(12));
        assert_eq!(copy.to_string(), "Fetched/Paper (copy 12).md");
    }

    #[test]
    fn should_drop_the_directory_and_extension_when_taking_a_files_stem() {
        let stem = |path: &str| path.parse::<LibraryPath>().unwrap().stem().to_owned();
        assert_eq!(stem("Fetched/Smith - 2020 - On Things.pdf"), "Smith - 2020 - On Things");
        assert_eq!(stem("noext"), "noext");
        assert_eq!(stem("a.b.c.pdf"), "a.b.c");
        assert_eq!(stem("v1.2/paper"), "paper");
        assert_eq!(stem("a/.hidden"), ".hidden");
    }

    #[test]
    fn should_refuse_a_note_path_when_it_escapes_the_root_or_is_not_markdown() {
        for input in
            ["../Paper.md", "/Paper.md", "a/../../b.md", "a\\b.md", "", "Paper.txt", "a/.md", "a//b.md"]
        {
            assert!(input.parse::<NotePath>().is_err(), "{input:?}");
        }
        assert_eq!(normal::<NotePath>("Fetched/Paper.md"), "Fetched/Paper.md");
    }

    // Tag colour

    #[test]
    fn should_lowercase_a_tag_colour_when_given_uppercase_hex() {
        assert_eq!(normal::<TagColor>("#1A2b3C"), "#1a2b3c");
        assert_eq!(normal::<TagColor>("#000000"), "#000000");
        for input in ["", "#", "1a2b3c", "#1a2b3", "#1a2b3c4", "#gggggg", "red", "#1a2b3ä"] {
            assert_eq!(problem::<TagColor>(input), IdProblem::Malformed, "{input:?}");
        }
    }
}
