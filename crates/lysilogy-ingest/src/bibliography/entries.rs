//! Reference-list location, entry splitting, and entry region extraction.

use std::collections::BTreeSet;

use lysilogy_core::names::looks_like_person_name;

use super::{
    ExtractedEntry, PageRect, SourceToken, TextSpan,
    fields::{author_year_prefix, parse_fields, repeated_author_marker},
    source::{Source, label_regex, pattern, year_regex},
};

#[derive(Clone)]
struct Block {
    span: TextSpan,
    heading: bool,
    caption: bool,
}

#[derive(Default)]
struct Entry {
    spans: Vec<TextSpan>,
    key: Option<String>,
}

/// Locate the reference list and split it into entries; no I/O.
/// Entries plus the span of the bibliography region (heading end to region end).
pub(super) fn extract_entries(source: &Source<'_>) -> (Vec<ExtractedEntry>, TextSpan) {
    let mut blocks: Vec<_> = source
        .source_text()
        .paragraphs
        .iter()
        .flat_map(|paragraph| {
            let spans = if paragraph.spans.is_empty() {
                vec![TextSpan {
                    start: paragraph.start,
                    end: paragraph.end,
                }]
            } else {
                paragraph.spans.clone()
            };
            spans
                .into_iter()
                .filter(|span| span.start < span.end && source.text(*span).is_some())
                .map(|span| Block {
                    span,
                    heading: paragraph.kind == "heading",
                    caption: paragraph.kind == "caption",
                })
        })
        .collect();
    blocks.sort_by_key(|block| (block.span.start, block.span.end));
    blocks.dedup_by_key(|block| (block.span.start, block.span.end));
    let Some(heading) = blocks.iter().position(|block| {
        pattern!(r"(?i)^(?:(?:\d+|[IVXLCDM]+)[.\s]+)?(?:references(?: and notes| cited)?|bibliography|literature cited|works cited)\s*[:.]?$")
            .is_match(source.text(block.span).unwrap_or_default().trim())
    }) else {
        return (vec![], TextSpan { start: 0, end: 0 });
    };
    let start = blocks[heading].span.end;
    let end = blocks[heading + 1..]
        .iter()
        .find(|block| {
            block.heading
                && pattern!(r"(?i)^(?:(?:\d+|[IVXLCDM]+)[.\s]+)?(?:appendix|appendices|supplement|acknowledg|linked citations)")
                    .is_match(source.text(block.span).unwrap_or_default().trim())
        })
        .map_or_else(|| source.len_utf16(), |block| block.span.start);
    let entries = split_entries(
        source,
        blocks[heading + 1..]
            .iter()
            .filter(|block| block.span.start < end && !block.caption),
    )
    .into_iter()
    .enumerate()
    .map(|(ordinal, entry)| extracted_entry(source, entry, ordinal))
    .collect();
    (inherit_repeated_authors(entries), TextSpan { start, end })
}

/// `———. "Title."` repeats the preceding entry's authors. The printed dash
/// carries no names of its own, so the previous entry's authors apply.
fn inherit_repeated_authors(mut entries: Vec<ExtractedEntry>) -> Vec<ExtractedEntry> {
    for at in 1..entries.len() {
        if entries[at].fields.authors.value.is_some()
            || entries[at].fields.printed_key.value.is_some()
            || repeated_author_marker(&entries[at].raw_text).is_none()
        {
            continue;
        }
        entries[at].fields.authors = entries[at - 1].fields.authors.clone();
    }
    entries
}

struct EntryLabel {
    start: usize,
    key: String,
    dotted: bool,
    publication_year: bool,
}

fn entry_labels(source: &Source<'_>, span: TextSpan) -> Vec<EntryLabel> {
    let text = source.text(span).unwrap_or_default();
    let base = source.byte(span.start).unwrap_or_default();
    let label = |text: &str, offset: usize| {
        let captures = label_regex().captures(text)?;
        let whole = captures.get(0)?;
        (whole.start() == 0).then(|| EntryLabel {
            start: offset,
            dotted: captures.get(3).is_some(),
            publication_year: captures.get(3).is_some_and(|key| {
                year_regex()
                    .find(key.as_str())
                    .is_some_and(|year| year.as_str() == key.as_str())
            }),
            key: (1..=3)
                .find_map(|group| captures.get(group))
                .expect("printed key capture")
                .as_str()
                .to_owned(),
        })
    };
    let mut labels = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(offset, _)| offset + 1))
        .filter_map(|offset| label(&text[offset..], offset))
        .collect::<Vec<_>>();
    // Reading-index prose joins physical PDF lines with spaces. Only a verified
    // page/line transition can add a boundary that is absent from the text;
    // inline bracket expressions and raised markers must not split entries.
    let tokens = source.tokens(span).collect::<Vec<_>>();
    for pair in tokens.windows(2) {
        if starts_new_line(pair[0], pair[1])
            && let Some(byte) = source.byte(pair[1].start)
            && let Some(offset) = byte.checked_sub(base).filter(|offset| *offset < text.len())
            && let Some(found) = label(&text[offset..], offset)
        {
            labels.push(found);
        }
    }
    labels.sort_by_key(|label| label.start);
    labels.dedup_by_key(|label| label.start);
    labels
}

