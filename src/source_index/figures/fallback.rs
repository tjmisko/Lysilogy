//! Main's pre-port caption-geometry region, used only as a fallback.
//!
//! The ported detector withholds a region it cannot bound with confidence. Until
//! the background graphics step supplies one, the reader keeps the region main's
//! earlier detector drew, marked `RegionSource::CaptionFallback` so later
//! evidence can replace it. This never proposes captions, only regions.

use super::{ReadingIndex, ReadingToken, TextRect, tokens, union};

pub(super) fn legacy_region(
    index: &ReadingIndex,
    page: u32,
    caption_start: usize,
    caption: TextRect,
    table: bool,
) -> Option<TextRect> {
    let dimensions = index
        .pages
        .iter()
        .find(|candidate| candidate.number == page)?;
    let mut fonts = index
        .tokens
        .iter()
        .filter(|t| t.page == page)
        .flat_map(|t| t.rects.iter().map(|r| r.y_max - r.y_min))
        .filter(|h| *h > 0.0)
        .collect::<Vec<_>>();
    fonts.sort_by(f32::total_cmp);
    let body_font = fonts.get(fonts.len() / 2).copied().unwrap_or(10.0);
    if table && let Some(below) = table_below(index, page, caption, body_font) {
        return Some(below);
    }
    let mut top = dimensions.height * 0.05;
    for paragraph in &index.objects.paragraph {
        if paragraph.start == caption_start
            || !matches!(paragraph.kind.as_str(), "body" | "caption")
        {
            continue;
        }
        let text = super::super::paragraphs::pieces(paragraph)
            .iter()
            .flat_map(|span| tokens(index, span.start, span.end))
            .filter(|token| token.page == page)
            .collect::<Vec<_>>();
        if text.is_empty() {
            continue;
        }
        if paragraph.kind == "body" && !prose_barrier(&text, body_font) {
            continue;
        }
        let rect = union(text.iter().flat_map(|token| token.rects.iter().copied()));
        let overlap = rect.x_max.min(caption.x_max) - rect.x_min.max(caption.x_min);
        if rect.y_max < caption.y_min && overlap > (caption.x_max - caption.x_min) * 0.35 {
            top = top.max(rect.y_max + 4.0);
        }
    }
    let height = caption.y_min - top;
    if height < 35.0 || height > dimensions.height * 0.70 {
        return None;
    }
    let mut bounds = TextRect {
        x_min: (caption.x_min - 8.0).max(0.0),
        y_min: top,
        x_max: (caption.x_max + 8.0).min(dimensions.width),
        y_max: (caption.y_max + 4.0).min(dimensions.height),
    };
    // Captions are often much narrower than the table rows/chart labels above
    // them. Include the associated float, while keeping adjacent captions apart.
    let captions = index
        .objects
        .paragraph
        .iter()
        .filter(|p| p.kind == "caption")
        .filter_map(|p| {
            let text = tokens(index, p.start, p.end);
            (text.first()?.page == page).then(|| {
                (
                    p.start,
                    union(text.iter().flat_map(|t| t.rects.iter().copied())),
                )
            })
        })
        .collect::<Vec<_>>();
    for paragraph in index
        .objects
        .paragraph
        .iter()
        .filter(|p| matches!(p.kind.as_str(), "float" | "body" | "list"))
    {
        let text = tokens(index, paragraph.start, paragraph.end);
        if text.first().is_none_or(|t| t.page != page) || prose_barrier(&text, body_font) {
            continue;
        }
        let rect = union(text.iter().flat_map(|t| t.rects.iter().copied()));
        if rect.y_min < top || rect.y_max > caption.y_min {
            continue;
        }
        let nearest = captions
            .iter()
            .filter(|(_, c)| c.y_min >= rect.y_max)
            .min_by(|(_, a), (_, b)| {
                let distance = |c: &TextRect| {
                    let dx = (c.x_min - rect.x_max).max(rect.x_min - c.x_max).max(0.0);
                    4.0f32.mul_add((c.y_min - rect.y_max).powi(2), dx * dx)
                };
                distance(a).total_cmp(&distance(b))
            });
        if nearest.is_some_and(|(start, _)| *start == caption_start) {
            bounds = union([bounds, rect].into_iter());
        }
    }
    Some(bounds)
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

// Tables commonly put their captions above the grid, unlike figure captions.
fn table_below(index: &ReadingIndex, page: u32, caption: TextRect, font: f32) -> Option<TextRect> {
    let mut candidates = index
        .objects
        .paragraph
        .iter()
        .filter_map(|p| {
            let text = tokens(index, p.start, p.end);
            if text.first()?.page != page {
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
    let mut bounds = caption;
    let mut numeric = false;
    for (paragraph, text, rect) in candidates {
        if rect.y_min - bounds.y_max > font * 5.0
            || paragraph.kind == "caption"
            || prose_barrier(&text, font)
        {
            break;
        }
        let content = text
            .iter()
            .map(|t| t.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        if content.len() > 100 && !matches!(paragraph.kind.as_str(), "float" | "list") {
            break;
        }
        numeric |= content.chars().filter(char::is_ascii_digit).count() >= 2;
        bounds = union([bounds, rect].into_iter());
    }
    if !numeric || bounds.y_max - caption.y_max <= font {
        return None;
    }
    // The caption may end before the last column. Extend across the established
    // grid's rows, without absorbing a neighboring prose paragraph.
    for paragraph in &index.objects.paragraph {
        if paragraph.kind == "caption" {
            continue;
        }
        let text = tokens(index, paragraph.start, paragraph.end);
        if text.first().is_none_or(|t| t.page != page) || prose_barrier(&text, font) {
            continue;
        }
        let rect = union(text.iter().flat_map(|t| t.rects.iter().copied()));
        let cell_band = caption.y_max..=bounds.y_max;
        if cell_band.contains(&rect.y_min) && cell_band.contains(&rect.y_max) {
            bounds = union([bounds, rect].into_iter());
        }
    }
    Some(bounds)
}
