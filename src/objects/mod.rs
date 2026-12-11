//! Deterministic, paper-local objects derived from a particular reading index.
//!
//! Two derivations exist. The text-only one is cheap and computed on demand; it
//! is never persisted. The graphics-aware one runs `mutool` per figure page,
//! takes seconds per paper, and is persisted in `objects.json` by the background
//! object worker. Enrichment belongs in a separate artifact and never changes
//! these source facts.

use std::{collections::BTreeSet, path::Path};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    Error, Result,
    domain::{PaperId, TextRect},
    source_index::{
        FIGURE_DETECTOR_VERSION, Figure, IndexDocument, RegionSource, detect_figures,
        detect_figures_with_images, graphics,
    },
    store::write_atomic,
};

pub mod grades;

pub const OBJECTS_FILE: &str = "objects.json";
pub const ENRICHMENT_FILE: &str = "objects-enrichment.json";
pub const SCHEMA_VERSION: u16 = 1;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ObjectsArtifact {
    pub schema_version: u16,
    pub paper_id: PaperId,
    /// Opaque fingerprint (`IndexDocument.etag`) of the exact persisted index.
    /// A rebuilt index has a new generation even when the PDF is unchanged.
    pub reading_index_generation: String,
    /// Current derived figure/table behavior, independent of native schema/version.
    #[serde(default)]
    pub figure_detector_version: u16,
    /// Fingerprint of the exact native generation, detector version and, when
    /// present, the graphics evidence generation.
    #[serde(default)]
    pub figure_detector_generation: String,
    /// Optional PDF placements, independently versioned from immutable native text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graphics: Option<graphics::GraphicsEvidence>,
    pub objects: Vec<PaperObject>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PaperObject {
    /// Stable within this paper; independent of cache generation and model output.
    pub id: String,
    #[serde(flatten)]
    pub kind: PaperObjectKind,
    pub label: String,
    pub page: u32,
    /// Authored caption, statement, equation, or raw bibliography entry.
    pub text: String,
    /// Coordinates of `text`, distinct from surrounding diagram/table membership.
    pub anchor: ReadingIndexAnchor,
    /// Disjoint source members of the object (such as diagram labels and cells).
    /// Empty means no membership beyond the authored text has been identified.
    pub member_anchors: Vec<ReadingIndexAnchor>,
    /// Conservative detector candidate in PDF points, not verified segmentation.
    pub region: Option<TextRect>,
    /// Which evidence drew `region`; absent when there is no region.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region_source: Option<RegionSource>,
    /// Preserve the detector's confidence label without inventing a numeric score.
    pub confidence: String,
    pub mentions: Vec<ObjectMention>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PaperObjectKind {
    Figure,
    Table,
    Equation,
    Statement { statement_kind: StatementKind },
    Proof { statement_id: Option<String> },
    Algorithm,
    BibEntry,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatementKind {
    Theorem,
    Lemma,
    Proposition,
    Corollary,
    Definition,
    Remark,
}

/// Half-open UTF-16 code-unit offsets into the complete reading-index text.
///
/// These are never layout token IDs, byte offsets, or page-relative offsets.
/// The containing artifact supplies the generation needed to resolve them.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReadingIndexAnchor {
    pub page: u32,
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ObjectMention {
    pub anchor: ReadingIndexAnchor,
    pub rects: Vec<TextRect>,
}

impl ObjectsArtifact {
    /// Text-only objects for this exact index. Cheap; never persisted.
    #[must_use]
    pub fn from_reading_index(paper_id: &PaperId, document: &IndexDocument) -> Self {
        Self::from_figures(paper_id, document, &detect_figures(&document.index))
    }

    fn from_figures(paper_id: &PaperId, document: &IndexDocument, figures: &[Figure]) -> Self {
        let mut ids = BTreeSet::new();
        let objects = figures
            .iter()
            .map(|figure| {
                let mut object = PaperObject::from_figure(figure);
                let base_id = object.id.clone();
                let mut occurrence = 1_u32;
                while !ids.insert(object.id.clone()) {
                    occurrence += 1;
                    object.id = format!("{base_id}-{occurrence}");
                }
                object
            })
            .collect();
        Self {
            schema_version: SCHEMA_VERSION,
            paper_id: paper_id.clone(),
            reading_index_generation: document.etag.clone(),
            figure_detector_version: FIGURE_DETECTOR_VERSION,
            figure_detector_generation: figure_detector_generation(&document.etag),
            graphics: None,
            objects,
        }
    }

    /// Whether the graphics step actually ran a tool, rather than recording
    /// that `mutool` was unavailable.
    #[must_use]
    pub fn has_graphics_tool(&self) -> bool {
        self.graphics
            .as_ref()
            .is_some_and(|evidence| evidence.tool_sha256.is_some())
    }
}

#[must_use]
pub fn figure_detector_generation(native_generation: &str) -> String {
    format!(
        "{:x}",
        Sha256::digest(format!(
            "figures:{FIGURE_DETECTOR_VERSION}:{native_generation}"
        ))
    )
}

#[must_use]
pub fn source_detector_generation(native_generation: &str, graphics_generation: &str) -> String {
    format!(
        "{:x}",
        Sha256::digest(format!(
            "figures:{FIGURE_DETECTOR_VERSION}:{native_generation}:graphics:{graphics_generation}"
        ))
    )
}

fn figure_pages(document: &IndexDocument) -> Vec<u32> {
    detect_figures(&document.index)
        .iter()
        .map(|figure| figure.page)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

async fn derive_source(
    source: &Path,
    paper_id: &PaperId,
    document: &IndexDocument,
    prepared: graphics::PreparedGraphics,
) -> Result<ObjectsArtifact> {
    let graphics = graphics::collect(source, document, &figure_pages(document), prepared).await?;
    let mut artifact = ObjectsArtifact::from_figures(
        paper_id,
        document,
        &detect_figures_with_images(&document.index, &graphics.evidence.pages),
    );
    artifact.figure_detector_generation =
        source_detector_generation(&document.etag, &graphics.evidence.generation);
    artifact.graphics = Some(graphics.evidence);
    Ok(artifact)
}

/// The graphics-aware derivation, cached in `objects.json`.
///
/// A previous artifact is reused only when the index generation, detector, PDF bytes, tools and
/// figure pages all still match. Never rewrites the native index or the PDF.
pub async fn load_or_build_from_source(
    source: &Path,
    directory: &Path,
    paper_id: &PaperId,
    document: &IndexDocument,
) -> Result<ObjectsArtifact> {
    let prepared = graphics::prepare(source, document).await?;
    let path = directory.join(OBJECTS_FILE);
    if let Ok(bytes) = tokio::fs::read(&path).await
        && let Ok(cached) = serde_json::from_slice::<ObjectsArtifact>(&bytes)
        && cached.schema_version == SCHEMA_VERSION
        && cached.paper_id == *paper_id
        && cached.reading_index_generation == document.etag
        && cached.figure_detector_version == FIGURE_DETECTOR_VERSION
        && let Some(evidence) = &cached.graphics
        && evidence.reusable_for(&prepared)
        && evidence
            .pages
            .iter()
            .map(|page| page.page)
            .collect::<Vec<_>>()
            == figure_pages(document)
        && cached.figure_detector_generation
            == source_detector_generation(&document.etag, &evidence.generation)
    {
        return Ok(cached);
    }
    let artifact = derive_source(source, paper_id, document, prepared).await?;
    tokio::fs::create_dir_all(directory)
        .await
        .map_err(|error| Error::io(directory, error))?;
    write_atomic(&path, &serde_json::to_vec(&artifact)?).await?;
    Ok(artifact)
}

/// A persisted graphics artifact for exactly this index generation.
///
/// Never hashes the PDF or runs tools. The index generation already changes
/// whenever the PDF does, so this is safe to call on every request. Results
/// derived without a graphics tool are not "ready": they add nothing to the
/// text-only regions.
pub async fn load_ready(
    directory: &Path,
    paper_id: &PaperId,
    document: &IndexDocument,
) -> Option<ObjectsArtifact> {
    let bytes = tokio::fs::read(directory.join(OBJECTS_FILE)).await.ok()?;
    let cached = serde_json::from_slice::<ObjectsArtifact>(&bytes).ok()?;
    let evidence = cached.graphics.as_ref()?;
    (cached.schema_version == SCHEMA_VERSION
        && cached.paper_id == *paper_id
        && cached.reading_index_generation == document.etag
        && cached.figure_detector_version == FIGURE_DETECTOR_VERSION
        && evidence.version == graphics::VERSION
        && evidence.native_generation == document.etag
        && evidence.tool_sha256.is_some()
        && cached.figure_detector_generation
            == source_detector_generation(&document.etag, &evidence.generation))
    .then_some(cached)
}

/// Reading-index figures recomputed with the artifact's graphics evidence, so
/// every reader feature that uses `figures` sees the better regions.
#[must_use]
pub fn figures_with_graphics(document: &IndexDocument, artifact: &ObjectsArtifact) -> Vec<Figure> {
    artifact.graphics.as_ref().map_or_else(
        || detect_figures(&document.index),
        |evidence| detect_figures_with_images(&document.index, &evidence.pages),
    )
}

impl PaperObject {
    fn from_figure(figure: &Figure) -> Self {
        let table = figure.kind == "table" || figure.id.starts_with("table-");
        let id = if table {
            figure
                .id
                .strip_prefix("table-")
                .map(|label| format!("tab-{label}"))
        } else {
            figure
                .id
                .strip_prefix("figure-")
                .map(|label| format!("fig-{label}"))
        }
        .unwrap_or_else(|| figure.id.clone());
        Self {
            id,
            kind: if table {
                PaperObjectKind::Table
            } else {
                PaperObjectKind::Figure
            },
            label: figure.label.clone(),
            page: figure.page,
            text: figure.caption.clone(),
            anchor: ReadingIndexAnchor {
                page: figure.page,
                start: figure.start,
                end: figure.end,
            },
            member_anchors: figure
                .spans
                .iter()
                .map(|span| ReadingIndexAnchor {
                    page: figure.page,
                    start: span.start,
                    end: span.end,
                })
                .collect(),
            region: figure.rect,
            region_source: figure.region_source,
            confidence: figure.confidence.clone(),
            mentions: figure
                .references
                .iter()
                .map(|reference| ObjectMention {
                    anchor: ReadingIndexAnchor {
                        page: reference.page,
                        start: reference.start,
                        end: reference.end,
                    },
                    rects: reference.rects.clone(),
                })
                .collect(),
        }
    }
}

/// A graphics artifact for `document`, as if `mutool` had run and found
/// `images` on page 1.
#[cfg(test)]
pub(crate) fn graphics_fixture(
    paper_id: &PaperId,
    document: &IndexDocument,
    images: Vec<TextRect>,
) -> ObjectsArtifact {
    use graphics::{GraphicsEvidence, PageGraphics};

    let evidence = GraphicsEvidence {
        version: graphics::VERSION,
        native_generation: document.etag.clone(),
        pdf_sha256: "a".repeat(64),
        tool_sha256: Some("b".repeat(64)),
        tool_path: Some("/usr/bin/mutool".into()),
        mask_runtime: None,
        cache_key: "key".into(),
        generation: "graphics-generation".into(),
        pages: vec![PageGraphics {
            page: 1,
            status: "complete".into(),
            trace_sha256: None,
            images,
            unsupported_images: 0,
            mask: None,
            vectors: None,
        }],
    };
    let mut artifact = ObjectsArtifact::from_figures(
        paper_id,
        document,
        &detect_figures_with_images(&document.index, &evidence.pages),
    );
    artifact.figure_detector_generation =
        source_detector_generation(&document.etag, &evidence.generation);
    artifact.graphics = Some(evidence);
    artifact
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::source_index::{
        Paragraph, Provenance, ReadingIndex, ReadingPage, ReadingToken,
        SCHEMA_VERSION as INDEX_SCHEMA_VERSION, TextObjects,
    };

    fn paper_id() -> PaperId {
        PaperId::from_relative_path(Path::new("fixture.pdf"))
    }

    fn document() -> IndexDocument {
        let mut index: ReadingIndex = serde_json::from_value(json!({
            "schema_version": INDEX_SCHEMA_VERSION,
            "text": "😀 Figure 3. A caption. Diagram. See Figure 3.",
            "pages": [], "tokens": [],
            "objects": {"word": [], "WORD": [], "sentence": [], "paragraph": []},
            "figures": [{
                "id": "figure-3", "kind": "figure", "label": "Figure 3", "page": 1,
                "caption": "Figure 3. A caption.", "start": 3, "end": 23,
                "spans": [{"start": 3, "end": 23}, {"start": 24, "end": 32}],
                "rect": {"x_min": 1.0, "y_min": 2.0, "x_max": 100.0, "y_max": 110.0},
                "confidence": "candidate", "references": [{
                    "page": 1, "start": 37, "end": 45,
                    "rects": [{"x_min": 1.0, "y_min": 120.0, "x_max": 70.0, "y_max": 130.0}]
                }]
            }], "gaps": []
        }))
        .unwrap();
        index.pages = serde_json::from_value(json!([{"number":1,"width":600.0,"height":800.0,"start":0,"end":46,"provenance":"native","confidence":null}])).unwrap();
        index.objects.paragraph = serde_json::from_value(json!([
            {"start":3,"end":23,"kind":"caption"}, {"start":24,"end":32,"kind":"float"}, {"start":33,"end":46,"kind":"body"}
        ])).unwrap();
        for (start, end, text, x, y) in [
            (3, 9, "Figure", 10.0, 200.0),
            (10, 12, "3.", 45.0, 200.0),
            (13, 14, "A", 60.0, 200.0),
            (15, 23, "caption.", 70.0, 200.0),
            (24, 32, "Diagram.", 10.0, 100.0),
            (33, 36, "See", 10.0, 300.0),
            (37, 43, "Figure", 40.0, 300.0),
            (44, 46, "3.", 80.0, 300.0),
        ] {
            index.tokens.push(serde_json::from_value(json!({"start":start,"end":end,"text":text,"page":1,"rects":[{"x_min":x,"x_max":x+30.0,"y_min":y,"y_max":y+10.0}],"provenance":"native"})).unwrap());
        }
        IndexDocument {
            index,
            etag: "\"generation-1\"".into(),
        }
    }

    #[tokio::test]
    async fn should_replace_native_only_objects_when_the_source_factory_supplies_a_new_generation()
    {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("synthetic.pdf");
        // No caption pages means no native command; this test exercises source
        // identity and cache invalidation independently of installed tools.
        tokio::fs::write(&source, b"independently specified source")
            .await
            .unwrap();
        let mut document = document();
        document.index.objects.paragraph.clear();
        let id = paper_id();
        let original = ObjectsArtifact::from_reading_index(&id, &document);
        let native_before = serde_json::to_vec(&document.index).unwrap();
        let current = load_or_build_from_source(&source, directory.path(), &id, &document)
            .await
            .unwrap();
        assert!(current.graphics.is_some());
        assert!(current.objects.is_empty());
        assert_ne!(
            current.figure_detector_generation,
            original.figure_detector_generation
        );
        assert_eq!(serde_json::to_vec(&document.index).unwrap(), native_before);
        let reused = load_or_build_from_source(&source, directory.path(), &id, &document)
            .await
            .unwrap();
        assert_eq!(
            serde_json::to_value(&current).unwrap(),
            serde_json::to_value(reused).unwrap()
        );
        tokio::fs::write(&source, b"independently changed source")
            .await
            .unwrap();
        let changed = load_or_build_from_source(&source, directory.path(), &id, &document)
            .await
            .unwrap();
        assert_ne!(
            current.figure_detector_generation,
            changed.figure_detector_generation
        );
        assert_eq!(
            changed.reading_index_generation,
            current.reading_index_generation
        );
    }

    #[test]
    fn should_preserve_detector_evidence_when_wrapping_figures_and_tables() {
        let mut document = document();
        let mut table = document.index.figures[0].clone();
        table.id = "table-2".into();
        table.kind = "table".into();
        table.label = "Table 2".into();
        table.rect = None;
        document.index.figures.push(table);
        let artifact =
            ObjectsArtifact::from_figures(&paper_id(), &document, &document.index.figures);
        assert_eq!(artifact.objects.len(), 2);
        let figure = &artifact.objects[0];
        assert_eq!(figure.id, "fig-3");
        assert_eq!(figure.kind, PaperObjectKind::Figure);
        assert_eq!(figure.label, "Figure 3");
        assert_eq!(figure.text, document.index.figures[0].caption);
        assert_eq!(figure.confidence, "candidate");
        assert_eq!(
            figure.anchor,
            ReadingIndexAnchor {
                page: 1,
                start: 3,
                end: 23
            }
        );
        assert_eq!(
            figure.member_anchors,
            vec![
                ReadingIndexAnchor {
                    page: 1,
                    start: 3,
                    end: 23
                },
                ReadingIndexAnchor {
                    page: 1,
                    start: 24,
                    end: 32
                },
            ]
        );
        assert_eq!(figure.region, document.index.figures[0].rect);
        assert_eq!(figure.mentions[0].anchor.start, 37);
        assert_eq!(figure.mentions[0].anchor.end, 45);
        assert_eq!(
            figure.mentions[0].rects,
            document.index.figures[0].references[0].rects
        );
        assert_eq!(artifact.objects[1].id, "tab-2");
        assert_eq!(artifact.objects[1].kind, PaperObjectKind::Table);
        assert!(artifact.objects[1].region.is_none());
    }

    #[test]
    fn should_keep_object_ids_stable_when_unchanged_index_is_rebuilt() {
        let original = document();
        let mut rebuilt = original.clone();
        rebuilt.etag = "\"generation-2\"".into();
        let first = ObjectsArtifact::from_reading_index(&paper_id(), &original);
        let second = ObjectsArtifact::from_reading_index(&paper_id(), &rebuilt);
        assert_ne!(
            first.reading_index_generation,
            second.reading_index_generation
        );
        assert_eq!(
            serde_json::to_value(first.objects).unwrap(),
            serde_json::to_value(second.objects).unwrap()
        );
    }

    #[tokio::test]
    async fn should_keep_object_ids_stable_when_native_pdf_index_is_rebuilt() {
        use crate::source_index::{
            BuildPriority, load_or_build_priority,
            test_support::{has_pdftotext, native_pdf},
        };

        if !has_pdftotext() {
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("fixture.pdf");
        tokio::fs::write(
            &source,
            native_pdf("Figure 3. A small diagram is described by this generated native caption."),
        )
        .await
        .unwrap();
        let artifacts = directory.path().join("artifacts");
        let original =
            load_or_build_priority(&source, &artifacts, false, BuildPriority::Interactive)
                .await
                .unwrap();
        let rebuilt = load_or_build_priority(&source, &artifacts, true, BuildPriority::Interactive)
            .await
            .unwrap();
        let first = ObjectsArtifact::from_reading_index(&paper_id(), &original);
        let second = ObjectsArtifact::from_reading_index(&paper_id(), &rebuilt);
        assert_eq!(
            first.objects.first().map(|object| object.id.as_str()),
            Some("fig-3")
        );
        assert_ne!(
            first.reading_index_generation,
            second.reading_index_generation
        );
        assert_eq!(
            serde_json::to_value(first.objects).unwrap(),
            serde_json::to_value(second.objects).unwrap()
        );
    }

    #[test]
    fn should_disambiguate_ids_when_printed_labels_repeat() {
        let mut document = document();
        document
            .index
            .figures
            .push(document.index.figures[0].clone());
        let first = ObjectsArtifact::from_figures(&paper_id(), &document, &document.index.figures);
        assert_eq!(first.objects[0].id, "fig-3");
        assert_eq!(first.objects[1].id, "fig-3-2");
        document.etag = "\"rebuilt\"".into();
        let second = ObjectsArtifact::from_figures(&paper_id(), &document, &document.index.figures);
        assert_eq!(first.objects[1].id, second.objects[1].id);
    }

    #[test]
    fn should_preserve_legacy_tables_when_kind_field_is_empty() {
        let mut document = document();
        document.index.figures[0].kind.clear();
        document.index.figures[0].id = "table-2".into();
        let artifact =
            ObjectsArtifact::from_figures(&paper_id(), &document, &document.index.figures);
        assert_eq!(artifact.objects[0].kind, PaperObjectKind::Table);
        assert_eq!(artifact.objects[0].id, "tab-2");
    }

    #[test]
    fn should_serialize_every_kind_when_objects_have_reading_index_anchors() {
        let template = ObjectsArtifact::from_reading_index(&paper_id(), &document());
        let mut kinds = vec![
            json!({"kind": "figure"}),
            json!({"kind": "table"}),
            json!({"kind": "equation"}),
            json!({"kind": "proof", "statement_id": "thm-2.1"}),
            json!({"kind": "proof", "statement_id": null}),
            json!({"kind": "algorithm"}),
            json!({"kind": "bib_entry"}),
        ];
        for statement in [
            "theorem",
            "lemma",
            "proposition",
            "corollary",
            "definition",
            "remark",
        ] {
            kinds.push(json!({"kind": "statement", "statement_kind": statement}));
        }
        for kind in kinds {
            let mut expected = serde_json::to_value(&template.objects[0]).unwrap();
            expected
                .as_object_mut()
                .unwrap()
                .extend(kind.as_object().unwrap().clone());
            let object: PaperObject = serde_json::from_value(expected.clone()).unwrap();
            let encoded = serde_json::to_string(&object).unwrap();
            assert_eq!(serde_json::from_str::<Value>(&encoded).unwrap(), expected);
            let decoded: PaperObject = serde_json::from_str(&encoded).unwrap();
            assert_eq!(serde_json::to_string(&decoded).unwrap(), encoded);
        }
        assert!(serde_json::from_value::<PaperObjectKind>(json!({"kind": "statement"})).is_err());
        assert!(serde_json::from_value::<PaperObjectKind>(json!({"kind": "invented"})).is_err());
    }

    fn graphics_artifact(document: &IndexDocument, images: Vec<TextRect>) -> ObjectsArtifact {
        graphics_fixture(&paper_id(), document, images)
    }

    async fn persist(directory: &Path, artifact: &ObjectsArtifact) {
        tokio::fs::write(
            directory.join(OBJECTS_FILE),
            serde_json::to_vec(artifact).unwrap(),
        )
        .await
        .unwrap();
    }

    /// A one-page index laid out line by line: (text, paragraph kind, x, y).
    fn layout(lines: &[(&str, &str, f32, f32)]) -> IndexDocument {
        let mut index = ReadingIndex {
            schema_version: INDEX_SCHEMA_VERSION,
            text: String::new(),
            pages: vec![],
            tokens: vec![],
            objects: TextObjects::default(),
            figures: vec![],
            gaps: vec![],
        };
        for &(text, kind, x, y) in lines {
            if !index.text.is_empty() {
                index.text.push_str("\n\n");
            }
            let start = index.text.encode_utf16().count();
            let mut cursor = start;
            let mut left = x;
            for word in text.split_whitespace() {
                let end = cursor + word.encode_utf16().count();
                let width = u16::try_from(word.len()).map_or(100.0, |n| f32::from(n) * 4.0);
                index.tokens.push(ReadingToken {
                    start: cursor,
                    end,
                    page: 1,
                    text: word.into(),
                    rects: vec![TextRect {
                        x_min: left,
                        x_max: left + width,
                        y_min: y,
                        y_max: y + 10.0,
                    }],
                    provenance: Provenance::Native,
                });
                cursor = end + 1;
                left += width + 4.0;
            }
            index.text.push_str(text);
            index.objects.paragraph.push(Paragraph {
                start,
                end: index.text.encode_utf16().count(),
                kind: kind.into(),
                spans: vec![],
            });
        }
        index.pages.push(ReadingPage {
            number: 1,
            width: 600.0,
            height: 800.0,
            start: 0,
            end: index.text.encode_utf16().count(),
            provenance: Provenance::Native,
            confidence: None,
        });
        IndexDocument {
            index,
            etag: "\"layout\"".into(),
        }
    }

    #[tokio::test]
    async fn should_serve_a_persisted_graphics_result_when_it_matches_the_index_generation() {
        let directory = tempfile::tempdir().unwrap();
        let document = document();
        let artifact = graphics_artifact(&document, vec![]);
        persist(directory.path(), &artifact).await;
        let ready = load_ready(directory.path(), &paper_id(), &document)
            .await
            .expect("ready");
        assert_eq!(
            ready.figure_detector_generation,
            artifact.figure_detector_generation
        );
    }

    #[tokio::test]
    async fn should_ignore_a_persisted_graphics_result_when_it_was_derived_for_an_older_index_generation()
     {
        let directory = tempfile::tempdir().unwrap();
        let mut document = document();
        persist(directory.path(), &graphics_artifact(&document, vec![])).await;
        document.etag = "\"generation-2\"".into();
        assert!(
            load_ready(directory.path(), &paper_id(), &document)
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn should_ignore_a_persisted_result_when_it_is_corrupt_for_another_paper_or_text_only() {
        let directory = tempfile::tempdir().unwrap();
        let document = document();
        let artifact = graphics_artifact(&document, vec![]);
        let mut other_paper = serde_json::to_value(&artifact).unwrap();
        other_paper["paper_id"] = json!("0000000000000000");
        let mut old_schema = serde_json::to_value(&artifact).unwrap();
        old_schema["schema_version"] = json!(0);
        let mut old_graphics = serde_json::to_value(&artifact).unwrap();
        old_graphics["graphics"]["version"] = json!(graphics::VERSION - 1);
        let text_only =
            serde_json::to_value(ObjectsArtifact::from_reading_index(&paper_id(), &document))
                .unwrap();
        for bytes in [
            b"{broken".to_vec(),
            serde_json::to_vec(&other_paper).unwrap(),
            serde_json::to_vec(&old_schema).unwrap(),
            serde_json::to_vec(&old_graphics).unwrap(),
            serde_json::to_vec(&text_only).unwrap(),
        ] {
            tokio::fs::write(directory.path().join(OBJECTS_FILE), bytes)
                .await
                .unwrap();
            assert!(
                load_ready(directory.path(), &paper_id(), &document)
                    .await
                    .is_none()
            );
        }
    }

    #[tokio::test]
    async fn should_not_report_ready_when_the_graphics_tool_was_unavailable() {
        let directory = tempfile::tempdir().unwrap();
        let document = document();
        let mut artifact = graphics_artifact(&document, vec![]);
        if let Some(evidence) = artifact.graphics.as_mut() {
            evidence.tool_sha256 = None;
            evidence.tool_path = None;
        }
        assert!(!artifact.has_graphics_tool());
        persist(directory.path(), &artifact).await;
        assert!(
            load_ready(directory.path(), &paper_id(), &document)
                .await
                .is_none()
        );
    }

    #[test]
    fn should_replace_caption_fallback_regions_when_graphics_evidence_bounds_the_float() {
        let document = layout(&[
            ("Table 1: Scores.", "caption", 50.0, 100.0),
            ("First 12.5", "float", 60.0, 130.0),
            ("Second 25.0", "float", 60.0, 146.0),
            ("Figure 1: Plot.", "caption", 50.0, 260.0),
        ]);
        let text_only = ObjectsArtifact::from_reading_index(&paper_id(), &document);
        let image = TextRect {
            x_min: 50.0,
            x_max: 200.0,
            y_min: 162.0,
            y_max: 220.0,
        };
        let artifact = graphics_artifact(&document, vec![image]);
        let figures = figures_with_graphics(&document, &artifact);
        let plot = figures.iter().find(|f| f.id == "figure-1").unwrap();
        assert_eq!(plot.rect, Some(image));
        assert_eq!(plot.region_source, Some(RegionSource::Detector));
        let before = text_only.objects.iter().find(|o| o.id == "fig-1").unwrap();
        let after = artifact.objects.iter().find(|o| o.id == "fig-1").unwrap();
        assert_ne!(before.region, after.region);
        assert_eq!(after.region, Some(image));
        assert_eq!(after.region_source, Some(RegionSource::Detector));
    }

    #[test]
    fn should_mark_caption_fallback_regions_when_only_text_evidence_exists() {
        let document = layout(&[
            ("Table 1: Scores.", "caption", 50.0, 100.0),
            ("First 12.5", "float", 60.0, 130.0),
            ("Second 25.0", "float", 60.0, 146.0),
            ("Figure 1: Unobserved vector plot.", "caption", 50.0, 280.0),
        ]);
        let artifact = ObjectsArtifact::from_reading_index(&paper_id(), &document);
        let plot = artifact.objects.iter().find(|o| o.id == "fig-1").unwrap();
        assert_eq!(plot.region_source, Some(RegionSource::CaptionFallback));
        assert!(plot.region.is_some());
        let encoded = serde_json::to_value(plot).unwrap();
        assert_eq!(encoded["region_source"], "caption_fallback");
    }

    #[tokio::test]
    async fn should_preserve_enrichment_when_graphics_objects_are_rebuilt() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("synthetic.pdf");
        tokio::fs::write(&source, b"source").await.unwrap();
        let path = directory.path().join(ENRICHMENT_FILE);
        let enrichment = b"separate enrichment fixture";
        tokio::fs::write(&path, enrichment).await.unwrap();
        let mut document = document();
        document.index.objects.paragraph.clear();
        load_or_build_from_source(&source, directory.path(), &paper_id(), &document)
            .await
            .unwrap();
        assert_eq!(tokio::fs::read(&path).await.unwrap(), enrichment);
    }
}