fn starts_new_line(previous: &SourceToken, current: &SourceToken) -> bool {
    if previous.page != current.page {
        return true;
    }
    let (Some(left), Some(right)) = (previous.rects.last(), current.rects.first()) else {
        return false;
    };
    if [left, right].into_iter().any(|rect| {
        ![rect.x_min, rect.x_max, rect.y_min, rect.y_max]
            .into_iter()
            .all(f32::is_finite)
            || rect.x_max <= rect.x_min
            || rect.y_max <= rect.y_min
    }) {
        return false;
    }
    // Raised inline citation-like text is smaller than its surrounding line;
    // vertical displacement alone must not turn that marker into a new entry.
    if right.y_max - right.y_min < (left.y_max - left.y_min) * 0.65 {
        return false;
    }
    let short = (left.y_max - left.y_min).min(right.y_max - right.y_min);
    let tall = (left.y_max - left.y_min).max(right.y_max - right.y_min);
    let overlap = (left.y_max.min(right.y_max) - left.y_min.max(right.y_min)).max(0.0);
    let displacement = ((left.y_min + left.y_max) - (right.y_min + right.y_max)).abs() * 0.5;
    overlap <= short * 0.2
        && displacement > tall * 0.65
        && (short.mul_add(0.5, right.x_min) < left.x_min || displacement > tall * 1.5)
}

fn dotted_sequence_starts(
    source: &Source<'_>,
    blocks: &[(&Block, Vec<EntryLabel>)],
) -> BTreeSet<usize> {
    // Lookahead can establish a bibliography whose first actual key resembles
    // a year. Each neighboring dotted key also needs independently printed
    // author/title structure; two isolated continuation years do not suffice.
    let candidates = blocks
        .iter()
        .flat_map(|(block, labels)| {
            let text = source.text(block.span).unwrap_or_default();
            let base = source.byte(block.span.start).unwrap_or_default();
            labels.iter().enumerate().map(move |(at, label)| {
                let end = labels.get(at + 1).map_or(text.len(), |next| next.start);
                let fields = parse_fields(&text[label.start..end], Some(label.key.clone()));
                let author = fields
                    .authors
                    .value
                    .as_ref()
                    .and_then(|authors| authors.first());
                let structured = fields.title.value.is_some()
                    && author.is_some_and(|author| looks_like_person_name(author));
                (base + label.start, label, structured)
            })
        })
        .collect::<Vec<_>>();
    candidates
        .windows(2)
        .filter_map(|pair| {
            let (start, first, first_structured) = pair[0];
            let (_, second, second_structured) = pair[1];
            let next = first
                .key
                .parse::<u32>()
                .ok()
                .and_then(|number| number.checked_add(1));
            (first.publication_year
                && second.dotted
                && first_structured
                && second_structured
                && next.is_some()
                && next == second.key.parse::<u32>().ok())
            .then_some(start)
        })
        .collect()
}

