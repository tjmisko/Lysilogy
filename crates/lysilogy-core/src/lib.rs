//! Domain types for the Lysilogy literature viewer.
//!
//! This crate holds pure data types and identifiers and performs no I/O. Database,
//! ingestion, and API concerns live in the sibling crates.

pub mod claim;
pub mod curation;
pub mod document;
pub mod entry;
pub mod expansion;
pub mod id;
pub mod identifier;
pub mod list;
pub mod list_graph;
pub mod names;
pub mod person_name;
pub mod prominence;
pub mod provenance;
pub mod state;
pub mod title;
pub mod work;

pub use claim::{
    Ablation, CLAIM_CANDIDATES_MAX, Claim, ClaimEvidence, ClaimOutcome, ClaimVerdict,
    IdentifierLookup, LocalWork, ProviderRecord, TitleSearch, decide_claim, decide_claim_with,
};
pub use curation::{CurationError, TAG_PALETTE, TagColor, TagName, parse_mark_note};
pub use document::{Document, DocumentVersion, ScannedFile};
pub use entry::BibliographyEntry;
pub use expansion::{
    WALK_DEPTH_MAX, WALK_EXPANSIONS_MAX, WALK_FANOUT_MAX, WalkBounds, WalkBoundsError,
};
pub use id::{
    AssertionId, BlobId, DocumentId, DocumentVersionId, EntryId, FieldClaimId, GenerationId,
    IdError, IdentifierId, ListId, MentionId, NodeId, RelationshipClaimId, SourceRecordId, TagId,
    WorkId, WorkVersionId, WorkspaceId,
};
pub use identifier::{DetectedIdentifier, extract as extract_identifiers, front_matter};
pub use list::{
    LIST_DESCRIPTION_MAX_CHARS, LIST_EDGES_MAX, LIST_TITLE_FALLBACK, LIST_TITLE_MAX_CHARS,
    LIST_TOPIC_LABEL_MAX_CHARS, LIST_TOPICS_MAX, LIST_WORKS_MAX, ListError, ListOrderItem,
    ListTitle, RAMP_PATH_MAX, TopicLabel, default_list_title, parse_list_description,
    suggest_order,
};
pub use list_graph::{
    EdgeRejection, LinearItem, ListEdge, frontier, linearize, unmet_prerequisites, validate_edge,
};
pub use names::first_author_family;
pub use person_name::{ParsedName, parse_name};
pub use prominence::{
    PROMINENCE_SIGNALS_VERSION, ProminenceComponents, ProminenceSignals, prominence_components,
    prominence_score,
};
pub use state::{
    AcquisitionState, AssertionStatus, CandidateOrigin, CitationStyle, ClaimConfidence,
    ClaimOrigin, ClaimState, ContextRelation, Coverage, DecisionKind, DocumentFormat, EdgeKind,
    EdgeSource, ExpansionDirection, ExpansionMethod, ExpansionState, ExpansionUnavailableReason,
    FieldKind, FieldState, GenerationState, IdentifierScheme, IdentifierStatus, ListOrigin,
    ListReview, NodeKind, NodeSource, ParseStateError, ProvenanceField, ReadingStatus,
    RelationshipOrigin, ResolutionMethod, ResolutionStatus, ReviewState, TagKind,
    UnavailableReason, UploadState, VersionKind, Visibility, WorkKind, WorkLinkMethod, WorkMark,
};
pub use title::{title_key, title_similarity};
pub use work::{Work, WorkIdentifier, WorkVersion, WorkVersionIdentifier};
