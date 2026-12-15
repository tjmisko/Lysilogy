//! Closed vocabularies. Each term's text is exactly what the schema's CHECK constraint
//! allows, and the same text is used in JSON.

use std::fmt;
use std::str::FromStr;

/// A closed vocabulary stored as text.
pub trait Term: Copy + Eq + fmt::Display + FromStr<Err = UnknownTerm> + 'static {
    /// Every term, in declaration order.
    const ALL: &'static [Self];

    fn as_str(self) -> &'static str;
}

/// Text that is not a term of the vocabulary it was parsed as.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{input:?} is not a valid {vocabulary}")]
pub struct UnknownTerm {
    pub vocabulary: &'static str,
    pub input: String,
}

macro_rules! vocabulary {
    ($(
        $(#[$meta:meta])*
        $name:ident ($label:literal) { $($(#[$variant_meta:meta])* $variant:ident = $text:literal),+ $(,)? }
    )*) => {$(
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum $name {
            $($(#[$variant_meta])* $variant),+
        }

        impl Term for $name {
            const ALL: &'static [Self] = &[$(Self::$variant),+];

            fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text),+
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.pad(self.as_str())
            }
        }

        impl FromStr for $name {
            type Err = UnknownTerm;

            fn from_str(text: &str) -> Result<Self, UnknownTerm> {
                match text {
                    $($text => Ok(Self::$variant),)+
                    _ => Err(UnknownTerm { vocabulary: $label, input: text.to_owned() }),
                }
            }
        }

        text_codec!($name);
    )*};
}

vocabulary! {
    /// What kind of publication a work is. The terms are OpenAlex's work types
    /// (help.openalex.org/data/work-types, December 2026), so ingest stores OpenAlex's
    /// `type` as given; a type added later reads as `Other`. `grant` and `libguides` are
    /// no longer OpenAlex types but stay so older records keep their kind.
    WorkKind ("work kind") {
        Article = "article",
        Book = "book",
        BookChapter = "book-chapter",
        BookReview = "book-review",
        ConferenceAbstract = "conference-abstract",
        ConferencePaper = "conference-paper",
        DataPaper = "data-paper",
        Dataset = "dataset",
        Dissertation = "dissertation",
        Editorial = "editorial",
        Erratum = "erratum",
        Grant = "grant",
        Letter = "letter",
        Libguides = "libguides",
        Other = "other",
        Paratext = "paratext",
        PeerReview = "peer-review",
        Preprint = "preprint",
        ReferenceEntry = "reference-entry",
        Report = "report",
        Retraction = "retraction",
        Review = "review",
        Software = "software",
        SoftwarePaper = "software-paper",
        Standard = "standard",
        StudyRegistration = "study-registration",
        SupplementaryMaterials = "supplementary-materials",
    }

    /// What kind of venue publishes works. The terms are OpenAlex's source types; a
    /// preprint server is a repository.
    VenueKind ("venue kind") {
        Journal = "journal",
        Repository = "repository",
        Conference = "conference",
        EbookPlatform = "ebook platform",
        BookSeries = "book series",
        Metadata = "metadata",
        Other = "other",
    }

    /// The file format of a copy.
    CopyFormat ("copy format") {
        Pdf = "pdf",
        Epub = "epub",
    }

    /// Which version of a work a copy holds.
    CopyVersion ("copy version") {
        Preprint = "preprint",
        Published = "published",
        Unknown = "unknown",
    }

    /// Why a work cites another.
    CitationRole ("citation role") {
        Background = "background",
        UsesMethod = "uses_method",
        UsesData = "uses_data",
        Extends = "extends",
        Supports = "supports",
        Contrasts = "contrasts",
        Critiques = "critiques",
        Compares = "compares",
        Other = "other",
    }

    /// How much a citing work does with the work it cites.
    Engagement ("citation engagement") {
        /// Takes a method, data or result from it, tests, extends or disputes it, or
        /// measures against it.
        Substantive = "substantive",
        /// Mentions it in passing, often as one of several works in one bracket.
        Perfunctory = "perfunctory",
        /// The citing passages do not show why it is cited.
        NotShown = "not_shown",
    }

    /// Where a value came from, in order of precedence: the first wins when sources
    /// disagree.
    Source ("source") {
        User = "user",
        Publisher = "publisher",
        OpenAlex = "openalex",
        SemanticScholar = "semantic_scholar",
        Paper = "paper",
        Model = "model",
    }

    /// Whether an assertion has been reviewed.
    AssertionStatus ("assertion status") {
        Proposed = "proposed",
        Accepted = "accepted",
        Rejected = "rejected",
    }

    /// The kind of node an assertion describes.
    SubjectKind ("assertion subject") {
        Work = "work",
        Cites = "cites",
        Person = "person",
        Venue = "venue",
    }

    /// A printed outline entry or a logical unit of a copy.
    SectionKind ("section kind") {
        Outline = "outline",
        Unit = "unit",
    }

    /// How far the user has read a work.
    ReadingStatus ("reading status") {
        Unread = "unread",
        Reading = "reading",
        Read = "read",
    }

    /// What a node of a reading list stands for.
    ListNodeKind ("list node kind") {
        Work = "work",
        Topic = "topic",
        Claim = "claim",
    }

    /// How two nodes of a reading list relate.
    ListEdgeKind ("list edge kind") {
        Prerequisite = "prerequisite",
        Covers = "covers",
        Subtopic = "subtopic",
    }

    /// The state of one model call.
    ModelRunStatus ("model run status") {
        Running = "running",
        Succeeded = "succeeded",
        Failed = "failed",
    }

    /// Why a model run failed.
    RunFailure ("run failure") {
        /// The request did not complete: transport, HTTP or API error.
        Request = "request",
        /// The provider's safety classifiers or the model declined.
        Refusal = "refusal",
        /// The output hit the token limit before it was complete.
        Truncated = "truncated",
        /// The output did not parse or broke a rule the schema cannot state.
        Schema = "schema",
    }

    /// A field a model fills for one paper.
    Task ("task") {
        /// The printed outline and the logical units.
        Structure = "structure",
        /// Thesis, paper type, headline result and a read, skim or glance judgment.
        Glance = "glance",
        /// Terms a newcomer needs.
        Glossary = "glossary",
    }

    /// Who serves a model over HTTP.
    ProviderKind ("provider") {
        Anthropic = "anthropic",
        OpenRouter = "openrouter",
    }

    /// What a paper mainly contributes.
    PaperType ("paper type") {
        Survey = "survey",
        Method = "method",
        Empirical = "empirical",
        Theory = "theory",
        Dataset = "dataset",
        Position = "position",
        Replication = "replication",
        Resource = "resource",
    }

    /// How much attention a paper deserves from a newcomer to its field.
    ReadingDepth ("reading depth") {
        Read = "read",
        Skim = "skim",
        Glance = "glance",
    }

    /// Who made a highlight.
    HighlightOrigin ("highlight origin") {
        User = "user",
        Model = "model",
    }

    /// What a highlighted passage does in its paper.
    HighlightKind ("highlight kind") {
        Thesis = "thesis",
        Definition = "definition",
        Evidence = "evidence",
        Qualification = "qualification",
        Note = "note",
    }

    /// A reader action recorded in history.
    EventKind ("event kind") {
        PaperOpened = "paper_opened",
        PaperLeft = "paper_left",
        ViewChanged = "view_changed",
        SectionFocused = "section_focused",
        FigureViewed = "figure_viewed",
        /// The reader reached a page; the newest is the reading position.
        PageReached = "page_reached",
        SearchRun = "search_run",
        QuestionAsked = "question_asked",
        LinkFollowed = "link_followed",
        DigestOpened = "digest_opened",
        GraphOpened = "graph_opened",
        WorkInspected = "work_inspected",
        ListOpened = "list_opened",
        ListChanged = "list_changed",
    }

    /// How the reader wants a work shown in graph views.
    WorkMark ("work mark") {
        Pinned = "pinned",
        Downplayed = "downplayed",
        Hidden = "hidden",
    }

    /// How ingest found the work a copy belongs to.
    Identification ("identification") {
        /// A DOI in the PDF's metadata or first pages.
        Doi = "doi",
        /// An arXiv ID in the PDF's metadata or first pages.
        Arxiv = "arxiv",
        /// An OpenAlex title search with a title from page 1.
        TitleSearch = "title_search",
        /// No identifier and no confident title match.
        Unidentified = "unidentified",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trips<T: Term + fmt::Debug>() {
        for term in T::ALL {
            assert_eq!(term.as_str().parse::<T>().unwrap(), *term);
            assert_eq!(term.to_string(), term.as_str());
        }
    }

    #[test]
    fn should_parse_every_term_back_when_printed() {
        round_trips::<WorkKind>();
        round_trips::<VenueKind>();
        round_trips::<CopyFormat>();
        round_trips::<CopyVersion>();
        round_trips::<CitationRole>();
        round_trips::<Engagement>();
        round_trips::<Source>();
        round_trips::<AssertionStatus>();
        round_trips::<SubjectKind>();
        round_trips::<SectionKind>();
        round_trips::<ReadingStatus>();
        round_trips::<ListNodeKind>();
        round_trips::<ListEdgeKind>();
        round_trips::<ModelRunStatus>();
        round_trips::<HighlightOrigin>();
        round_trips::<Identification>();
        round_trips::<HighlightKind>();
        round_trips::<EventKind>();
        round_trips::<WorkMark>();
        round_trips::<RunFailure>();
        round_trips::<Task>();
        round_trips::<ProviderKind>();
        round_trips::<PaperType>();
        round_trips::<ReadingDepth>();
    }

    #[test]
    fn should_refuse_a_term_when_its_case_spacing_or_spelling_differs() {
        for text in ["Background", " background", "background ", "uses-method", "", "backgröund"] {
            let error = text.parse::<CitationRole>().unwrap_err();
            assert_eq!(error.input, text);
            assert_eq!(error.vocabulary, "citation role");
        }
        assert!("journal article".parse::<WorkKind>().is_err());
    }

    #[test]
    fn should_say_valid_vocabulary_when_a_term_is_unknown() {
        let error = "nonsense".parse::<EventKind>().unwrap_err();
        assert_eq!(error.to_string(), "\"nonsense\" is not a valid event kind");
    }

    #[test]
    fn should_use_the_stored_text_when_serializing_to_json() {
        assert_eq!(serde_json::to_string(&Engagement::NotShown).unwrap(), "\"not_shown\"");
        assert_eq!(serde_json::to_string(&VenueKind::BookSeries).unwrap(), "\"book series\"");
        assert_eq!(serde_json::from_str::<WorkKind>("\"book-chapter\"").unwrap(), WorkKind::BookChapter);
        assert!(serde_json::from_str::<Source>("\"OpenAlex\"").is_err());
        assert!(serde_json::from_str::<Source>("3").is_err());
    }

    #[test]
    fn should_refuse_unknown_text_when_read_from_sql() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        let read = |sql: &str| db.query_row(sql, [], |row| row.get::<_, ReadingStatus>(0));
        assert_eq!(read("SELECT 'reading'").unwrap(), ReadingStatus::Reading);
        assert!(read("SELECT 'skimmed'").is_err());
        assert!(read("SELECT 1").is_err());
    }
}
