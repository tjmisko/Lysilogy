use std::collections::BTreeMap;

use super::{
    Figure, FigureReference, ReadingIndex, ReadingToken, RegionSource, TextRange, native::union,
};

mod fallback;
use crate::domain::TextRect;

/// Changes to derived caption/region behavior invalidate objects, not native anchors.
pub const DETECTOR_VERSION: u16 = 7;

#[derive(Clone)]
struct Caption<'a> {
    paragraph: &'a super::Paragraph,
    end: usize,
    kind: &'static str,
    label: String,
    page: u32,
    rect: TextRect,
}

#[must_use]
pub fn find(index: &ReadingIndex) -> Vec<Figure> {
    find_with_images(index, &[])
}

/// Withheld detector regions fall back to the earlier caption-geometry region.
#[must_use]
pub fn find_with_images(
    index: &ReadingIndex,
    pages: &[super::graphics::PageGraphics],
) -> Vec<Figure> {
    detect(index, pages, Fallback::CaptionGeometry)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Fallback {
    CaptionGeometry,
    #[cfg(test)]
    Withhold,
}

fn detect(
    index: &ReadingIndex,
    pages: &[super::graphics::PageGraphics],
    fallback: Fallback,
) -> Vec<Figure> {
    let mut figures = Vec::<Figure>::new();
    let captions = captions(index, pages);
    for candidate in &captions {
        let paragraph = candidate.paragraph;
        let kind = candidate.kind;
        let label = &candidate.label;
        let caption = utf16_slice(&index.text, paragraph.start, candidate.end);
        let images = pages
            .iter()
            .find(|page| page.page == candidate.page)
            .map_or(&[][..], |page| page.images.as_slice());
        let rect = figure_region(index, candidate, &captions, images);
        let rect = pages
            .iter()
            .find(|page| page.page == candidate.page)
            .and_then(|page| vector_region(index, candidate, &captions, page, rect))
            .or(rect);
        let (rect, region_source) = match rect {
            Some(rect) => (Some(rect), Some(RegionSource::Detector)),
            None if fallback == Fallback::CaptionGeometry => caption_fallback(index, candidate)
                .map_or((None, None), |rect| {
                    (Some(rect), Some(RegionSource::CaptionFallback))
                }),
            None => (None, None),
        };
        figures.push(Figure {
            id: format!(
                "{}-{}",
                kind.to_ascii_lowercase(),
                label.to_ascii_lowercase()
            ),
            kind: kind.to_ascii_lowercase(),
            label: format!("{kind} {label}"),
            page: candidate.page,
            caption,
            start: paragraph.start,
            end: candidate.end,
            spans: rect.map_or_else(Vec::new, |r| member_spans(index, candidate.page, r)),
            rect,
            region_source,
            confidence: "candidate".into(),
            references: Vec::new(),
        });
    }
    let mut figures = merge_continuations(figures);
    attach_references(index, &mut figures);
    figures
}

// A long table repeats its caption on each page as "(continued)". Merge those
// into the first float with the same id so reader ids stay unique.
fn merge_continuations(figures: Vec<Figure>) -> Vec<Figure> {
    let mut merged = Vec::<Figure>::new();
    let mut index_of = BTreeMap::<String, usize>::new();
    for mut figure in figures {
        let continuation = figure.caption.to_ascii_lowercase().contains("continued");
        if continuation && let Some(&at) = index_of.get(&figure.id) {
            merged[at].spans.append(&mut figure.spans);
            merged[at].references.append(&mut figure.references);
            continue;
        }
        index_of.insert(figure.id.clone(), merged.len());
        merged.push(figure);
    }
    merged
}

// A "List of tables" / "List of figures" entry looks like a caption but is a
// table-of-contents line: a bare label and a dot-leader page list. The real
// float keeps the same label later in the document.
fn is_float_list_entry(index: &ReadingIndex, paragraph_index: usize) -> bool {
    let paragraph = &index.objects.paragraph[paragraph_index];
    let caption = utf16_slice(&index.text, paragraph.start, paragraph.end);
    if has_dot_leader(&caption) {
        return true;
    }
    if !is_bare_float_label(&caption) {
        return false;
    }
    index
        .objects
        .paragraph
        .get(paragraph_index + 1)
        .is_some_and(|next| has_dot_leader(&utf16_slice(&index.text, next.start, next.end)))
}

fn is_bare_float_label(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    let Some(rest) = ["figure", "table", "fig.", "tab."]
        .iter()
        .find_map(|prefix| lower.strip_prefix(prefix))
    else {
        return false;
    };
    let rest = rest.trim().trim_end_matches([':', '.']);
    let rest = rest.strip_prefix('s').unwrap_or(rest);
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 {
        return false;
    }
    let suffix = &rest[digits..];
    suffix.is_empty() || (suffix.len() == 1 && suffix.chars().all(|ch| ch.is_ascii_lowercase()))
}

// A float-list line ends with a dot leader and a page number ("... 41",
// ".....XII"). Real captions do not end with a dot run plus page token.
fn has_dot_leader(text: &str) -> bool {
    let trimmed = text.trim_end();
    let is_page = |ch: char| {
        ch.is_ascii_digit()
            || matches!(
                ch,
                'i' | 'v' | 'x' | 'l' | 'c' | 'd' | 'm' | 'I' | 'V' | 'X' | 'L' | 'C' | 'D' | 'M'
            )
    };
    let trailing_dots = |value: &str| value.chars().rev().take_while(|&ch| ch == '.').count();
    let without_page = trimmed.trim_end_matches(is_page).trim_end();
    trailing_dots(trimmed) >= 2
        || (without_page.len() != trimmed.len() && trailing_dots(without_page) >= 2)
}

// Only a caption this detector accepted can borrow the earlier region; the
// fallback never resurrects a caption rejected as prose.
fn caption_fallback(index: &ReadingIndex, candidate: &Caption<'_>) -> Option<TextRect> {
    let paragraph = candidate.paragraph;
    let text = tokens(index, paragraph.start, paragraph.end);
    let caption = union(text.iter().flat_map(|token| token.rects.iter().copied()));
    fallback::legacy_region(
        index,
        candidate.page,
        paragraph.start,
        caption,
        candidate.kind == "Table",
    )
}

fn captions<'a>(
    index: &'a ReadingIndex,
    pages: &[super::graphics::PageGraphics],
) -> Vec<Caption<'a>> {
    let proposed = index
        .objects
        .paragraph
        .iter()
        .enumerate()
        .filter_map(|(paragraph_index, paragraph)| {
            if is_float_list_entry(index, paragraph_index) {
                return None;
            }
            let pieces = super::paragraphs::pieces(paragraph);
            if pieces.len() != 1
                || pieces[0].start != paragraph.start
                || pieces[0].end != paragraph.end
            {
                // Figure caption anchors are contiguous and page-local. Do not
                // turn a logical paragraph's bounding span into authored text.
                return None;
            }
            let text = tokens(index, paragraph.start, paragraph.end);
            let (kind, label, _, label_end) = label_at(&text, 0)?;
            let first = text.first()?;
            if text.iter().any(|token| token.page != first.page) {
                return None;
            }
            let printed_label = utf16_slice(&index.text, paragraph.start, label_end);
            let existing = paragraph.kind == "caption" || printed_label.ends_with([':', '.']);
            let rect = union(text.iter().flat_map(|token| token.rects.iter().copied()));
            if continues_prose(index, paragraph, &text, rect) {
                return None;
            }
            let title = (kind == "Table" && label_end == paragraph.end)
                .then(|| separate_table_title(index, paragraph, &text))
                .flatten();
            if !existing && title.is_none() {
                return None;
            }
            Some(Caption {
                paragraph,
                end: title.map_or(paragraph.end, |(title, _)| title.end),
                kind,
                label,
                page: first.page,
                rect: title.map_or(rect, |(_, title)| union([rect, title].into_iter())),
            })
        })
        .collect::<Vec<_>>();
    proposed
        .iter()
        .filter_map(|candidate| {
            let images = pages
                .iter()
                .find(|page| page.page == candidate.page)
                .map_or(&[][..], |page| page.images.as_slice());
            if candidate.end == candidate.paragraph.end
                || corroborated_title_grid(index, candidate, &proposed, images)
            {
                return Some(candidate.clone());
            }
            // A failed extension keeps the historical label-only candidate where
            // it existed; a body-classified bare label remains absent.
            let paragraph = candidate.paragraph;
            let printed = utf16_slice(&index.text, paragraph.start, paragraph.end);
            (paragraph.kind == "caption" || printed.ends_with([':', '.'])).then(|| Caption {
                end: paragraph.end,
                rect: union(
                    tokens(index, paragraph.start, paragraph.end)
                        .iter()
                        .flat_map(|token| token.rects.iter().copied()),
                ),
                ..candidate.clone()
            })
        })
        .collect()
}

impl Caption<'_> {
    const fn contains(&self, paragraph: &super::Paragraph) -> bool {
        self.paragraph.start <= paragraph.start && paragraph.end <= self.end
    }
}

fn contiguous(paragraph: &super::Paragraph) -> bool {
    let pieces = super::paragraphs::pieces(paragraph);
    pieces.len() == 1 && pieces[0].start == paragraph.start && pieces[0].end == paragraph.end
}

fn separate_table_title<'a>(
    index: &'a ReadingIndex,
    label: &super::Paragraph,
    label_tokens: &[&ReadingToken],
) -> Option<(&'a super::Paragraph, TextRect)> {
    let first = label_tokens.first()?;
    if first.text != "TABLE"
        || first.start != label.start
        || label_tokens.last()?.end != label.end
        || index.gaps.iter().any(|gap| gap.page == first.page)
    {
        return None;
    }
    let page = index.pages.iter().find(|page| page.number == first.page)?;
    if page.provenance != super::Provenance::Native {
        return None;
    }
    let label_rect = strict_caption_line(label_tokens, page)?;
    let font = label_rect.y_max - label_rect.y_min;
    let title = index
        .objects
        .paragraph
        .iter()
        .find(|p| p.start >= label.end)?;
    if !matches!(title.kind.as_str(), "body" | "float")
        || !contiguous(title)
        || title.start.saturating_sub(label.end) > 4
        || !utf16_slice(&index.text, label.end, title.start)
            .chars()
            .all(char::is_whitespace)
    {
        return None;
    }
    let text = tokens(index, title.start, title.end);
    let printed = utf16_slice(&index.text, title.start, title.end);
    if !(2..=40).contains(&text.len())
        || printed.chars().filter(|c| c.is_alphabetic()).count() < 4
        || printed.chars().any(char::is_lowercase)
        || !printed.starts_with(char::is_alphabetic)
        || printed.contains(['=', '∑', '∫', '→', '•'])
        || label_at(&text, 0).is_some()
        || text.first()?.start != title.start
        || text.last()?.end != title.end
        || text
            .iter()
            .any(|t| t.start < title.start || t.end > title.end)
    {
        return None;
    }
    let rect = strict_caption_line(&text, page)?;
    let height = rect.y_max - rect.y_min;
    let center_delta =
        ((label_rect.x_min + label_rect.x_max) - (rect.x_min + rect.x_max)).abs() * 0.5;
    (rect.y_min >= label_rect.y_max
        && rect.y_min - label_rect.y_max <= font
        && (0.8 * font..=1.2 * font).contains(&height)
        && center_delta <= font * 0.75
        && rect.x_max - rect.x_min >= label_rect.x_max - label_rect.x_min)
        .then_some((title, rect))
}

fn strict_caption_line(text: &[&ReadingToken], page: &super::ReadingPage) -> Option<TextRect> {
    if text.is_empty()
        || !page.width.is_finite()
        || !page.height.is_finite()
        || page.width <= 0.0
        || page.height <= 0.0
        || text.iter().any(|t| {
            t.page != page.number
                || t.provenance != super::Provenance::Native
                || t.rects.is_empty()
                || t.start < page.start
                || t.end > page.end
                || t.rects.iter().any(|r| {
                    ![r.x_min, r.x_max, r.y_min, r.y_max]
                        .iter()
                        .all(|v| v.is_finite())
                        || r.x_min < 0.0
                        || r.y_min < 0.0
                        || r.x_min >= r.x_max
                        || r.y_min >= r.y_max
                        || r.x_max > page.width
                        || r.y_max > page.height
                })
        })
    {
        return None;
    }
    let bounds = union(text.iter().flat_map(|t| t.rects.iter().copied()));
    let height = bounds.y_max - bounds.y_min;
    text.iter()
        .flat_map(|t| &t.rects)
        .all(|r| r.y_max - r.y_min >= height * 0.7)
        .then_some(bounds)
}