fn split_entries<'a>(source: &Source<'_>, blocks: impl Iterator<Item = &'a Block>) -> Vec<Entry> {
    let blocks = blocks
        .map(|block| (block, entry_labels(source, block.span)))
        .collect::<Vec<_>>();
    let supported_starts = dotted_sequence_starts(source, &blocks);
    // A year that opens a wrapped line is not a printed key unless an
    // adjacent dotted sequence supports it; such a list is still unkeyed.
    let unkeyed = blocks.iter().all(|(block, labels)| {
        let base = source.byte(block.span.start).unwrap_or_default();
        labels.iter().all(|label| {
            label.publication_year && !supported_starts.contains(&(base + label.start))
        })
    });
    if unkeyed
        && let Some(entries) =
            hanging_indent_entries(source, blocks.iter().map(|(block, _)| *block))
    {
        return entries;
    }
    let mut entries: Vec<Entry> = Vec::new();
    for (block, candidates) in blocks {
        let text = source.text(block.span).unwrap_or_default();
        let base = source.byte(block.span.start).unwrap_or_default();
        let mut previous_dot_number = entries.last().and_then(|entry| {
            let raw = source.text(*entry.spans.first()?)?;
            let label = label_regex().captures(raw)?.get(3)?;
            label.as_str().parse::<u32>().ok()
        });
        let labels = candidates
            .into_iter()
            .filter(|label| {
                let number = label.key.parse::<u32>().ok();
                // A plain year ending in a period is common on a continuation
                // line. Only an established adjacent dotted-number sequence
                // justifies interpreting it as a four-digit entry key.
                if label.publication_year
                    && !supported_starts.contains(&(base + label.start))
                    && previous_dot_number.is_none_or(|previous| Some(previous + 1) != number)
                {
                    return false;
                }
                previous_dot_number = label.dotted.then_some(number).flatten();
                true
            })
            .collect::<Vec<_>>();
        if labels.is_empty()
            && let Some(previous) = entries.last_mut().filter(|entry| {
                entry.key.is_some() && !starts_mixed_unnumbered_entry(source, entry, text)
            })
        {
            // A printed key governs its complete entry until another printed
            // key begins. A wrapped author list followed by its year is not an
            // independent unnumbered entry inside a numbered bibliography.
            // An explicit new surname/initial/year after an already complete
            // keyed entry can establish a mixed-convention entry instead.
            previous.spans.push(block.span);
            continue;
        }
        if labels.is_empty() {
            // A block can finish a preceding entry and start the next one.
            // Find all author/date boundaries before attaching its leading
            // continuation as another disjoint source member.
            let mut starts = vec![0];
            for (offset, _) in text.match_indices('\n') {
                let remainder = &text[offset + 1..];
                let line = remainder.lines().next().unwrap_or_default();
                if author_year_prefix(line).is_some() {
                    starts.push(offset + 1);
                }
            }
            starts.push(text.len());
            for pair in starts.windows(2) {
                let segment = &text[pair[0]..pair[1]];
                let span = source.range(base + pair[0], base + pair[1]);
                if segment.trim().is_empty() {
                    continue;
                }
                if pair[0] == 0
                    && author_year_prefix(segment).is_none()
                    && let Some(previous) = entries
                        .last_mut()
                        .filter(|previous| !starts_after_complete_entry(source, previous, segment))
                {
                    previous.spans.push(span);
                } else {
                    entries.push(Entry {
                        spans: vec![span],
                        key: None,
                    });
                }
            }
            continue;
        }
        for (at, label) in labels.iter().enumerate() {
            if at == 0
                && label.start > 0
                && let Some(previous) = entries.last_mut()
            {
                previous.spans.push(source.range(base, base + label.start));
            }
            let end = labels.get(at + 1).map_or(text.len(), |next| next.start);
            entries.push(Entry {
                spans: vec![source.range(base + label.start, base + end)],
                key: Some(label.key.clone()),
            });
        }
    }
    entries
}

/// Horizontal tolerance, in page units, for two lines sharing a left edge.
const LEFT_EDGE_TOLERANCE: f32 = 2.5;
/// Accepted hanging-indent depth range, in page units.
const HANGING_INDENT_MIN: f32 = 3.5;
const HANGING_INDENT_MAX: f32 = 25.0;

/// One printed line of the reference list, reconstructed from word geometry.
struct PrintedLine<'a> {
    first: &'a SourceToken,
    left: f32,
    center: f32,
    height: f32,
}

/// Running heads, folios, and repository footers interleaved with entries.
fn page_furniture(text: &str) -> bool {
    let text = text.trim();
    if pattern!(r"^\d{1,4}$").is_match(text)
        || pattern!(r"(?i)^https?://(?:www\.)?jstor\.org/?$").is_match(text)
    {
        return true;
    }
    let lettered = text
        .split_whitespace()
        .filter(|word| word.chars().any(char::is_alphabetic))
        .count();
    !text.chars().any(char::is_lowercase)
        && (lettered >= 3 || pattern!(r"^VOL\.?\s*\d+").is_match(text))
}

fn first_rect(token: &SourceToken) -> Option<PageRect> {
    token.rects.first().copied().filter(|rect| {
        [rect.x_min, rect.x_max, rect.y_min, rect.y_max]
            .into_iter()
            .all(f32::is_finite)
            && rect.x_max > rect.x_min
            && rect.y_max > rect.y_min
    })
}