fn corroborated_title_grid(
    index: &ReadingIndex,
    candidate: &Caption<'_>,
    captions: &[Caption<'_>],
    images: &[TextRect],
) -> bool {
    let font = page_font(index, candidate.page);
    let Some(grid) = table_below(index, candidate, captions, font, images) else {
        return false;
    };
    // Corroboration must use the same retained paragraph memberships as the
    // region builder. Raw tokens can otherwise reintroduce rejected captions,
    // prose or another object's text lying inside a logical paragraph's gaps.
    let paragraphs = index
        .objects
        .paragraph
        .iter()
        .filter(|p| !candidate.contains(p))
        .map(|p| {
            let text = paragraph_tokens(index, p, candidate.page);
            let blocked = grid_paragraph_barrier(p, &text, captions, font);
            (text, blocked)
        })
        .filter(|(text, _)| !text.is_empty())
        .collect::<Vec<_>>();
    if paragraphs
        .iter()
        .filter(|(_, blocked)| *blocked)
        .any(|(text, _)| {
            let rect = union(text.iter().flat_map(|t| t.rects.iter().copied()));
            rect.y_max >= candidate.rect.y_max
                && rect.y_min <= grid.y_max
                && horizontal_gap(rect, grid) == 0.0
        })
    {
        return false;
    }
    let cells = paragraphs
        .iter()
        .filter(|(_, blocked)| !*blocked)
        .flat_map(|(text, _)| text.iter().copied())
        .flat_map(|t| t.rects.iter().map(move |r| (t, *r)))
        .filter(|(_, r)| {
            r.x_min >= grid.x_min
                && r.x_max <= grid.x_max
                && r.y_min >= grid.y_min
                && r.y_max <= grid.y_max
        })
        .collect::<Vec<_>>();
    if cells.len() > 1024 {
        return false;
    }
    let numeric = cells
        .iter()
        .filter(|(token, _)| numeric_cell(token))
        .collect::<Vec<_>>();
    if numeric.len() > 256 {
        return false;
    }
    let header_above = |cell: TextRect| {
        cells.iter().any(|(_, r)| {
            r.y_max <= cell.y_min
                && cell.y_min - r.y_max <= font * 2.2
                && horizontal_gap(*r, cell) == 0.0
        })
    };
    let supported = numeric
        .iter()
        .map(|(_, rect)| *rect)
        .filter(|rect| header_above(*rect))
        .collect::<Vec<_>>();
    supported.iter().enumerate().any(|(i, a)| {
        supported
            .iter()
            .skip(i + 1)
            .any(|b| (a.y_min - b.y_min).abs() < font * 0.35 && horizontal_gap(*a, *b) > font * 1.5)
    })
}

fn grid_paragraph_barrier(
    paragraph: &super::Paragraph,
    text: &[&ReadingToken],
    captions: &[Caption<'_>],
    font: f32,
) -> bool {
    captions.iter().any(|c| c.contains(paragraph))
        || matches!(paragraph.kind.as_str(), "heading" | "list" | "equation")
        || prose_barrier(text, font)
}

fn continues_prose(
    index: &ReadingIndex,
    paragraph: &super::Paragraph,
    text: &[&ReadingToken],
    caption: TextRect,
) -> bool {
    let Some(previous) = index
        .objects
        .paragraph
        .iter()
        .rev()
        .find(|p| p.end <= paragraph.start)
    else {
        return false;
    };
    if paragraph.start.saturating_sub(previous.end) > 4 {
        return false;
    }
    let Some(first) = text.first() else {
        return false;
    };
    let preceding = paragraph_tokens(index, previous, first.page);
    let (Some(last), Some(first)) = (preceding.last(), text.first()) else {
        return false;
    };
    if last.page != first.page || last.text.ends_with(['.', '!', '?', ':', ';']) {
        return false;
    }
    let last_rect = union(last.rects.iter().copied());
    let first_rect = union(first.rects.iter().copied());
    let font = first_rect.y_max - first_rect.y_min;
    let prior = union(preceding.iter().flat_map(|t| t.rects.iter().copied()));
    let short_reference = preceding.len() >= 6
        && matches!(last.text.to_ascii_lowercase().as_str(), "in" | "see")
        && preceding.iter().all(|token| {
            token
                .rects
                .iter()
                .all(|rect| (rect.y_min - prior.y_min).abs() < font * 0.4)
        });
    font > 0.0
        && (prose_barrier(&preceding, font) || short_reference)
        && caption.y_min >= last_rect.y_max
        && caption.y_min - last_rect.y_max < font * 0.6
        && (prior.x_min - caption.x_min).abs() < font * if short_reference { 2.0 } else { 1.0 }
        && (last_rect.y_max - last_rect.y_min - font).abs() < font * 0.15
}

fn attach_references(index: &ReadingIndex, figures: &mut [Figure]) {
    let all_tokens = index.tokens.iter().collect::<Vec<_>>();
    for token_number in 0..all_tokens.len() {
        let Some((kind, label, start, end)) = label_at(&all_tokens, token_number) else {
            continue;
        };
        let token = all_tokens[token_number];
        let referenced = tokens(index, start, end);
        let mut labels = vec![label];
        if let Some(token) = referenced.last() {
            labels.extend(range_tail(&token.text));
        }
        for figure in figures.iter_mut() {
            if !labels.iter().any(|label| {
                figure.id
                    == format!(
                        "{}-{}",
                        kind.to_ascii_lowercase(),
                        label.to_ascii_lowercase()
                    )
            }) || (figure.start <= start && start < figure.end)
            {
                continue;
            }
            figure.references.push(FigureReference {
                page: token.page,
                start,
                end,
                rects: referenced
                    .iter()
                    .flat_map(|token| token.rects.iter().copied())
                    .collect(),
            });
        }
        // Plural references: "Figures 1, 2 and 3" and bounded "Figs. 1–3".
        if ["figures", "figs", "tables"].iter().any(|prefix| {
            all_tokens[token_number]
                .text
                .to_ascii_lowercase()
                .starts_with(prefix)
        }) {
            let next = all_tokens.iter().skip(token_number + 2).take(8);
            for token in next {
                if matches!(token.text.as_str(), "and" | "&" | ",") {
                    continue;
                }
                let Some(number) = identifier(&token.text) else {
                    break;
                };
                for figure in figures.iter_mut() {
                    if figure.id
                        == format!(
                            "{}-{}",
                            kind.to_ascii_lowercase(),
                            number.to_ascii_lowercase()
                        )
                        && !(figure.start <= start && start < figure.end)
                    {
                        figure.references.push(FigureReference {
                            page: token.page,
                            start: token.start,
                            end: token.end,
                            rects: token.rects.clone(),
                        });
                    }
                }
            }
        }
    }
}

fn range_tail(text: &str) -> Vec<String> {
    let Some((start, end)) = text.split_once(['–', '-']) else {
        return Vec::new();
    };
    let start = start
        .trim_matches(|ch: char| !ch.is_ascii_digit())
        .parse::<u32>();
    let end = end
        .trim_matches(|ch: char| !ch.is_ascii_digit())
        .parse::<u32>();
    let (Ok(start), Ok(end)) = (start, end) else {
        return Vec::new();
    };
    if end <= start || end - start > 20 {
        return Vec::new();
    }
    let prefix = if text.starts_with(['S', 's']) {
        "S"
    } else {
        ""
    };
    (start + 1..=end)
        .map(|number| format!("{prefix}{number}"))
        .collect()
}

fn tokens(index: &ReadingIndex, start: usize, end: usize) -> Vec<&ReadingToken> {
    let first = index.tokens.partition_point(|token| token.end <= start);
    index.tokens[first..]
        .iter()
        .take_while(|token| token.start < end)
        .collect()
}

fn paragraph_tokens<'a>(
    index: &'a ReadingIndex,
    paragraph: &super::Paragraph,
    page: u32,
) -> Vec<&'a ReadingToken> {
    super::paragraphs::pieces(paragraph)
        .iter()
        .flat_map(|span| {
            tokens(index, span.start, span.end)
                .into_iter()
                .filter(move |token| {
                    token.page == page && token.start >= span.start && token.end <= span.end
                })
        })
        .collect()
}

fn label_at(
    tokens: &[&ReadingToken],
    number: usize,
) -> Option<(&'static str, String, usize, usize)> {
    let token = tokens.get(number)?;
    let lower = token.text.to_ascii_lowercase();
    let kind = if lower.starts_with("tab") {
        "Table"
    } else {
        "Figure"
    };
    let prefix = [
        "figures", "figure", "figs.", "fig.", "figs", "fig", "tables", "table", "tab.",
    ]
    .iter()
    .find(|prefix| lower.starts_with(**prefix))?;
    let suffix = token.text.get(prefix.len()..)?.trim();
    if !suffix.is_empty() {
        return identifier(suffix.split_whitespace().next()?)
            .map(|label| (kind, label, token.start, token.end));
    }
    let next = tokens.get(number + 1)?;
    if next.page != token.page || next.start.saturating_sub(token.end) > 3 {
        return None;
    }
    identifier(&next.text).map(|label| (kind, label, token.start, next.end))
}

// Labels may be simple ("3"), sectioned ("2-1"), prefixed ("S1") or a
// sub-figure ("2a"). An en-dash range ("1–3") stays its first number.
fn identifier(text: &str) -> Option<String> {
    let text =
        text.trim_matches(|ch: char| matches!(ch, '(' | ')' | '[' | ']' | ',' | ':' | '.' | ';'));
    let roman = text.to_ascii_uppercase();
    if canonical_roman(&roman) {
        return Some(roman);
    }
    let chars = text.chars().collect::<Vec<_>>();
    let mut at = usize::from(
        matches!(chars.first(), Some('S' | 's')) && chars.get(1).is_some_and(char::is_ascii_digit),
    );
    let digits = chars[at..]
        .iter()
        .take_while(|ch| ch.is_ascii_digit())
        .count();
    if digits == 0 || digits > 4 {
        return None;
    }
    at += digits;
    if chars.get(at) == Some(&'-') && chars.get(at + 1).is_some_and(char::is_ascii_digit) {
        at += 1;
        let more = chars[at..]
            .iter()
            .take_while(|ch| ch.is_ascii_digit())
            .count();
        if more == 0 || more > 4 {
            return None;
        }
        at += more;
    }
    if chars.get(at).is_some_and(char::is_ascii_alphabetic) {
        at += 1;
    }
    let rest = chars[at..].iter().collect::<String>();
    if !rest.is_empty() && !rest.starts_with(['(', '–', '-']) {
        return None;
    }
    Some(chars[..at].iter().collect::<String>().to_ascii_uppercase())
}

fn canonical_roman(text: &str) -> bool {
    if text.is_empty() || text.len() > 15 {
        return false;
    }
    let mut remaining = text;
    for (one, five, ten) in [
        ('M', None, None),
        ('C', Some('D'), Some('M')),
        ('X', Some('L'), Some('C')),
        ('I', Some('V'), Some('X')),
    ] {
        if let (Some(five), Some(ten)) = (five, ten) {
            let low = format!("{one}{five}");
            let high = format!("{one}{ten}");
            if let Some(rest) = remaining
                .strip_prefix(&low)
                .or_else(|| remaining.strip_prefix(&high))
            {
                remaining = rest;
                continue;
            }
            remaining = remaining.strip_prefix(five).unwrap_or(remaining);
        }
        for _ in 0..3 {
            remaining = remaining.strip_prefix(one).unwrap_or(remaining);
        }
    }
    remaining.is_empty()
}

fn page_font(index: &ReadingIndex, page: u32) -> f32 {
    let mut fonts = index
        .tokens
        .iter()
        .filter(|t| t.page == page)
        .flat_map(|t| t.rects.iter().map(|r| r.y_max - r.y_min))
        .filter(|h| *h > 0.0)
        .collect::<Vec<_>>();
    fonts.sort_by(f32::total_cmp);
    fonts.get(fonts.len() / 2).copied().unwrap_or(10.0)
}

fn figure_region(
    index: &ReadingIndex,
    candidate: &Caption<'_>,
    captions: &[Caption<'_>],
    images: &[TextRect],
) -> Option<TextRect> {
    let page = candidate.page;
    let caption_start = candidate.paragraph.start;
    let caption = candidate.rect;
    let dimensions = index
        .pages
        .iter()
        .find(|candidate| candidate.number == page)?;
    let body_font = page_font(index, page);
    if candidate.kind == "Table"
        && let Some(below) = table_below(index, candidate, captions, body_font, images)
    {
        return Some(below);
    }
    if candidate.kind == "Table"
        && let Some(above) = table_above(index, candidate, captions, body_font, images)
    {
        // Tables also put captions below a grid. Repeated printed numeric cells
        // provide a stronger grid cue than a generic diagram/prose rectangle.
        return Some(above);
    }
    let top = prose_top(index, candidate, captions, body_font, dimensions.height);
    let height = caption.y_min - top;
    if height < 35.0 || height > dimensions.height * 0.70 {
        return None;
    }
    let image_regions = images
        .iter()
        .copied()
        .filter(|rect| {
            rect.y_min >= top
                && rect.y_max <= caption.y_min
                && image_owner(captions, page, *rect)
                    .is_some_and(|owner| owner.paragraph.start == caption_start)
        })
        .collect::<Vec<_>>();
    let image_bounds = image_regions
        .iter()
        .copied()
        .filter(|rect| horizontal_gap(*rect, caption) == 0.0)
        .reduce(|a, b| union([a, b].into_iter()))
        .map(|seed| connected_bounds(seed, &image_regions, body_font * 3.0, body_font * 3.0));
    let native_top = if candidate.kind == "Figure" {
        table_floor(index, candidate, captions, images, body_font, top)
    } else {
        top
    };
    let native = native_regions(index, candidate, captions, native_top, body_font);
    let regions = &native.rects;
    if regions.len() > 1024 {
        return None;
    }
    let native_seed = regions
        .iter()
        .copied()
        .filter(|r| horizontal_gap(*r, caption) == 0.0)
        .reduce(|a, b| union([a, b].into_iter()));
    let enclosed_diagram = candidate.kind == "Figure"
        && image_bounds.is_some_and(|image| native.encloses_image(image));
    let image_only = image_bounds.is_some() && !enclosed_diagram;
    let seed = if enclosed_diagram {
        native_seed
    } else {
        image_bounds.or(native_seed)
    }?;
    // Partial raster inserts must not erase independently enclosing diagram
    // labels. Other image-backed figures retain the zero vertical gap, so a
    // preceding table cannot expand their observed image body upward.
    let bounds = connected_bounds(
        seed,
        regions,
        body_font * 3.0,
        if image_only { 0.0 } else { body_font * 3.0 },
    );
    if image_only {
        return Some(bounds);
    }

    Some(padded(
        bounds,
        body_font * 0.4,
        dimensions.width,
        native_top,
        caption.y_min,
    ))
}

struct NativeRegions {
    rects: Vec<TextRect>,
    diagram_labels: Vec<TextRect>,
    diagram_only: bool,
}

fn overlaps(a: TextRect, b: TextRect) -> bool {
    a.x_min < b.x_max && b.x_min < a.x_max && a.y_min < b.y_max && b.y_min < a.y_max
}

fn contains_rect(outer: TextRect, inner: TextRect) -> bool {
    outer.x_min <= inner.x_min
        && outer.y_min <= inner.y_min
        && outer.x_max >= inner.x_max
        && outer.y_max >= inner.y_max
}

fn valid_rect(rect: TextRect) -> bool {
    [rect.x_min, rect.y_min, rect.x_max, rect.y_max]
        .into_iter()
        .all(f32::is_finite)
        && rect.x_min < rect.x_max
        && rect.y_min < rect.y_max
}

struct VectorContext {
    glyphs: Vec<TextRect>,
    barriers: Vec<TextRect>,
    windows: Vec<(usize, TextRect)>,
}

fn complete_vector_glyphs(index: &ReadingIndex, page: &super::ReadingPage) -> bool {
    index
        .tokens
        .iter()
        .filter(|token| token.page == page.number && !token.text.trim().is_empty())
        .all(|token| {
            token.provenance == super::Provenance::Native
                && !token.rects.is_empty()
                && token.rects.iter().all(|rect| {
                    valid_rect(*rect)
                        && rect.x_min >= 0.0
                        && rect.y_min >= 0.0
                        && rect.x_max <= page.width
                        && rect.y_max <= page.height
                })
        })
}

fn vector_context(
    index: &ReadingIndex,
    candidate: &Caption<'_>,
    captions: &[Caption<'_>],
    font: f32,
) -> Option<VectorContext> {
    let page = index
        .pages
        .iter()
        .find(|page| page.number == candidate.page)?;
    if captions
        .iter()
        .filter(|caption| caption.page == candidate.page)
        .count()
        > 64
        || !complete_vector_glyphs(index, page)
    {
        return None;
    }
    let glyphs = index
        .tokens
        .iter()
        .filter(|token| token.page == candidate.page)
        .flat_map(|token| token.rects.iter().copied())
        .take(32769)
        .collect::<Vec<_>>();
    if glyphs.is_empty() || glyphs.len() > 32768 || glyphs.iter().any(|r| !valid_rect(*r)) {
        return None;
    }
    let mut barriers = captions
        .iter()
        .filter(|caption| caption.page == candidate.page)
        .map(|caption| caption.rect)
        .collect::<Vec<_>>();
    for paragraph in index
        .objects
        .paragraph
        .iter()
        .filter(|paragraph| !captions.iter().any(|caption| caption.contains(paragraph)))
    {
        let text = paragraph_tokens(index, paragraph, candidate.page);
        if !text.is_empty() && prose_barrier(&text, font) {
            barriers.push(union(text.iter().flat_map(|t| t.rects.iter().copied())));
        }
    }
    for table in captions
        .iter()
        .filter(|c| c.page == candidate.page && c.kind == "Table")
    {
        let grid = table_below(index, table, captions, font, &[])
            .or_else(|| table_above(index, table, captions, font, &[]));
        if let Some(grid) = grid {
            barriers.push(grid);
        } else if table.rect.y_max < candidate.rect.y_min
            && horizontal_gap(table.rect, candidate.rect) == 0.0
        {
            // A table caption without an observed grid leaves its lower body
            // unresolved. It cannot authorize collecting marks for a figure.
            return None;
        }
    }
    if barriers.len() > 4096 || barriers.iter().any(|r| !valid_rect(*r)) {
        return None;
    }
    let mut windows = Vec::new();
    for caption in captions
        .iter()
        .filter(|c| c.page == candidate.page && c.kind == "Figure")
    {
        let mut top = page.height * 0.05;
        for barrier in &barriers {
            let overlap =
                barrier.x_max.min(caption.rect.x_max) - barrier.x_min.max(caption.rect.x_min);
            if barrier.y_max < caption.rect.y_min
                && overlap > (caption.rect.x_max - caption.rect.x_min) * 0.35
            {
                top = top.max(barrier.y_max + 4.0);
            }
        }
        let height = caption.rect.y_min - top;
        if height >= 35.0 && height <= page.height * 0.70 {
            windows.push((
                caption.paragraph.start,
                TextRect {
                    x_min: caption.rect.x_min,
                    y_min: top,
                    x_max: caption.rect.x_max,
                    y_max: caption.rect.y_min,
                },
            ));
        }
    }
    Some(VectorContext {
        glyphs,
        barriers,
        windows,
    })
}

fn marker_groups(regions: &[TextRect], distance: f32) -> Vec<Vec<TextRect>> {
    // Exactly n(n-1)/2 pair checks, with n <=4096. Union by smaller root
    // preserves deterministic group ordering without unbounded transitive scans.
    const fn root(owners: &mut [usize], mut index: usize) -> usize {
        while owners[index] != index {
            owners[index] = owners[owners[index]];
            index = owners[index];
        }
        index
    }
    let mut owners = (0..regions.len()).collect::<Vec<_>>();
    for left in 0..regions.len() {
        for right in left + 1..regions.len() {
            if horizontal_gap(regions[left], regions[right])
                .hypot(vertical_gap(regions[left], regions[right]))
                <= distance
            {
                let a = root(&mut owners, left);
                let b = root(&mut owners, right);
                owners[a.max(b)] = a.min(b);
            }
        }
    }
    let mut groups = std::collections::BTreeMap::<usize, Vec<TextRect>>::new();
    for (index, rect) in regions.iter().enumerate() {
        let owner = root(&mut owners, index);
        groups.entry(owner).or_default().push(*rect);
    }
    groups.into_values().collect()
}

const MAX_MARKER_CHECKS: usize = 16_777_216;

const fn marker_checks(count: usize, context: &VectorContext) -> usize {
    let exclusions = context.glyphs.len().saturating_add(context.barriers.len());
    let groups = context.barriers.len().saturating_add(context.windows.len());
    let per_owner = count
        .saturating_mul(exclusions)
        .saturating_add(count.saturating_mul(count.saturating_sub(1)) / 2)
        .saturating_add(count.saturating_mul(groups))
        .saturating_add(context.barriers.len().saturating_mul(2));
    // Missing owners return before graph/exclusion work. Multiplying by all
    // eligible windows bounds repeated graphs across the complete page.
    per_owner.saturating_mul(context.windows.len())
}

fn owned_markers(
    components: &[super::graphics::vectors::InkComponent],
    context: &VectorContext,
    font: f32,
    owner: usize,
) -> Option<TextRect> {
    if components.len() > super::graphics::vectors::MAX_COMPONENTS
        || context.windows.len() > 64
        || !context.windows.iter().any(|(id, _)| *id == owner)
        || marker_checks(components.len(), context) > MAX_MARKER_CHECKS
        || !font.is_finite()
        || font <= 0.0
    {
        return None;
    }
    let regions = components
        .iter()
        .filter_map(|component| {
            let rect = component.rect();
            (component.pixels > 0
                && valid_rect(rect)
                && (rect.x_max - rect.x_min).max(rect.y_max - rect.y_min) <= font
                && !context
                    .glyphs
                    .iter()
                    .chain(&context.barriers)
                    .any(|r| overlaps(rect, *r)))
            .then_some(rect)
        })
        .collect::<Vec<_>>();
    let bounds = marker_groups(&regions, font * 1.5)
        .into_iter()
        .filter_map(|group| {
            if group.len() < 6 {
                return None;
            }
            let bounds = union(group.into_iter());
            if context.barriers.iter().any(|r| overlaps(bounds, *r)) {
                return None;
            }
            let mut owners = context
                .windows
                .iter()
                .filter(|(_, window)| contains_rect(*window, bounds));
            let first = owners.next()?;
            (first.0 == owner && owners.next().is_none()).then_some(bounds)
        })
        .reduce(|a, b| union([a, b].into_iter()))?;
    // Multiple separately owned clusters still produce one product rectangle.
    // Their final envelope must not bridge a known barrier.
    (!context
        .barriers
        .iter()
        .any(|barrier| overlaps(bounds, *barrier)))
    .then_some(bounds)
}

fn vector_region(
    index: &ReadingIndex,
    candidate: &Caption<'_>,
    captions: &[Caption<'_>],
    graphics: &super::graphics::PageGraphics,
    native: Option<TextRect>,
) -> Option<TextRect> {
    if candidate.kind != "Figure" || !graphics.images.is_empty() || graphics.unsupported_images != 0
    {
        return None;
    }
    let evidence = graphics.vectors.as_ref()?;
    let page = index.pages.iter().find(|p| p.number == candidate.page)?;
    if evidence.status != "complete"
        || evidence.components.len() < 6
        || evidence.dpi != super::graphics::vectors::DPI
        || evidence.contrast != super::graphics::vectors::CONTRAST
        || evidence.raster_sha256.is_none()
        || evidence.width.zip(evidence.height) != super::graphics::vectors::dimensions(page)
        || page.provenance != super::Provenance::Native
        || index.gaps.iter().any(|gap| gap.page == candidate.page)
    {
        return None;
    }
    let font = page_font(index, candidate.page);
    let context = vector_context(index, candidate, captions, font)?;
    let vectors = owned_markers(
        &evidence.components,
        &context,
        font,
        candidate.paragraph.start,
    )?;
    let bounds = native.map_or(vectors, |native| union([native, vectors].into_iter()));
    (!context
        .barriers
        .iter()
        .any(|barrier| overlaps(bounds, *barrier)))
    .then_some(bounds)
}

fn table_floor(
    index: &ReadingIndex,
    candidate: &Caption<'_>,
    captions: &[Caption<'_>],
    images: &[TextRect],
    font: f32,
    mut top: f32,
) -> f32 {
    // A preceding table's caption is above its cells. The caption alone cannot
    // prevent those short numeric paragraphs from becoming a later figure's
    // native seed. Use the same observed grid as the table detector, never an
    // inferred frame or a caption-only exclusion band.
    for table in captions.iter().filter(|other| {
        other.kind == "Table"
            && other.page == candidate.page
            && other.rect.y_max < candidate.rect.y_min
    }) {
        if let Some(grid) = table_below(index, table, captions, font, images) {
            let overlap =
                grid.x_max.min(candidate.rect.x_max) - grid.x_min.max(candidate.rect.x_min);
            if grid.y_max < candidate.rect.y_min
                && overlap > (candidate.rect.x_max - candidate.rect.x_min) * 0.35
            {
                top = top.max(grid.y_max + 4.0);
            }
        }
    }
    top
}

impl NativeRegions {
    fn encloses_image(&self, image: TextRect) -> bool {
        if !self.diagram_only || self.diagram_labels.len() < 3 {
            return false;
        }
        let bounds = union(self.diagram_labels.iter().copied());
        bounds.x_min <= image.x_min
            && bounds.x_max >= image.x_max
            && bounds.y_min < image.y_min
            && bounds.y_max > image.y_max
            && self
                .diagram_labels
                .iter()
                .any(|label| label.y_max < image.y_min)
            && self
                .diagram_labels
                .iter()
                .any(|label| label.y_min > image.y_max)
    }
}

fn native_regions(
    index: &ReadingIndex,
    candidate: &Caption<'_>,
    captions: &[Caption<'_>],
    top: f32,
    body_font: f32,
) -> NativeRegions {
    let mut result = NativeRegions {
        rects: Vec::new(),
        diagram_labels: Vec::new(),
        diagram_only: true,
    };
    let page = candidate.page;
    let caption = candidate.rect;
    let caption_start = candidate.paragraph.start;
    // Printed diagram labels/ticks establish an observed extent. Do not fill
    // whitespace back to a page margin or include the separate caption body.
    for paragraph in index
        .objects
        .paragraph
        .iter()
        .filter(|p| !captions.iter().any(|c| c.contains(p)))
    {
        let text = paragraph_tokens(index, paragraph, page);
        if text.is_empty() || prose_barrier(&text, body_font) {
            continue;
        }
        let rect = union(text.iter().flat_map(|t| t.rects.iter().copied()));
        if rect.y_min < top || rect.y_max > caption.y_min {
            continue;
        }
        let nearest = captions
            .iter()
            .filter(|c| c.page == page && c.rect.y_min >= rect.y_max)
            .min_by(|a, b| {
                let distance = |c: &TextRect| {
                    let dx = (c.x_min - rect.x_max).max(rect.x_min - c.x_max).max(0.0);
                    4.0f32.mul_add((c.y_min - rect.y_max).powi(2), dx * dx)
                };
                distance(&a.rect).total_cmp(&distance(&b.rect))
            });
        if nearest.is_some_and(|c| c.paragraph.start == caption_start) {
            result.rects.push(rect);
            if horizontal_gap(rect, caption) == 0.0 {
                let diagram_label = text.len() <= 12
                    && text.iter().all(|token| {
                        !token.text.chars().any(char::is_numeric)
                            && !token.rects.is_empty()
                            && token.rects.iter().all(|r| {
                                let height = r.y_max - r.y_min;
                                height > 0.0 && height < body_font * 0.85
                            })
                    });
                result.diagram_only &= diagram_label;
                if diagram_label {
                    result.diagram_labels.push(rect);
                }
            }
        }
    }
    result
}

fn prose_top(
    index: &ReadingIndex,
    candidate: &Caption<'_>,
    captions: &[Caption<'_>],
    body_font: f32,
    height: f32,
) -> f32 {
    let page = candidate.page;
    let caption = candidate.rect;
    let mut top = height * 0.05;
    for paragraph in &index.objects.paragraph {
        if candidate.contains(paragraph) {
            continue;
        }
        let text = paragraph_tokens(index, paragraph, page);
        if text.is_empty() {
            continue;
        }
        if !captions.iter().any(|c| c.contains(paragraph)) && !prose_barrier(&text, body_font) {
            continue;
        }
        let rect = union(text.iter().flat_map(|token| token.rects.iter().copied()));
        let overlap = rect.x_max.min(caption.x_max) - rect.x_min.max(caption.x_min);
        if rect.y_max < caption.y_min && overlap > (caption.x_max - caption.x_min) * 0.35 {
            top = top.max(rect.y_max + 4.0);
        }
    }
    top
}

fn vertical_gap(a: TextRect, b: TextRect) -> f32 {
    (a.y_min - b.y_max).max(b.y_min - a.y_max).max(0.0)
}

fn connected_bounds(
    mut bounds: TextRect,
    regions: &[TextRect],
    horizontal: f32,
    vertical: f32,
) -> TextRect {
    // Each successful step consumes one candidate; at most n² bounded checks.
    let mut pending = regions.to_vec();
    for _ in 0..pending.len() {
        let mut changed = false;
        pending.retain(|rect| {
            if horizontal_gap(*rect, bounds) <= horizontal
                && vertical_gap(*rect, bounds) <= vertical
            {
                bounds = union([bounds, *rect].into_iter());
                changed = true;
                false
            } else {
                true
            }
        });
        if !changed {
            break;
        }
    }
    bounds
}

fn image_owner<'a>(
    captions: &'a [Caption<'a>],
    page: u32,
    rect: TextRect,
) -> Option<&'a Caption<'a>> {
    let distance = |caption: &Caption<'_>| {
        4.0_f32.mul_add(
            vertical_gap(caption.rect, rect).powi(2),
            horizontal_gap(caption.rect, rect).powi(2),
        )
    };
    let mut owners = captions
        .iter()
        .filter(|caption| {
            caption.page == page
                && ((caption.kind == "Figure" && caption.rect.y_min >= rect.y_max)
                    || (caption.kind == "Table" && caption.rect.y_max <= rect.y_min))
        })
        .collect::<Vec<_>>();
    owners.sort_by(|a, b| distance(a).total_cmp(&distance(b)));
    let first = owners.first()?;
    if owners
        .get(1)
        .is_some_and(|second| distance(first).total_cmp(&distance(second)).is_eq())
    {
        return None;
    }
    Some(*first)
}

fn horizontal_gap(a: TextRect, b: TextRect) -> f32 {
    (a.x_min - b.x_max).max(b.x_min - a.x_max).max(0.0)
}

fn padded(rect: TextRect, margin: f32, width: f32, top: f32, bottom: f32) -> TextRect {
    TextRect {
        x_min: (rect.x_min - margin).max(0.0),
        y_min: (rect.y_min - margin).max(top),
        x_max: (rect.x_max + margin).min(width),
        y_max: (rect.y_max + margin).min(bottom),
    }
}

pub(super) fn utf16_slice(text: &str, start: usize, end: usize) -> String {
    String::from_utf16_lossy(
        &text
            .encode_utf16()
            .skip(start)
            .take(end.saturating_sub(start))
            .collect::<Vec<_>>(),
    )
}

// A long diagram label can exceed a character threshold without being prose.
// Require consecutive printed lines at body size before it bounds a figure.
fn prose_barrier(text: &[&ReadingToken], body_font: f32) -> bool {
    let content = text
        .iter()
        .map(|t| t.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    if content.len() < 80 || content.to_ascii_lowercase().starts_with("step ") {
        return false;
    }
    let mut rows = Vec::<TextRect>::new();
    for rect in text.iter().flat_map(|t| t.rects.iter().copied()) {
        if rect.y_max - rect.y_min < body_font * 0.90 {
            continue;
        }
        if let Some(row) = rows
            .iter_mut()
            .find(|row| (row.y_min - rect.y_min).abs() < body_font * 0.45)
        {
            *row = union([*row, rect].into_iter());
        } else {
            rows.push(rect);
        }
    }
    rows.sort_by(|a, b| a.y_min.total_cmp(&b.y_min));
    rows.windows(2).any(|pair| {
        pair[1].y_min - pair[0].y_min < body_font * 2.2
            && (pair[0].x_min - pair[1].x_min).abs() < body_font * 2.5
    })
}

fn member_spans(index: &ReadingIndex, page: u32, rect: TextRect) -> Vec<TextRange> {
    let mut spans = Vec::<TextRange>::new();
    for token in index.tokens.iter().filter(|token| {
        token.page == page
            && token.rects.iter().all(|r| {
                r.x_min >= rect.x_min - 1.0
                    && r.x_max <= rect.x_max + 1.0
                    && r.y_min >= rect.y_min - 1.0
                    && r.y_max <= rect.y_max + 1.0
            })
    }) {
        if let Some(last) = spans.last_mut()
            && utf16_slice(&index.text, last.end, token.start)
                .chars()
                .all(char::is_whitespace)
        {
            last.end = token.end;
        } else {
            spans.push(TextRange {
                start: token.start,
                end: token.end,
            });
        }
    }
    spans
}

// Tables commonly put their captions above the grid, unlike figure captions.
fn remember_rows(rows: &mut Vec<[f32; 2]>, text: &[&ReadingToken]) {
    rows.extend(
        text.iter()
            .flat_map(|token| &token.rects)
            .map(|cell| [cell.y_min, cell.y_max]),
    );
    rows.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let mut merged = Vec::<[f32; 2]>::new();
    for band in rows.drain(..) {
        if let Some(last) = merged.last_mut()
            && band[0] <= last[1]
        {
            // A superscript/subscript overlapping the base glyphs belongs to
            // the same printed line, even when its top differs substantially.
            last[1] = last[1].max(band[1]);
        } else {
            merged.push(band);
        }
    }
    *rows = merged;
}

fn table_below(
    index: &ReadingIndex,
    candidate: &Caption<'_>,
    captions: &[Caption<'_>],
    font: f32,
    images: &[TextRect],
) -> Option<TextRect> {
    let page = candidate.page;
    let caption = candidate.rect;
    let dimensions = index.pages.iter().find(|p| p.number == page)?;
    let mut candidates = index
        .objects
        .paragraph
        .iter()
        .filter_map(|p| {
            let text = paragraph_tokens(index, p, page);
            if text.is_empty() {
                return None;
            }
            let rect = union(text.iter().flat_map(|t| t.rects.iter().copied()));
            (rect.y_min >= caption.y_max
                && rect.x_max > caption.x_min
                && rect.x_min < caption.x_max)
                .then_some((p, text, rect))
        })
        .collect::<Vec<_>>();
    candidates.sort_by(|a, b| a.2.y_min.total_cmp(&b.2.y_min));
    let image_barrier = images
        .iter()
        .filter(|rect| rect.y_min >= caption.y_max && horizontal_gap(**rect, caption) == 0.0)
        .map(|rect| rect.y_min)
        .reduce(f32::min)
        .unwrap_or(dimensions.height);
    let mut bounds = None;
    let mut numeric = false;
    let mut rows = Vec::new();
    for (paragraph, text, rect) in candidates {
        let gap_limit = if bounds.is_some() {
            font * 2.0
        } else {
            font * 5.0
        };
        if rect.y_max > image_barrier
            || rect.y_min - bounds.map_or(caption.y_max, |r: TextRect| r.y_max) > gap_limit
            || captions.iter().any(|c| c.contains(paragraph))
            || prose_barrier(&text, font)
        {
            break;
        }
        let content = text
            .iter()
            .map(|t| t.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        numeric |= content.chars().filter(char::is_ascii_digit).count() >= 2;
        remember_rows(&mut rows, &text);
        bounds = Some(bounds.map_or(rect, |r| union([r, rect].into_iter())));
    }
    let mut bounds = bounds?;
    if rows.len() < 2 {
        return None;
    }
    // The caption may end before the last column. Extend across the established
    // grid's rows, without absorbing a neighboring prose paragraph.
    for paragraph in &index.objects.paragraph {
        if captions.iter().any(|c| c.contains(paragraph)) {
            continue;
        }
        let text = paragraph_tokens(index, paragraph, page);
        if text.is_empty() || prose_barrier(&text, font) {
            continue;
        }
        let rect = union(text.iter().flat_map(|t| t.rects.iter().copied()));
        let cell_band = caption.y_max..=bounds.y_max;
        if cell_band.contains(&rect.y_min)
            && cell_band.contains(&rect.y_max)
            && (horizontal_gap(rect, caption) <= font * 2.0
                || repeated_grid_column(index, candidate, captions, rect, bounds, font))
        {
            numeric |= text
                .iter()
                .flat_map(|token| token.text.chars())
                .filter(char::is_ascii_digit)
                .count()
                >= 2;
            bounds = union([bounds, rect].into_iter());
        }
    }
    if !numeric {
        return None;
    }
    Some(padded(
        bounds,
        font * 0.4,
        dimensions.width,
        caption.y_max,
        image_barrier,
    ))
}

fn numeric_cell(token: &ReadingToken) -> bool {
    let text = token.text.trim_matches(['(', ')', '[', ']', ',', '%']);
    text.chars().any(|ch| ch.is_ascii_digit()) && text.parse::<f32>().is_ok_and(f32::is_finite)
}

fn table_column_rows(numeric: &[TextRect], caption_y: f32, font: f32) -> Option<Vec<f32>> {
    if numeric.len() > 256 {
        return None;
    }
    let mut best = Vec::<f32>::new();
    for anchor in numeric {
        let mut column = numeric
            .iter()
            .filter(|cell| (cell.x_min - anchor.x_min).abs() < font * 0.5)
            .map(|cell| cell.y_min)
            .collect::<Vec<_>>();
        column.sort_by(f32::total_cmp);
        column.dedup_by(|a, b| (*a - *b).abs() < font * 0.4);
        let mut run = Vec::new();
        // Start nearest the caption so unrelated earlier numeric columns cannot
        // establish a disconnected band of supposed table rows.
        for y in column.into_iter().rev() {
            if run.last().is_some_and(|last: &f32| *last - y > font * 2.2) {
                break;
            }
            run.push(y);
        }
        if run.len() >= 2 && caption_y - run[0] < font * 5.0 && run.len() > best.len() {
            best = run;
        }
    }
    (!best.is_empty()).then_some(best)
}

fn table_above(
    index: &ReadingIndex,
    candidate: &Caption<'_>,
    captions: &[Caption<'_>],
    font: f32,
    images: &[TextRect],
) -> Option<TextRect> {
    let dimensions = index
        .pages
        .iter()
        .find(|page| page.number == candidate.page)?;
    let caption = candidate.rect;
    let mut lower = dimensions.height.mul_add(-0.4, caption.y_min).max(0.0);
    for other in captions.iter().filter(|other| other.page == candidate.page) {
        if other.rect.y_max < caption.y_min && horizontal_gap(other.rect, caption) == 0.0 {
            lower = lower.max(font.mul_add(0.4, other.rect.y_max));
        }
    }
    for image in images {
        if image.y_max < caption.y_min && horizontal_gap(*image, caption) == 0.0 {
            lower = lower.max(image.y_max);
        }
    }
    let cells = index
        .objects
        .paragraph
        .iter()
        .filter(|paragraph| !captions.iter().any(|c| c.contains(paragraph)))
        .flat_map(|paragraph| paragraph_tokens(index, paragraph, candidate.page))
        .filter(|token| {
            !token.rects.is_empty()
                && token.rects.iter().all(|rect| {
                    rect.y_min >= lower
                        && rect.y_max <= caption.y_min
                        && rect.x_min >= caption.x_min - font
                        && rect.x_max <= caption.x_max + font
                })
        })
        .collect::<Vec<_>>();
    if cells.len() > 2048 {
        return None;
    }
    let numeric = cells
        .iter()
        .copied()
        .filter(|token| numeric_cell(token))
        .map(|token| union(token.rects.iter().copied()))
        .collect::<Vec<_>>();
    let best = table_column_rows(&numeric, caption.y_min, font)?;
    let (&last, &first) = (best.first()?, best.last()?);
    let mut members = cells
        .iter()
        .copied()
        .filter(|token| {
            token
                .rects
                .iter()
                .all(|rect| best.iter().any(|y| (rect.y_min - y).abs() < font * 0.4))
        })
        .collect::<Vec<_>>();
    // Include one adjacent printed header row, keeping arbitrary earlier prose
    // out of the grid. The resulting region still consists of observed tokens.
    let header_y = cells
        .iter()
        .flat_map(|token| &token.rects)
        .filter(|rect| {
            rect.y_min < font.mul_add(-0.4, first) && rect.y_min >= font.mul_add(-2.2, first)
        })
        .map(|rect| rect.y_min)
        .max_by(f32::total_cmp);
    if let Some(y) = header_y {
        members.extend(cells.iter().copied().filter(|token| {
            token
                .rects
                .iter()
                .all(|rect| (rect.y_min - y).abs() < font * 0.4)
        }));
    }
    let bounds = union(members.iter().flat_map(|token| token.rects.iter().copied()));
    if bounds.y_max < last
        || bounds.x_min >= bounds.x_max
        || prose_between_grid_and_caption(index, candidate, bounds, font)
    {
        return None;
    }
    Some(padded(
        bounds,
        font * 0.4,
        dimensions.width,
        lower,
        caption.y_min,
    ))
}

fn prose_between_grid_and_caption(
    index: &ReadingIndex,
    candidate: &Caption<'_>,
    grid: TextRect,
    font: f32,
) -> bool {
    index.objects.paragraph.iter().any(|paragraph| {
        let text = paragraph_tokens(index, paragraph, candidate.page);
        if text.is_empty() || !prose_barrier(&text, font) {
            return false;
        }
        let rect = union(text.iter().flat_map(|token| token.rects.iter().copied()));
        // A method column occupying the established grid rows remains a grid
        // member. Separate prose below it cannot be crossed to reach a caption.
        rect.y_min >= grid.y_max
            && rect.y_max <= candidate.rect.y_min
            && horizontal_gap(rect, candidate.rect) == 0.0
    })
}

fn repeated_grid_column(
    index: &ReadingIndex,
    candidate: &Caption<'_>,
    captions: &[Caption<'_>],
    column: TextRect,
    grid: TextRect,
    font: f32,
) -> bool {
    let distance = |caption: &Caption<'_>| {
        let dy = (caption.rect.y_min - column.y_max)
            .max(column.y_min - caption.rect.y_max)
            .max(0.0);
        dy.mul_add(dy, horizontal_gap(caption.rect, column).powi(2))
    };
    if captions.iter().any(|other| {
        other.page == candidate.page
            && other.paragraph.start != candidate.paragraph.start
            && distance(other) < distance(candidate)
    }) {
        return false;
    }
    let owned = index
        .objects
        .paragraph
        .iter()
        .filter(|paragraph| !captions.iter().any(|caption| caption.contains(paragraph)))
        .flat_map(|paragraph| paragraph_tokens(index, paragraph, candidate.page))
        .flat_map(|token| token.rects.iter().copied())
        .filter(|rect| rect.y_min >= grid.y_min && rect.y_max <= grid.y_max)
        .collect::<Vec<_>>();
    let mut rows = Vec::<f32>::new();
    for remote in owned
        .iter()
        .filter(|rect| horizontal_gap(**rect, column) == 0.0)
    {
        if owned.iter().any(|cell| {
            horizontal_gap(*cell, grid) == 0.0 && (cell.y_min - remote.y_min).abs() < font * 0.35
        }) && rows.iter().all(|y| (*y - remote.y_min).abs() > font * 0.5)
        {
            rows.push(remote.y_min);
        }
    }
    rows.len() >= 2
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source_index::{Paragraph, Provenance, ReadingPage, TextObjects};

    // These tests specify the detector's own decisions, so they shadow the
    // public entry points with the fallback switched off. Fallback behavior is
    // tested in `fallback_tests`.
    fn find(index: &ReadingIndex) -> Vec<Figure> {
        detect(index, &[], Fallback::Withhold)
    }

    fn find_with_images(
        index: &ReadingIndex,
        pages: &[super::super::graphics::PageGraphics],
    ) -> Vec<Figure> {
        detect(index, pages, Fallback::Withhold)
    }

    // Independently specified native-coordinate fixtures; no paper artifacts.
    fn fixture(lines: &[(&str, &str, f32, f32)]) -> ReadingIndex {
        let mut index = ReadingIndex {
            schema_version: super::super::SCHEMA_VERSION,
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
        index
    }

    fn markers() -> Vec<super::super::graphics::vectors::InkComponent> {
        (0..6)
            .map(|i| super::super::graphics::vectors::InkComponent {
                bounds: [100 + i * 4, 200, 102 + i * 4, 202],
                pixels: 4,
            })
            .collect()
    }

    fn marker_context() -> VectorContext {
        VectorContext {
            glyphs: vec![],
            barriers: vec![],
            windows: vec![(
                7,
                TextRect {
                    x_min: 40.0,
                    y_min: 80.0,
                    x_max: 180.0,
                    y_max: 200.0,
                },
            )],
        }
    }

    #[test]
    fn should_keep_whole_components_when_glyphs_or_barriers_touch_candidate_ink() {
        let components = markers();
        let mut context = marker_context();
        assert_eq!(
            owned_markers(&components, &context, 10.0, 7),
            Some(TextRect {
                x_min: 50.0,
                y_min: 100.0,
                x_max: 61.0,
                y_max: 101.0,
            })
        );
        context.glyphs.push(components[0].rect());
        assert!(owned_markers(&components, &context, 10.0, 7).is_none());
        context.glyphs.clear();
        // The gap contains no pixel, but the complete group crosses a barrier.
        context.barriers.push(TextRect {
            x_min: 51.2,
            y_min: 90.0,
            x_max: 51.8,
            y_max: 120.0,
        });
        assert!(owned_markers(&components, &context, 10.0, 7).is_none());
        context.barriers.clear();
        let mut crossing = components;
        crossing[0].bounds = [20, 200, 102, 202];
        assert!(owned_markers(&crossing, &context, 10.0, 7).is_none());
    }

    #[test]
    fn should_limit_total_graph_work_when_multiple_captions_share_a_vector_page() {
        let mut context = marker_context();
        assert!(marker_checks(4096, &context) < MAX_MARKER_CHECKS);
        context.windows.push((8, context.windows[0].1));
        assert!(marker_checks(4096, &context) > MAX_MARKER_CHECKS);
        let components = vec![markers()[0].clone(); 4096];
        assert!(owned_markers(&components, &context, 10.0, 7).is_none());
        assert_eq!(marker_checks(usize::MAX, &context), usize::MAX);
    }

    #[test]
    fn should_withhold_a_combined_envelope_when_separate_clusters_surround_a_barrier() {
        let mut components = markers();
        let second = markers().into_iter().map(|mut marker| {
            marker.bounds[0] += 120;
            marker.bounds[2] += 120;
            marker
        });
        components.extend(second);
        let mut context = marker_context();
        assert!(owned_markers(&components, &context, 10.0, 7).is_some());
        context.barriers.push(TextRect {
            x_min: 80.0,
            y_min: 90.0,
            x_max: 90.0,
            y_max: 110.0,
        });
        assert!(owned_markers(&components, &context, 10.0, 7).is_none());
    }

    #[test]
    fn should_withhold_groups_when_caption_ownership_is_missing_partial_or_ambiguous() {
        let components = markers();
        let mut context = marker_context();
        assert!(owned_markers(&components, &context, 10.0, 8).is_none());
        context.windows.push((8, context.windows[0].1));
        assert!(owned_markers(&components, &context, 10.0, 7).is_none());
        context.windows.pop();
        context.windows[0].1.x_min = 50.5;
        assert!(owned_markers(&components, &context, 10.0, 7).is_none());
        context.windows.clear();
        assert!(owned_markers(&components, &context, 10.0, 7).is_none());
    }

    fn vector_page() -> super::super::graphics::PageGraphics {
        super::super::graphics::PageGraphics {
            page: 1,
            status: "unsupported_trace".into(),
            trace_sha256: Some("a".repeat(64)),
            images: vec![],
            unsupported_images: 0,
            mask: None,
            vectors: Some(super::super::graphics::VectorPageEvidence {
                status: "complete".into(),
                raster_sha256: Some("b".repeat(64)),
                dpi: 144,
                contrast: 5,
                width: Some(1200),
                height: Some(1600),
                components: markers(),
                diagnostic: None,
            }),
        }
    }

    #[test]
    fn should_add_only_owned_vector_support_when_native_figure_geometry_is_empty() {
        let index = fixture(&[("Figure 1: Compact marks.", "caption", 40.0, 250.0)]);
        assert!(find(&index)[0].rect.is_none());
        let result = find_with_images(&index, &[vector_page()]);
        assert_eq!(
            result[0].rect,
            Some(TextRect {
                x_min: 50.0,
                y_min: 100.0,
                x_max: 61.0,
                y_max: 101.0
            })
        );
        assert_eq!(result[0].start, find(&index)[0].start);
        assert_eq!(result[0].caption, find(&index)[0].caption);
    }

    #[test]
    fn should_withhold_vector_support_when_a_known_native_token_has_no_geometry() {
        let original = fixture(&[("Figure 1: Compact marks.", "caption", 40.0, 250.0)]);
        assert!(
            find_with_images(&original, &[vector_page()])[0]
                .rect
                .is_some()
        );
        for text in ["unlocated", " "] {
            let mut index = original.clone();
            let start = index.text.encode_utf16().count();
            index.text.push_str(text);
            let end = index.text.encode_utf16().count();
            index.pages[0].end = end;
            index.tokens.push(ReadingToken {
                start,
                end,
                page: 1,
                text: text.into(),
                rects: vec![],
                provenance: Provenance::Native,
            });
            assert_eq!(
                find_with_images(&index, &[vector_page()])[0].rect.is_none(),
                text == "unlocated"
            );
        }
    }

    #[test]
    fn should_keep_complete_joined_table_ownership_when_vector_evidence_shares_the_page() {
        let mut index =
            split_caption_fixture("TABLE I", "body", "AVERAGE SCORE COMPARISON", "body");
        let extra = fixture(&[("Figure 1: Compact marks.", "caption", 40.0, 300.0)]);
        index.text.push_str("\n\n");
        let offset = index.text.encode_utf16().count();
        index.text.push_str(&extra.text);
        index
            .tokens
            .extend(extra.tokens.into_iter().map(|mut token| {
                token.start += offset;
                token.end += offset;
                token
            }));
        index
            .objects
            .paragraph
            .extend(extra.objects.paragraph.into_iter().map(|mut paragraph| {
                paragraph.start += offset;
                paragraph.end += offset;
                paragraph
            }));
        index.pages[0].end = index.text.encode_utf16().count();
        let all = captions(&index, &[]);
        let table = all.iter().find(|c| c.kind == "Table").unwrap();
        assert!(
            table.contains(&index.objects.paragraph[0])
                && table.contains(&index.objects.paragraph[1])
        );
        let figure = all.iter().find(|c| c.kind == "Figure").unwrap();
        let context = vector_context(&index, figure, &all, page_font(&index, 1)).unwrap();
        assert!(context.barriers.contains(&table.rect));
        let before = find(&index)
            .into_iter()
            .find(|f| f.kind == "table")
            .unwrap();
        let after = find_with_images(&index, &[vector_page()])
            .into_iter()
            .find(|f| f.kind == "table")
            .unwrap();
        assert_eq!(
            serde_json::to_value(before).unwrap(),
            serde_json::to_value(after).unwrap()
        );
    }

    #[test]
    fn should_preserve_native_image_and_table_paths_when_vector_evidence_is_unavailable() {
        let original = fixture(&[("Figure 1: Compact marks.", "caption", 40.0, 250.0)]);
        for case in [
            "gap",
            "ocr",
            "missing_native",
            "unsupported",
            "dimensions",
            "policy",
            "images",
        ] {
            let mut index = original.clone();
            let mut page = vector_page();
            match case {
                "gap" => index.gaps.push(super::super::IndexGap {
                    page: 1,
                    reason: "unreadable".into(),
                }),
                "ocr" => index.pages[0].provenance = Provenance::Ocr,
                "missing_native" => index.tokens.clear(),
                "unsupported" => page.vectors.as_mut().unwrap().status = "component_limit".into(),
                "dimensions" => page.vectors.as_mut().unwrap().width = Some(1199),
                "policy" => page.vectors.as_mut().unwrap().dpi = 72,
                "images" => page.images.push(TextRect {
                    x_min: 60.0,
                    y_min: 150.0,
                    x_max: 100.0,
                    y_max: 230.0,
                }),
                _ => unreachable!(),
            }
            let with = find_with_images(&index, &[page.clone()]);
            page.vectors = None;
            let without = find_with_images(&index, &[page]);
            assert_eq!(
                with.iter().map(|f| f.rect).collect::<Vec<_>>(),
                without.iter().map(|f| f.rect).collect::<Vec<_>>(),
                "{case}"
            );
        }
        let table = fixture(&[("Table 1: Grid not supplied.", "caption", 40.0, 250.0)]);
        assert_eq!(
            find_with_images(&table, &[vector_page()])[0].rect,
            find(&table)[0].rect
        );
    }

    fn split_caption_fixture(
        label: &str,
        label_kind: &str,
        title: &str,
        title_kind: &str,
    ) -> ReadingIndex {
        let mut index = fixture(&[
            (label, label_kind, 100.0, 100.0),
            (title, title_kind, 100.0, 112.0),
            ("METHOD", "body", 104.0, 136.0),
            ("VALUE", "body", 176.0, 136.0),
            ("12.5", "body", 104.0, 154.0),
            ("26.0", "body", 176.0, 154.0),
        ]);
        for p in &index.objects.paragraph[..2] {
            let bounds = union(
                tokens(&index, p.start, p.end)
                    .iter()
                    .flat_map(|t| t.rects.iter().copied()),
            );
            let delta = (bounds.x_min + bounds.x_max).mul_add(-0.5, 150.0);
            for t in index
                .tokens
                .iter_mut()
                .filter(|t| p.start <= t.start && t.end <= p.end)
            {
                for r in &mut t.rects {
                    r.x_min += delta;
                    r.x_max += delta;
                }
            }
        }
        index
    }

    #[test]
    fn should_join_complete_table_text_when_centered_label_and_title_have_an_observed_grid() {
        for label in ["TABLE I", "TABLE II", "TABLE III", "TABLE IV", "TABLE V"] {
            for kind in ["caption", "body", "footnote"] {
                for title_kind in ["body", "float"] {
                    let index =
                        split_caption_fixture(label, kind, "AVERAGE SCORE COMPARISON", title_kind);
                    let before = serde_json::to_value(&index).unwrap();
                    let found = find(&index);
                    assert_eq!(found.len(), 1, "{label}/{kind}/{title_kind}");
                    assert_eq!(
                        found[0].caption,
                        format!("{label}\n\nAVERAGE SCORE COMPARISON")
                    );
                    assert_eq!(found[0].start, index.objects.paragraph[0].start);
                    assert_eq!(found[0].end, index.objects.paragraph[1].end);
                    assert!(found[0].rect.unwrap().y_min > 122.0);
                    assert!(found[0].spans.iter().all(|s| s.start >= found[0].end));
                    assert_eq!(serde_json::to_value(&index).unwrap(), before);
                }
            }
        }
    }

    #[test]
    fn should_preserve_the_label_only_candidate_when_no_table_grid_corroborates_its_title() {
        for kind in ["caption", "body"] {
            let mut index =
                split_caption_fixture("TABLE I", kind, "AVERAGE SCORE COMPARISON", "body");
            index.objects.paragraph.truncate(2);
            let found = find(&index);
            if kind == "caption" {
                assert_eq!(found.len(), 1);
                assert_eq!(found[0].caption, "TABLE I");
            } else {
                assert!(found.is_empty());
            }
        }
    }

    #[test]
    fn should_withhold_a_bare_table_label_when_its_numbers_form_only_one_column() {
        let mut index =
            split_caption_fixture("TABLE I", "body", "AVERAGE SCORE COMPARISON", "body");
        for t in index
            .tokens
            .iter_mut()
            .filter(|t| t.start >= 4 && (t.rects[0].x_min - 176.0).abs() < 0.01)
        {
            for r in &mut t.rects {
                r.x_min -= 72.0;
                r.x_max -= 72.0;
            }
        }
        assert!(find(&index).is_empty());
    }

    #[test]
    fn should_reject_title_ownership_when_its_paragraph_is_a_heading_list_equation_or_caption() {
        for kind in ["heading", "list", "equation", "caption", "footnote"] {
            let index = split_caption_fixture("TABLE I", "body", "AVERAGE SCORE COMPARISON", kind);
            assert!(find(&index).is_empty(), "{kind}");
        }
    }

    #[test]
    fn should_reject_title_ownership_when_its_text_is_prose_an_equation_or_another_label() {
        for title in [
            "Average score comparison",
            "AVERAGE = SCORE COMPARISON",
            "1. AVERAGE SCORE COMPARISON",
            "TABLE II",
        ] {
            let index = split_caption_fixture("TABLE I", "body", title, "body");
            assert!(find(&index).is_empty(), "{title}");
        }
    }

    #[test]
    fn should_withhold_a_join_when_a_title_lies_on_another_page_or_column() {
        for other_page in [false, true] {
            let mut index =
                split_caption_fixture("TABLE I", "body", "AVERAGE SCORE COMPARISON", "body");
            let title = &index.objects.paragraph[1];
            for t in index
                .tokens
                .iter_mut()
                .filter(|t| title.start <= t.start && t.end <= title.end)
            {
                if other_page {
                    t.page = 2;
                } else {
                    for r in &mut t.rects {
                        r.x_min += 200.0;
                        r.x_max += 200.0;
                    }
                }
            }
            assert!(find(&index).is_empty());
        }
    }

    #[test]
    fn should_withhold_a_join_when_intervening_native_characters_are_not_whitespace() {
        let mut index =
            split_caption_fixture("TABLE I", "body", "AVERAGE SCORE COMPARISON", "body");
        index.text.replace_range(7..9, "xx");
        assert!(find(&index).is_empty());
    }

    #[test]
    fn should_withhold_a_join_when_the_title_is_a_disjoint_logical_paragraph() {
        let mut index =
            split_caption_fixture("TABLE I", "body", "AVERAGE SCORE COMPARISON", "body");
        let title = &mut index.objects.paragraph[1];
        title.spans = vec![
            TextRange {
                start: title.start,
                end: title.start + 7,
            },
            TextRange {
                start: title.start + 8,
                end: title.end,
            },
        ];
        assert!(find(&index).is_empty());
    }

    #[test]
    fn should_withhold_a_join_when_caption_lines_are_interleaved_with_unrelated_prose() {
        let mut index = fixture(&[
            (
                "Some unrelated prose next to Figure 3: First caption line",
                "body",
                50.0,
                100.0,
            ),
            (
                "More unrelated prose next to its second caption line",
                "body",
                50.0,
                112.0,
            ),
        ]);
        let end = index.objects.paragraph[1].end;
        index.objects.paragraph[0].end = end;
        index.objects.paragraph.truncate(1);
        assert!(find(&index).is_empty());
    }

    #[test]
    fn should_withhold_a_join_when_native_page_evidence_is_incomplete_or_not_native() {
        for case in 0..4 {
            let mut index =
                split_caption_fixture("TABLE I", "body", "AVERAGE SCORE COMPARISON", "body");
            match case {
                0 => index.gaps.push(super::super::IndexGap {
                    page: 1,
                    reason: "failed native extraction".into(),
                }),
                1 => index.pages.clear(),
                2 => index.pages[0].provenance = Provenance::Ocr,
                _ => index.tokens[2].provenance = Provenance::Ocr,
            }
            assert!(find(&index).is_empty(), "case {case}");
        }
    }

    #[test]
    fn should_withhold_a_join_when_native_caption_geometry_is_invalid_or_multiline() {
        for case in 0..4 {
            let mut index =
                split_caption_fixture("TABLE I", "body", "AVERAGE SCORE COMPARISON", "body");
            match case {
                0 => index.tokens[2].rects[0].x_min = f32::NAN,
                1 => index.tokens[2].rects.clear(),
                2 => index.tokens[2].rects[0].y_max = index.tokens[2].rects[0].y_min,
                _ => {
                    index.tokens[2].rects[0].y_min += 18.0;
                    index.tokens[2].rects[0].y_max += 18.0;
                }
            }
            assert!(find(&index).is_empty(), "case {case}");
        }
    }

    #[test]
    fn should_withhold_a_join_when_the_title_is_vertically_separated_from_its_label() {
        let mut index =
            split_caption_fixture("TABLE I", "body", "AVERAGE SCORE COMPARISON", "body");
        let title = &index.objects.paragraph[1];
        for t in index
            .tokens
            .iter_mut()
            .filter(|t| title.start <= t.start && t.end <= title.end)
        {
            for r in &mut t.rects {
                r.y_min += 20.0;
                r.y_max += 20.0;
            }
        }
        assert!(find(&index).is_empty());
    }

    #[test]
    fn should_withhold_a_join_when_an_observed_image_separates_the_title_from_numeric_cells() {
        let index = split_caption_fixture("TABLE I", "body", "AVERAGE SCORE COMPARISON", "body");
        let pages = vec![super::super::graphics::PageGraphics {
            page: 1,
            status: "available".into(),
            trace_sha256: None,
            images: vec![TextRect {
                x_min: 100.0,
                x_max: 200.0,
                y_min: 124.0,
                y_max: 130.0,
            }],
            unsupported_images: 0,
            mask: None,
            vectors: None,
        }];
        assert_eq!(find(&index).len(), 1);
        assert!(find_with_images(&index, &pages).is_empty());
    }

    #[test]
    fn should_withhold_a_join_when_a_heading_or_list_supplies_apparent_grid_headers() {
        for kind in ["heading", "list", "equation"] {
            let mut index =
                split_caption_fixture("TABLE I", "body", "AVERAGE SCORE COMPARISON", "body");
            index.objects.paragraph[2].kind = kind.into();
            assert!(find(&index).is_empty(), "{kind}");
        }
    }

    #[test]
    fn should_withhold_a_join_when_paragraph_endpoints_cut_through_caption_tokens() {
        for part in [0, 1] {
            let mut index =
                split_caption_fixture("TABLE I", "body", "AVERAGE SCORE COMPARISON", "body");
            index.objects.paragraph[part].start += 1;
            assert!(find(&index).is_empty());
        }
    }

    #[test]
    fn should_withhold_a_join_when_a_classified_paragraph_crosses_the_caption_grid_boundary() {
        let mut accepted = Vec::new();
        for kind in ["heading", "list", "equation"] {
            let mut index =
                split_caption_fixture("TABLE I", "body", "AVERAGE SCORE COMPARISON", "body");
            let header = index.objects.paragraph[2].clone();
            // Native reading order puts this paragraph after the caption, while
            // its two physical lines straddle the caption's vertical boundary.
            index
                .text
                .replace_range(header.start..header.end, "UPPER METHOD");
            for t in index.tokens.iter_mut().filter(|t| t.start >= header.start) {
                t.start += 6;
                t.end += 6;
            }
            for p in index
                .objects
                .paragraph
                .iter_mut()
                .filter(|p| p.start >= header.start)
            {
                if p.start > header.start {
                    p.start += 6;
                }
                p.end += 6;
            }
            index.objects.paragraph[2].kind = kind.into();
            index.pages[0].end += 6;
            let position = index.tokens.partition_point(|t| t.start < header.start);
            index.tokens.insert(
                position,
                ReadingToken {
                    start: header.start,
                    end: header.start + 5,
                    page: 1,
                    text: "UPPER".into(),
                    rects: vec![TextRect {
                        x_min: 104.0,
                        x_max: 124.0,
                        y_min: 80.0,
                        y_max: 90.0,
                    }],
                    provenance: Provenance::Native,
                },
            );
            if !find(&index).is_empty() {
                accepted.push(kind);
            }
        }
        assert!(
            accepted.is_empty(),
            "classified paragraphs supplied false grid headers: {accepted:?}"
        );
    }

    #[test]
    fn should_withhold_a_join_when_an_extended_grid_column_has_a_classified_header() {
        let mut accepted = Vec::new();
        for kind in ["heading", "list", "equation"] {
            let mut index =
                split_caption_fixture("TABLE I", "body", "AVERAGE SCORE COMPARISON", "body");
            index.objects.paragraph[2].kind = kind.into();
            for t in index
                .tokens
                .iter_mut()
                .filter(|t| matches!(t.text.as_str(), "METHOD" | "12.5"))
            {
                for r in &mut t.rects {
                    r.x_min -= 34.0;
                    r.x_max -= 34.0;
                }
            }
            if !find(&index).is_empty() {
                accepted.push(kind);
            }
        }
        assert!(
            accepted.is_empty(),
            "extended classified columns supplied false headers: {accepted:?}"
        );
    }

    #[test]
    fn should_withhold_a_join_when_a_neighboring_caption_supplies_a_grid_number() {
        let index = fixture(&[
            ("TABLE I", "body", 136.0, 100.0),
            ("AVERAGE SCORE COMPARISON", "body", 102.0, 112.0),
            ("METHOD", "body", 70.0, 136.0),
            ("VALUE", "body", 176.0, 136.0),
            ("Figure 3", "caption", 66.0, 154.0),
            ("26.0", "body", 176.0, 154.0),
        ]);
        let found = find(&index);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].kind, "figure");
    }

    #[test]
    fn should_withhold_a_join_when_excluded_prose_supplies_a_grid_header() {
        let mut index = fixture(&[
            ("TABLE I", "body", 136.0, 100.0),
            ("AVERAGE SCORE COMPARISON", "body", 102.0, 112.0),
            (
                "THIS PARAGRAPH IS ORDINARY PROSE WITH ENOUGH WORDS TO DESCRIBE AN UNRELATED RESULT",
                "body",
                104.0,
                116.0,
            ),
            ("METHOD", "body", 104.0, 136.0),
            ("VALUE", "body", 176.0, 136.0),
            ("12.5", "body", 104.0, 154.0),
            ("26.0", "body", 176.0, 154.0),
        ]);
        index.objects.paragraph[2].end = index.objects.paragraph[3].end;
        index.objects.paragraph.remove(3);
        assert!(prose_barrier(
            &paragraph_tokens(&index, &index.objects.paragraph[2], 1),
            10.0
        ));
        assert!(find(&index).is_empty());
    }

    #[test]
    fn should_withhold_a_join_when_the_only_left_header_is_outside_retained_paragraph_pieces() {
        let mut index = fixture(&[
            ("TABLE I", "body", 136.0, 100.0),
            ("AVERAGE SCORE COMPARISON", "body", 102.0, 112.0),
            ("ROW", "body", 176.0, 136.0),
            ("METHOD", "float", 104.0, 136.0),
            ("VALUE", "body", 190.0, 136.0),
            ("12.5", "body", 104.0, 154.0),
            ("26.0", "body", 176.0, 154.0),
        ]);
        let first = index.objects.paragraph[2].clone();
        let last = index.objects.paragraph[4].clone();
        index.objects.paragraph[2].end = last.end;
        index.objects.paragraph[2].spans = vec![
            TextRange {
                start: first.start,
                end: first.end,
            },
            TextRange {
                start: last.start,
                end: last.end,
            },
        ];
        index.objects.paragraph.drain(3..5);
        assert!(find(&index).is_empty());
    }

    #[test]
    fn should_recover_literal_roman_captions_when_native_paragraphs_are_body_or_footnote() {
        for (number, kind) in [
            ("I", "body"),
            ("ii", "footnote"),
            ("III", "body"),
            ("IV", "body"),
            ("V", "body"),
            ("XXIX", "body"),
        ] {
            let caption = format!("TABLE {number}: Comparison results.");
            let index = fixture(&[(caption.as_str(), kind, 50.0, 100.0)]);
            let result = find(&index);
            assert_eq!(result.len(), 1);
            assert_eq!(
                result[0].label,
                format!("Table {}", number.to_ascii_uppercase())
            );
            assert_ne!(result[0].label, "Table 1");
        }
        for invalid in ["IIII", "IC", "VX", "MIXED", "MMMM", "", "IIIIIIIIIIIIIIII"] {
            assert!(!canonical_roman(invalid), "{invalid}");
        }
    }

    #[test]
    fn should_reject_a_false_caption_when_a_prose_line_wrap_ends_with_a_reference() {
        let mut index = fixture(&[
            (
                "The following discussion explains the independent comparison of several methods",
                "body",
                50.0,
                100.0,
            ),
            (
                "and describes the corresponding visual result as shown in",
                "body",
                50.0,
                112.0,
            ),
            (
                "Fig. 2. This image illustrates the observed result.",
                "caption",
                50.0,
                124.0,
            ),
            (
                "Fig. 2: Independently placed diagram caption.",
                "caption",
                320.0,
                300.0,
            ),
        ]);
        let end = index.objects.paragraph[1].end;
        index.objects.paragraph[0].end = end;
        index.objects.paragraph.remove(1);
        let result = find(&index);
        assert_eq!(result.len(), 1);
        assert!(result[0].caption.contains("Independently placed"));
        assert_eq!(result[0].references.len(), 1);
        assert_eq!(index.objects.paragraph[1].kind, "caption");
    }

    #[test]
    fn should_reject_a_duplicate_caption_when_a_short_indented_sentence_continues_into_its_reference()
     {
        let index = fixture(&[
            (
                "Figure 4: Independently placed schematic.",
                "caption",
                50.0,
                80.0,
            ),
            (
                "We explain the model and its changes in",
                "float",
                62.0,
                200.0,
            ),
            (
                "Figure 4. A further sentence describes the method.",
                "caption",
                50.0,
                213.0,
            ),
        ]);
        let figures = find(&index);
        assert_eq!(figures.len(), 1);
        assert!(figures[0].caption.contains("Independently placed"));
        assert_eq!(figures[0].references.len(), 1);
        // The body-boundary detector has its separate multi-line threshold.
        let previous = &index.objects.paragraph[1];
        assert!(!prose_barrier(&paragraph_tokens(&index, previous, 1), 10.0));
    }

    #[test]
    fn should_preserve_a_true_caption_when_nearby_text_lacks_sentence_continuation_evidence() {
        for (label, x, y) in [
            ("A short diagram label", 62.0, 200.0),
            ("We explain the model and its changes here", 62.0, 200.0),
            ("We explain the model and its changes in.", 62.0, 200.0),
            ("We explain the model and its changes in", 62.0, 180.0),
            ("We explain the model and its changes in", 330.0, 200.0),
        ] {
            let index = fixture(&[
                (label, "float", x, y),
                (
                    "Figure 4: A separate authored caption.",
                    "caption",
                    50.0,
                    213.0,
                ),
            ]);
            assert_eq!(find(&index).len(), 1, "{label}; {x}; {y}");
        }
    }

    #[test]
    fn should_keep_short_diagram_labels_when_the_caption_continuation_guard_changes() {
        let index = fixture(&[
            (
                "Several independent descriptors are combined in",
                "float",
                70.0,
                100.0,
            ),
            ("Output", "float", 70.0, 130.0),
            ("Figure 1: Full diagram.", "caption", 50.0, 170.0),
        ]);
        let region = find(&index)[0].rect.unwrap();
        assert!(region.y_min < 100.0 && region.y_max > 130.0);
    }

    #[test]
    fn should_exclude_page_whitespace_and_caption_when_plot_labels_bound_a_diagram() {
        let index = fixture(&[
            ("Upper label", "float", 100.0, 150.0),
            ("Axis labels", "float", 100.0, 240.0),
            (
                "Figure 4: A separate long explanatory caption.",
                "caption",
                50.0,
                280.0,
            ),
        ]);
        let result = find(&index);
        let region = result[0].rect.unwrap();
        assert!(region.x_min > 90.0 && region.y_min > 140.0 && region.y_max < 260.0);
        assert!(
            result[0]
                .spans
                .iter()
                .all(|s| s.end <= index.objects.paragraph[1].end)
        );
    }

    #[test]
    fn should_withhold_region_when_caption_has_no_observed_diagram_labels() {
        let index = fixture(&[("Figure 4: A caption alone.", "caption", 50.0, 280.0)]);
        let result = find(&index);
        assert!(result[0].rect.is_none());
        assert!(result[0].spans.is_empty());
    }

    #[test]
    fn should_use_cell_bounds_when_table_caption_is_wider_than_the_grid() {
        let index = fixture(&[
            (
                "Table IX: A deliberately wide explanatory table caption.",
                "body",
                50.0,
                100.0,
            ),
            ("Method Score", "float", 100.0, 130.0),
            ("First 12.5", "footnote", 100.0, 146.0),
            ("Second 25.0", "footnote", 100.0, 162.0),
        ]);
        let result = find(&index);
        let rect = result[0].rect.unwrap();
        assert!(
            rect.x_min > 90.0 && rect.x_max < 200.0 && rect.y_min > 120.0 && rect.y_max < 180.0
        );
    }

    #[test]
    fn should_recover_grid_above_caption_when_following_numbered_heading_is_not_a_table() {
        let index = fixture(&[
            ("Method", "float", 80.0, 130.0),
            ("Score", "float", 210.0, 130.0),
            ("First", "float", 80.0, 146.0),
            ("0.553", "float", 210.0, 146.0),
            ("Second", "float", 80.0, 162.0),
            ("0.603", "float", 210.0, 162.0),
            (
                "Table I: Comparison of independently measured model scores.",
                "caption",
                50.0,
                185.0,
            ),
            ("2.2. Further experiments", "body", 50.0, 222.0),
        ]);
        let table = &find(&index)[0];
        let rect = table.rect.unwrap();
        assert!(rect.y_min < 130.0 && rect.y_min > 120.0);
        assert!(rect.y_max > 172.0 && rect.y_max < 185.0);
        assert!(rect.x_min > 70.0 && rect.x_max > 225.0 && rect.x_max < 245.0);
        assert!(
            table
                .spans
                .iter()
                .all(|span| span.end <= index.objects.paragraph[5].end)
        );
    }

    #[test]
    fn should_withhold_a_table_region_when_its_only_neighbor_is_one_numbered_heading() {
        let mut index = fixture(&[
            (
                "Table 1: A caption with unavailable grid geometry.",
                "caption",
                50.0,
                100.0,
            ),
            ("2.2. Further experiments", "body", 50.0, 135.0),
        ]);
        // The heading is slightly taller than the median native font, as is
        // common with bold text; that cannot manufacture a second printed row.
        for token in index.tokens.iter_mut().skip(8) {
            token.rects[0].y_max += 1.0;
        }
        assert!(find(&index)[0].rect.is_none());
    }

    #[test]
    fn should_count_one_printed_heading_when_scripts_overlap_its_base_glyphs() {
        for (top, bottom) in [(129.0, 136.0), (142.0, 149.0)] {
            let mut index = fixture(&[
                (
                    "Table 1: A caption with unavailable grid geometry.",
                    "caption",
                    50.0,
                    100.0,
                ),
                ("2.2. Further 2 experiments", "body", 50.0, 135.0),
            ]);
            let script = index
                .tokens
                .iter_mut()
                .find(|token| token.text == "2")
                .unwrap();
            script.rects[0].y_min = top;
            script.rects[0].y_max = bottom;
            assert!(
                find(&index)[0].rect.is_none(),
                "script band {top}..{bottom}"
            );
        }
    }

    #[test]
    fn should_withhold_a_disconnected_grid_when_prose_separates_it_from_the_caption() {
        let mut index = fixture(&[
            ("First", "float", 80.0, 130.0),
            ("0.553", "float", 210.0, 130.0),
            ("Second", "float", 80.0, 146.0),
            ("0.603", "float", 210.0, 146.0),
            (
                "This separate paragraph discusses the following experiment",
                "body",
                50.0,
                162.0,
            ),
            (
                "and establishes a prose boundary before its missing table.",
                "body",
                50.0,
                178.0,
            ),
            (
                "Table I: Results whose grid geometry is unavailable.",
                "caption",
                50.0,
                194.0,
            ),
        ]);
        index.objects.paragraph[4].end = index.objects.paragraph[5].end;
        index.objects.paragraph.remove(5);
        assert!(prose_barrier(
            &paragraph_tokens(&index, &index.objects.paragraph[4], 1),
            10.0
        ));
        let result = find(&index);
        assert_eq!(result.len(), 1);
        assert!(result[0].rect.is_none());
    }

    #[test]
    fn should_use_repeated_cell_rows_when_multiline_table_columns_look_like_prose() {
        let mut index = fixture(&[
            ("Method", "body", 70.0, 130.0),
            ("Independent baseline method alpha", "body", 70.0, 146.0),
            ("Independent baseline method beta", "body", 70.0, 162.0),
            ("Independent baseline method gamma", "body", 70.0, 178.0),
            ("Score", "body", 250.0, 130.0),
            ("0.55", "body", 250.0, 146.0),
            ("0.60", "body", 250.0, 162.0),
            ("0.58", "body", 250.0, 178.0),
            (
                "Table II: Detailed results for the independent comparison methods.",
                "caption",
                50.0,
                200.0,
            ),
            (
                "A neighboring column with separate native text",
                "body",
                350.0,
                178.0,
            ),
        ]);
        index.objects.paragraph[0].end = index.objects.paragraph[3].end;
        index.objects.paragraph.drain(1..4);
        assert!(prose_barrier(
            &paragraph_tokens(&index, &index.objects.paragraph[0], 1),
            10.0
        ));
        let table = &find(&index)[0];
        let rect = table.rect.unwrap();
        assert!(rect.y_min < 130.0 && rect.y_max > 188.0 && rect.y_max < 200.0);
        assert!(rect.x_min < 70.0 && rect.x_max > 265.0 && rect.x_max < 300.0);
        assert!(
            table
                .spans
                .iter()
                .any(|span| utf16_slice(&index.text, span.start, span.end).contains("gamma"))
        );
    }

    #[test]
    fn should_exclude_neighboring_column_labels_when_extending_a_table_grid() {
        let index = fixture(&[
            ("Table VI: Model scores.", "body", 50.0, 100.0),
            ("Method Score", "float", 70.0, 130.0),
            ("First 12.5", "float", 70.0, 146.0),
            ("Second 25.0", "float", 70.0, 162.0),
            ("Neighboring plot label", "float", 350.0, 150.0),
        ]);
        let result = find(&index);
        assert!(result[0].rect.unwrap().x_max < 200.0);
        assert!(
            result[0]
                .spans
                .iter()
                .all(|span| span.end <= index.objects.paragraph[3].end)
        );
    }

    #[test]
    fn should_use_only_retained_members_when_a_logical_paragraph_surrounds_another_caption() {
        let mut index = fixture(&[
            ("Upper label", "float", 100.0, 120.0),
            ("Figure 2: Neighbor.", "caption", 400.0, 140.0),
            ("Lower label", "float", 100.0, 160.0),
            ("Figure 1: Main plot.", "caption", 50.0, 220.0),
        ]);
        let first = index.objects.paragraph[0].clone();
        let last = index.objects.paragraph[2].clone();
        index.objects.paragraph[0].end = last.end;
        index.objects.paragraph[0].spans = vec![
            TextRange {
                start: first.start,
                end: first.end,
            },
            TextRange {
                start: last.start,
                end: last.end,
            },
        ];
        index.objects.paragraph.remove(2);
        let result = find(&index);
        let region = result
            .iter()
            .find(|figure| figure.label == "Figure 1")
            .unwrap()
            .rect
            .unwrap();
        assert!(region.x_max < 200.0);
    }

    #[test]
    fn should_exclude_later_page_coordinates_when_logical_members_continue_across_pages() {
        for table in [false, true] {
            let caption = if table {
                "Table II: Measurements."
            } else {
                "Figure 1: Main plot."
            };
            let caption_y = if table { 100.0 } else { 220.0 };
            let mut index = fixture(&[
                ("First 12.5", "float", 100.0, 140.0),
                ("Second 25.0", "float", 100.0, 160.0),
                (caption, "caption", 50.0, caption_y),
                ("Foreign 99.0", "float", 450.0, 150.0),
            ]);
            let first = index.objects.paragraph[0].clone();
            let last = index.objects.paragraph[3].clone();
            for token in index.tokens.iter_mut().filter(|t| t.start >= last.start) {
                token.page = 2;
            }
            let mut second_page = index.pages[0].clone();
            second_page.number = 2;
            second_page.start = last.start;
            index.pages[0].end = last.start - 2;
            index.pages.push(second_page);
            index.objects.paragraph[0].end = last.end;
            index.objects.paragraph[0].spans = vec![
                TextRange {
                    start: first.start,
                    end: first.end,
                },
                TextRange {
                    start: last.start,
                    end: last.end,
                },
            ];
            index.objects.paragraph.pop();
            let result = find(&index);
            assert_eq!(result.len(), 1);
            assert!(result[0].rect.unwrap().x_max < 200.0, "table={table}");
        }
    }

    #[test]
    fn should_withhold_a_caption_when_its_single_anchor_cannot_preserve_piece_or_page_identity() {
        for cross_page in [false, true] {
            let mut index = fixture(&[
                ("Figure 1: Start.", "caption", 50.0, 150.0),
                ("Intervening text", "float", 350.0, 160.0),
                ("Caption continuation.", "caption", 50.0, 174.0),
            ]);
            let first = index.objects.paragraph[0].clone();
            let last = index.objects.paragraph[2].clone();
            index.objects.paragraph[0].end = last.end;
            if cross_page {
                for token in index.tokens.iter_mut().filter(|t| t.start >= last.start) {
                    token.page = 2;
                }
                let mut second_page = index.pages[0].clone();
                second_page.number = 2;
                second_page.start = last.start;
                index.pages[0].end = last.start - 2;
                index.pages.push(second_page);
            } else {
                index.objects.paragraph[0].spans = vec![
                    TextRange {
                        start: first.start,
                        end: first.end,
                    },
                    TextRange {
                        start: last.start,
                        end: last.end,
                    },
                ];
            }
            index.objects.paragraph.truncate(1);
            assert!(find(&index).is_empty());
        }
    }

    #[test]
    fn should_extend_connected_labels_when_a_drawing_is_wider_than_its_caption() {
        let index = fixture(&[
            (
                "A lengthy top diagram label establishes the width",
                "float",
                50.0,
                120.0,
            ),
            ("Intermediate node", "float", 180.0, 170.0),
            ("Action classifier", "float", 260.0, 150.0),
            ("Unrelated heading", "body", 430.0, 150.0),
            ("Figure 2: Diagram.", "caption", 50.0, 220.0),
        ]);
        let figure = &find(&index)[0];
        assert!(figure.rect.unwrap().x_max > 300.0);
        assert!(figure.rect.unwrap().x_max < 400.0);
    }

    #[test]
    fn should_stop_the_grid_when_a_separated_section_heading_follows_its_last_row() {
        let index = fixture(&[
            ("Table IV: Scores.", "body", 50.0, 100.0),
            ("Method Score", "float", 70.0, 130.0),
            ("First 12.5", "float", 70.0, 146.0),
            ("Second 25.0", "float", 70.0, 162.0),
            ("B. Further results", "body", 50.0, 201.0),
        ]);
        assert!(find(&index)[0].rect.unwrap().y_max < 180.0);
    }

    #[test]
    fn should_recover_a_distant_table_column_when_multiple_cell_rows_align() {
        let index = fixture(&[
            ("Table III: Scores.", "body", 50.0, 100.0),
            ("Method", "float", 50.0, 130.0),
            ("Score", "float", 180.0, 130.0),
            ("Result", "float", 330.0, 130.0),
            ("First", "float", 50.0, 146.0),
            ("12.5", "float", 180.0, 146.0),
            ("22.5", "float", 330.0, 146.0),
            ("Second", "float", 50.0, 162.0),
            ("25.0", "float", 180.0, 162.0),
            ("54.70", "float", 330.0, 162.0),
        ]);
        let table = &find(&index)[0];
        assert!(table.rect.unwrap().x_max > 350.0);
        assert!(
            table
                .spans
                .iter()
                .any(|span| utf16_slice(&index.text, span.start, span.end).contains("54.70"))
        );
    }

    #[test]
    fn should_revisit_neighbor_labels_when_a_later_label_connects_their_vertical_band() {
        let mut index = fixture(&[
            ("Seed", "float", 50.0, 100.0),
            ("A", "float", 110.0, 120.0),
            ("B", "float", 125.0, 105.0),
            ("Figure 1: Diagram.", "caption", 50.0, 160.0),
        ]);
        let rects = [
            TextRect {
                x_min: 50.0,
                x_max: 100.0,
                y_min: 100.0,
                y_max: 110.0,
            },
            TextRect {
                x_min: 110.0,
                x_max: 120.0,
                y_min: 120.0,
                y_max: 140.0,
            },
            TextRect {
                x_min: 125.0,
                x_max: 130.0,
                y_min: 105.0,
                y_max: 130.0,
            },
        ];
        for (token, rect) in index.tokens.iter_mut().take(3).zip(rects) {
            token.rects = vec![rect];
        }
        for token in index.tokens.iter_mut().skip(3) {
            token.rects = vec![TextRect {
                x_min: 50.0,
                x_max: 100.0,
                y_min: 160.0,
                y_max: 170.0,
            }];
        }
        assert!(find(&index)[0].rect.unwrap().y_max >= 140.0);
    }

    #[test]
    fn should_preserve_enclosing_diagram_labels_when_only_raster_inserts_are_available() {
        let mut index = fixture(&[
            ("Input", "float", 80.0, 80.0),
            ("Encoder", "float", 200.0, 140.0),
            ("Output", "float", 220.0, 200.0),
            (
                "Figure 1: A labeled system with partially available raster inserts.",
                "caption",
                50.0,
                230.0,
            ),
        ]);
        for token in index.tokens.iter_mut().take(3) {
            token.rects[0].y_max = token.rects[0].y_min + 6.0;
        }
        let native = find(&index);
        let image = TextRect {
            x_min: 90.0,
            y_min: 110.0,
            x_max: 120.0,
            y_max: 170.0,
        };
        let page = super::super::graphics::PageGraphics {
            page: 1,
            status: "partial".into(),
            trace_sha256: None,
            images: vec![image],
            unsupported_images: 2,
            mask: None,
            vectors: None,
        };
        let with_image = find_with_images(&index, &[page]);
        assert_eq!(with_image[0].rect, native[0].rect);
        assert_eq!(
            serde_json::to_value(&with_image[0].spans).unwrap(),
            serde_json::to_value(&native[0].spans).unwrap()
        );
        assert!(with_image[0].rect.unwrap().x_max > 240.0);
        assert!(with_image[0].rect.unwrap().y_min < 80.0);
        assert!(with_image[0].rect.unwrap().y_max > 206.0);
    }

    #[test]
    fn should_keep_image_bounds_when_native_labels_lack_independent_diagram_enclosure() {
        for case in [
            "above_only",
            "numeric_grid",
            "unicode_numeric_grid",
            "separate_caption",
            "missing_geometry",
        ] {
            let bottom_text = match case {
                "numeric_grid" => "Output 25",
                "unicode_numeric_grid" => "٥٦",
                "missing_geometry" => "Output node",
                _ => "Output",
            };
            let bottom_y = if case == "above_only" { 90.0 } else { 200.0 };
            let (top_text, middle_text) = if case == "unicode_numeric_grid" {
                ("١٢", "٣٤")
            } else {
                ("Input", "Encoder")
            };
            let mut lines = vec![
                (top_text, "float", 80.0, 80.0),
                (middle_text, "float", 200.0, 140.0),
                (bottom_text, "float", 220.0, bottom_y),
            ];
            if case == "separate_caption" {
                lines.push((
                    "Figure 1: An independently owned preceding diagram.",
                    "caption",
                    50.0,
                    100.0,
                ));
            }
            lines.push((
                "Figure 2: A separate image with a complete observed boundary.",
                "caption",
                50.0,
                230.0,
            ));
            let mut index = fixture(&lines);
            for token in &mut index.tokens {
                if token.start < index.objects.paragraph[3].start {
                    token.rects[0].y_max = token.rects[0].y_min + 6.0;
                }
                if token.text == "node" {
                    token.rects.clear();
                }
            }
            let image = TextRect {
                x_min: 90.0,
                // Keep the image beyond the earlier caption's existing
                // four-point ownership barrier in this control case.
                y_min: if case == "separate_caption" {
                    120.0
                } else {
                    110.0
                },
                x_max: 120.0,
                y_max: 170.0,
            };
            let page = super::super::graphics::PageGraphics {
                page: 1,
                status: "partial".into(),
                trace_sha256: None,
                images: vec![image],
                unsupported_images: 2,
                mask: None,
                vectors: None,
            };
            let result = find_with_images(&index, &[page]);
            let figure = result
                .iter()
                .find(|figure| figure.label == "Figure 2")
                .unwrap();
            assert_eq!(figure.rect, Some(image), "{case}");
        }
    }

    #[test]
    fn should_union_only_owned_image_tiles_when_neighboring_columns_contain_other_floats() {
        let index = fixture(&[
            ("Figure 1: Left result.", "caption", 40.0, 250.0),
            ("Table I: Right table.", "body", 340.0, 105.0),
        ]);
        let images = super::super::graphics::PageGraphics {
            page: 1,
            status: "complete".into(),
            trace_sha256: None,
            unsupported_images: 0,
            mask: None,
            vectors: None,
            images: vec![
                TextRect {
                    x_min: 40.0,
                    x_max: 130.0,
                    y_min: 130.0,
                    y_max: 230.0,
                },
                TextRect {
                    x_min: 130.0,
                    x_max: 220.0,
                    y_min: 130.0,
                    y_max: 230.0,
                },
                TextRect {
                    x_min: 340.0,
                    x_max: 490.0,
                    y_min: 130.0,
                    y_max: 240.0,
                },
            ],
        };
        let objects = find_with_images(&index, &[images]);
        let figure = &objects[0];
        assert_eq!(
            figure.rect,
            Some(TextRect {
                x_min: 40.0,
                x_max: 220.0,
                y_min: 130.0,
                y_max: 230.0
            })
        );
    }

    #[test]
    fn should_exclude_a_separately_captioned_bitmap_table_when_a_figure_follows_in_the_same_column()
    {
        let index = fixture(&[
            ("Table I: A raster table.", "body", 50.0, 100.0),
            ("Figure 1: A separate plot.", "caption", 50.0, 300.0),
        ]);
        let table = TextRect {
            x_min: 50.0,
            x_max: 200.0,
            y_min: 130.0,
            y_max: 190.0,
        };
        let plot = TextRect {
            x_min: 50.0,
            x_max: 200.0,
            y_min: 220.0,
            y_max: 280.0,
        };
        let images = super::super::graphics::PageGraphics {
            page: 1,
            status: "complete".into(),
            trace_sha256: None,
            unsupported_images: 0,
            mask: None,
            vectors: None,
            images: vec![table, plot],
        };
        let figures = find_with_images(&index, &[images]);
        assert_eq!(figures[1].rect, Some(plot));
        assert!(figures[0].rect.is_none()); // unsupported raster-table geometry stays explicit
    }

    #[test]
    fn should_separate_table_and_image_when_a_plot_follows_the_last_grid_row() {
        let index = fixture(&[
            ("Table V: Scores.", "body", 50.0, 100.0),
            ("First 12.5", "float", 60.0, 130.0),
            ("Second 25.0", "float", 60.0, 146.0),
            ("Figure 8: Plot.", "caption", 50.0, 280.0),
        ]);
        let rect = TextRect {
            x_min: 50.0,
            x_max: 200.0,
            y_min: 175.0,
            y_max: 265.0,
        };
        let images = super::super::graphics::PageGraphics {
            page: 1,
            status: "complete".into(),
            trace_sha256: None,
            unsupported_images: 0,
            mask: None,
            vectors: None,
            images: vec![rect],
        };
        let objects = find_with_images(&index, &[images]);
        assert!(objects[0].rect.unwrap().y_max < 175.0);
        assert_eq!(objects[1].rect, Some(rect));
    }

    #[test]
    fn should_exclude_preceding_table_cells_when_a_figure_has_only_native_labels() {
        let index = fixture(&[
            ("Table V: Scores.", "body", 50.0, 100.0),
            ("First 12.5", "float", 60.0, 130.0),
            ("Second 25.0", "float", 60.0, 146.0),
            ("Axis", "float", 70.0, 200.0),
            ("0 1 2", "float", 70.0, 240.0),
            ("Figure 8: Plot.", "caption", 50.0, 280.0),
        ]);
        let original = serde_json::to_vec(&index).unwrap();
        let objects = find(&index);
        let grid = objects[0].rect.unwrap();
        let plot = objects[1].rect.unwrap();
        assert!(grid.y_max < 175.0);
        assert!(plot.y_min > 190.0 && plot.y_max < 260.0);
        assert!(objects[1].spans.iter().all(|span| {
            let text = utf16_slice(&index.text, span.start, span.end);
            !text.contains("First") && !text.contains("Second")
        }));
        assert_eq!(serde_json::to_vec(&index).unwrap(), original);
    }

    #[test]
    fn should_preserve_a_neighboring_plot_when_a_table_occupies_another_column() {
        let index = fixture(&[
            ("Table 1: Scores.", "caption", 350.0, 100.0),
            ("First 12.5", "float", 360.0, 130.0),
            ("Second 25.0", "float", 360.0, 146.0),
            ("Axis", "float", 70.0, 130.0),
            ("0 1 2", "float", 70.0, 200.0),
            ("Figure 1: Plot.", "caption", 50.0, 250.0),
        ]);
        let plot = find(&index)[1].rect.unwrap();
        assert!(plot.y_min < 135.0 && plot.y_max > 200.0);
        assert!(plot.x_max < 200.0);
    }

    #[test]
    fn should_keep_observed_labels_when_a_preceding_table_caption_has_no_grid() {
        let index = fixture(&[
            ("Table 1: Scores.", "caption", 50.0, 100.0),
            ("Legend", "float", 70.0, 140.0),
            ("Group A", "float", 70.0, 155.0),
            ("Figure 1: Plot.", "caption", 50.0, 250.0),
        ]);
        let plot = find(&index)[1].rect.unwrap();
        assert!(plot.y_min < 145.0 && plot.y_max > 155.0);
    }

    #[test]
    fn should_preserve_unavailable_geometry_when_only_a_preceding_grid_is_observed() {
        let index = fixture(&[
            ("Table 1: Scores.", "caption", 50.0, 100.0),
            ("First 12.5", "float", 60.0, 130.0),
            ("Second 25.0", "float", 60.0, 146.0),
            ("Figure 1: Unobserved vector plot.", "caption", 50.0, 280.0),
        ]);
        let objects = find(&index);
        assert!(objects[0].rect.is_some());
        assert!(objects[1].rect.is_none());
        assert!(objects[1].spans.is_empty());
    }

    // Fallback tests call the public entry points (`super::find*`), which
    // borrow the earlier caption-geometry region when the detector withholds one.

    #[test]
    fn should_use_the_caption_geometry_region_when_the_detector_withholds_one() {
        let index = fixture(&[
            ("Table 1: Scores.", "caption", 50.0, 100.0),
            ("First 12.5", "float", 60.0, 130.0),
            ("Second 25.0", "float", 60.0, 146.0),
            ("Figure 1: Unobserved vector plot.", "caption", 50.0, 280.0),
        ]);
        assert!(
            find(&index)[1].rect.is_none(),
            "the detector itself withholds"
        );
        let objects = super::find(&index);
        assert_eq!(objects[0].region_source, Some(RegionSource::Detector));
        assert_eq!(
            objects[1].region_source,
            Some(RegionSource::CaptionFallback)
        );
        let rect = objects[1].rect.expect("fallback region");
        // Bounded below the table caption above it and ending at its own caption.
        assert!(rect.y_min >= 110.0, "{rect:?}");
        assert!(rect.y_max <= 294.0, "{rect:?}");
        assert!(rect.y_max - rect.y_min >= 35.0, "{rect:?}");
    }

    #[test]
    fn should_not_resurrect_a_caption_when_the_detector_rejects_it_as_continuing_prose() {
        let mut index = fixture(&[
            (
                "The training corpus was filtered for quality and deduplicated across sources",
                "body",
                40.0,
                100.0,
            ),
            (
                "before clips were segmented into fixed windows as summarized in",
                "body",
                40.0,
                112.0,
            ),
            (
                "Table 4. Our final dataset is 6.8M videos for a total of over 30k hours.",
                "caption",
                40.0,
                124.0,
            ),
        ]);
        // One two-line prose paragraph that runs straight into the label line.
        let second = index.objects.paragraph.remove(1);
        index.objects.paragraph[0].end = second.end;
        // The earlier detector accepted any labelled "caption" paragraph.
        assert_eq!(index.objects.paragraph[1].kind, "caption");
        assert!(super::find(&index).is_empty());
    }

    #[test]
    fn should_keep_the_detector_region_when_the_detector_bounds_the_float() {
        let index = fixture(&[
            ("Table 1: Scores.", "caption", 50.0, 100.0),
            ("First 12.5", "float", 60.0, 130.0),
            ("Second 25.0", "float", 60.0, 146.0),
            ("Figure 1: Plot.", "caption", 50.0, 260.0),
        ]);
        let image = TextRect {
            x_min: 50.0,
            x_max: 200.0,
            y_min: 162.0,
            y_max: 220.0,
        };
        let graphics = super::super::graphics::PageGraphics {
            page: 1,
            status: "complete".into(),
            trace_sha256: None,
            unsupported_images: 0,
            mask: None,
            vectors: None,
            images: vec![image],
        };
        let fallback = caption_fallback(&index, &captions(&index, &[])[1]);
        assert!(fallback.is_some_and(|rect| rect != image));
        let objects = super::find_with_images(&index, &[graphics]);
        assert_eq!(objects[1].rect, Some(image));
        assert_eq!(objects[1].region_source, Some(RegionSource::Detector));
    }

    #[test]
    fn should_preserve_an_owned_image_when_it_starts_inside_the_table_padding_margin() {
        let index = fixture(&[
            ("Table 1: Scores.", "caption", 50.0, 100.0),
            ("First 12.5", "float", 60.0, 130.0),
            ("Second 25.0", "float", 60.0, 146.0),
            ("Figure 1: Plot.", "caption", 50.0, 260.0),
        ]);
        let rect = TextRect {
            x_min: 50.0,
            x_max: 200.0,
            y_min: 162.0,
            y_max: 220.0,
        };
        let graphics = super::super::graphics::PageGraphics {
            page: 1,
            status: "complete".into(),
            trace_sha256: None,
            unsupported_images: 0,
            mask: None,
            vectors: None,
            images: vec![rect],
        };
        let objects = find_with_images(&index, &[graphics]);
        assert_eq!(objects[1].rect, Some(rect));
    }

    #[test]
    fn should_keep_separate_columns_when_neighboring_diagrams_share_a_vertical_band() {
        let index = fixture(&[
            ("Left plot", "float", 70.0, 150.0),
            ("Right plot", "float", 360.0, 150.0),
            ("Figure 1: Left result.", "caption", 50.0, 200.0),
            ("Figure 2: Right result.", "caption", 340.0, 200.0),
        ]);
        let result = find(&index);
        assert_eq!(result.len(), 2);
        assert!(result[0].rect.unwrap().x_max < 200.0);
        assert!(result[1].rect.unwrap().x_min > 300.0);
    }
}