/// Group word tokens into printed lines. A line ends on a page change, a large
/// vertical jump (column change), or a downward step back to the left.
fn printed_lines<'a>(tokens: impl Iterator<Item = &'a SourceToken>) -> Vec<PrintedLine<'a>> {
    let mut lines: Vec<PrintedLine<'a>> = Vec::new();
    let mut previous: Option<(&SourceToken, PageRect)> = None;
    for token in tokens {
        let Some(rect) = first_rect(token) else {
            continue;
        };
        let center = rect.y_min.midpoint(rect.y_max);
        let height = rect.y_max - rect.y_min;
        let breaks = previous.is_none_or(|(before, last)| {
            let tall = height.max(last.y_max - last.y_min);
            let drop = center - last.y_min.midpoint(last.y_max);
            before.page != token.page
                || drop.abs() > tall * 1.5
                || (drop > tall * 0.5 && rect.x_min < last.x_max)
        });
        if breaks {
            lines.push(PrintedLine {
                first: token,
                left: rect.x_min,
                center,
                height,
            });
        }
        previous = Some((token, token.rects.last().copied().unwrap_or(rect)));
    }
    lines
}

/// `———.` and OCR renderings of it (`.`, `-.`, `. -`) open an entry that
/// repeats the preceding authors.
fn repeated_author_line(line: &PrintedLine<'_>) -> bool {
    pattern!(r"^(?:[-–—_]+\.?|\.)$").is_match(&line.first.text)
}

/// Token offsets that open entries in a hanging-indent reference list, or
/// `None` when the printed geometry does not show a hanging indent.
fn hanging_indent_starts(lines: &[PrintedLine<'_>]) -> Option<BTreeSet<usize>> {
    // A run is one column on one page: lines that keep moving down the page.
    let mut runs: Vec<&[PrintedLine<'_>]> = Vec::new();
    let mut run_start = 0;
    for at in 1..=lines.len() {
        let breaks = lines.get(at).is_none_or(|line| {
            let before = &lines[at - 1];
            line.first.page != before.first.page || line.center < before.center - line.height
        });
        if breaks {
            runs.push(&lines[run_start..at]);
            run_start = at;
        }
    }
    let margin = |run: &[PrintedLine<'_>]| {
        run.iter()
            .map(|line| line.left)
            .fold(f32::INFINITY, f32::min)
    };
    let is_start_level =
        |line: &PrintedLine<'_>, margin: f32| line.left - margin <= LEFT_EDGE_TOLERANCE;
    let is_continuation_level = |line: &PrintedLine<'_>, margin: f32| {
        (HANGING_INDENT_MIN..=HANGING_INDENT_MAX).contains(&(line.left - margin))
    };
    let two_level = |run: &[PrintedLine<'_>]| {
        let margin = margin(run);
        run.iter().any(|line| is_start_level(line, margin))
            && run.iter().any(|line| is_continuation_level(line, margin))
    };
    let mut start_edges = Vec::new();
    let mut continuation_edges = Vec::new();
    let (mut levelled, mut total, mut start_lines) = (0_usize, 0_usize, 0_usize);
    for run in runs.iter().filter(|run| two_level(run)) {
        let margin = margin(run);
        start_edges.push(margin);
        for line in *run {
            total += 1;
            if is_start_level(line, margin) {
                levelled += 1;
                start_lines += 1;
            } else if is_continuation_level(line, margin) {
                levelled += 1;
                continuation_edges.push(line.left);
            }
        }
    }
    // Most lines must sit on one of the two edges; otherwise the variation is
    // ragged layout, not a hanging indent.
    if start_lines < 2 || levelled * 4 < total * 3 {
        return None;
    }
    let near = |edges: &[f32], left: f32| {
        edges
            .iter()
            .any(|edge| (edge - left).abs() <= LEFT_EDGE_TOLERANCE)
    };
    let mut starts = BTreeSet::new();
    for run in runs {
        let (margin, two_level) = (margin(run), two_level(run));
        for line in run {
            let start = if two_level {
                is_start_level(line, margin)
                    || (repeated_author_line(line) && !is_continuation_level(line, margin))
            } else {
                // A column holding only one edge is classified by the edges
                // established in other columns; unknown edges continue.
                (near(&start_edges, line.left) || repeated_author_line(line))
                    && !near(&continuation_edges, line.left)
            };
            if start {
                starts.insert(line.first.start);
            }
        }
    }
    Some(starts)
}

/// Split an unkeyed reference list at hanging-indent entry starts. Reading
/// text joins physical lines with spaces and merges or splits paragraphs
/// independently of entries, so only the printed line geometry marks where
/// an author-first entry begins.
fn hanging_indent_entries<'a>(
    source: &Source<'_>,
    blocks: impl Iterator<Item = &'a Block>,
) -> Option<Vec<Entry>> {
    let blocks = blocks
        .filter(|block| !page_furniture(source.text(block.span).unwrap_or_default()))
        .collect::<Vec<_>>();
    let lines = printed_lines(blocks.iter().flat_map(|block| source.tokens(block.span)));
    let starts = hanging_indent_starts(&lines)?;
    let mut entries: Vec<Entry> = Vec::new();
    for block in blocks {
        let cuts = starts
            .range(block.span.start..block.span.end)
            .copied()
            .collect::<Vec<_>>();
        let mut pieces = Vec::new();
        if cuts.first() != Some(&block.span.start) {
            pieces.push((block.span.start, false));
        }
        pieces.extend(cuts.iter().map(|cut| (*cut, true)));
        for (at, (start, opens)) in pieces.iter().copied().enumerate() {
            let end = pieces.get(at + 1).map_or(block.span.end, |next| next.0);
            let span = TextSpan { start, end };
            if source.text(span).is_none_or(|text| text.trim().is_empty()) {
                continue;
            }
            if !opens && let Some(previous) = entries.last_mut() {
                previous.spans.push(span);
                continue;
            }
            entries.push(Entry {
                spans: vec![span],
                key: None,
            });
        }
    }
    Some(entries)
}

fn entry_text(source: &Source<'_>, entry: &Entry) -> String {
    entry
        .spans
        .iter()
        .filter_map(|span| source.text(*span))
        .map(str::trim)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Full-name bibliographies print `Given Family, Given Family. Title. Venue,
/// 2019.` with no surname-first prefix. A paragraph that opens with a capital
/// right after an entry that already ends in its publication year begins the
/// next entry; a wrapped line (lowercase, or after an unfinished entry) does not.
fn starts_after_complete_entry(source: &Source<'_>, previous: &Entry, segment: &str) -> bool {
    pattern!(r"\A\p{Lu}").is_match(segment.trim_start())
        && pattern!(r"(?:18|19|20)\d{2}[a-z]?\.?\)?\s*\z").is_match(&entry_text(source, previous))
}

fn starts_mixed_unnumbered_entry(source: &Source<'_>, previous: &Entry, text: &str) -> bool {
    let Some((author_end, _)) = author_year_prefix(text) else {
        return false;
    };
    // Mixed conventions require an explicit surname/initial form. A venue
    // followed by its year or a wrapped author list is insufficient evidence.
    if !pattern!(r"^[\p{L}\p{M}'’\- ]+,\s+(?:\p{Lu}\.)").is_match(&text[..author_end]) {
        return false;
    }
    let fields = parse_fields(&entry_text(source, previous), previous.key.clone());
    fields.authors.value.is_some() && fields.year.value.is_some() && fields.title.value.is_some()
}

fn extracted_entry(source: &Source<'_>, entry: Entry, ordinal: usize) -> ExtractedEntry {
    let raw_text = entry_text(source, &entry);
    let span = TextSpan {
        start: entry.spans[0].start,
        end: entry.spans.last().expect("entry member").end,
    };
    let (page, span) = source.anchor(span);
    let region = union(
        entry
            .spans
            .iter()
            .flat_map(|span| source.tokens(*span))
            .filter(|token| token.page == page)
            .flat_map(|token| token.rects.iter().copied()),
    );
    let fields = parse_fields(&raw_text, entry.key);
    ExtractedEntry {
        ordinal,
        raw_text,
        fields,
        page,
        span,
        member_spans: entry.spans,
        region,
    }
}

fn union(rects: impl Iterator<Item = PageRect>) -> Option<PageRect> {
    rects
        .filter(|rect| {
            [rect.x_min, rect.x_max, rect.y_min, rect.y_max]
                .iter()
                .all(|value| value.is_finite())
                && rect.x_max > rect.x_min
                && rect.y_max > rect.y_min
        })
        .reduce(|a, b| PageRect {
            x_min: a.x_min.min(b.x_min),
            y_min: a.y_min.min(b.y_min),
            x_max: a.x_max.max(b.x_max),
            y_max: a.y_max.max(b.y_max),
        })
}
