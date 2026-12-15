//! Text and word positions from a PDF, through Poppler's `pdfinfo` and
//! `pdftotext -bbox-layout`.
//!
//! Ported and trimmed from lysilogy-legacy `src/layout.rs` and `src/source_index.rs`
//! (commit 05c0756): the bbox parser, rectangle repair and ligature folding. Paragraph,
//! figure and OCR handling are left behind; later stages anchor passages on words.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

use crate::model::{PageNumber, Rect};
use crate::store::{PageText, PdfInfo};

/// The version of this module's output. Raising it makes ingest extract every copy again.
pub const EXTRACTOR_VERSION: u32 = 1;

/// The longest a Poppler command may run on one file.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug, thiserror::Error)]
pub enum ExtractError {
    #[error("could not run {program}: {source}")]
    Spawn { program: &'static str, source: std::io::Error },
    #[error("{program} failed ({status}): {stderr}")]
    Failed { program: &'static str, status: String, stderr: String },
    #[error("{program} took longer than {} seconds", COMMAND_TIMEOUT.as_secs())]
    TimedOut { program: &'static str },
    #[error("pdftotext printed a malformed layout: {0}")]
    Layout(&'static str),
}

/// Reads a PDF's info dictionary and every page's words with their rectangles.
pub async fn extract(path: &Path) -> Result<(PdfInfo, Vec<PageText>), ExtractError> {
    let info = run("pdfinfo", Command::new("pdfinfo").args(["-enc", "UTF-8"]).arg(path)).await?;
    let layout = run(
        "pdftotext",
        Command::new("pdftotext").args(["-bbox-layout", "-enc", "UTF-8"]).arg(path).arg("-"),
    )
    .await?;
    let pages = parse_layout(&String::from_utf8_lossy(&layout))?;
    Ok((parse_info(&String::from_utf8_lossy(&info)), pages))
}

async fn run(program: &'static str, command: &mut Command) -> Result<Vec<u8>, ExtractError> {
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|source| ExtractError::Spawn { program, source })?;
    let output = tokio::time::timeout(COMMAND_TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| ExtractError::TimedOut { program })?
        .map_err(|source| ExtractError::Spawn { program, source })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(ExtractError::Failed {
            program,
            status: output.status.to_string(),
            stderr: stderr.trim().chars().take(500).collect(),
        });
    }
    Ok(output.stdout)
}

/// Parses `pdfinfo` output: `Key: value` lines.
fn parse_info(text: &str) -> PdfInfo {
    let field = |key: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(key)?.strip_prefix(':'))
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let subject = [field("Subject"), field("Keywords")].into_iter().flatten().collect::<Vec<_>>().join("; ");
    PdfInfo {
        page_count: field("Pages").and_then(|pages| pages.parse().ok()).unwrap_or(0),
        title: field("Title"),
        author: field("Author"),
        subject: Some(subject).filter(|subject| !subject.is_empty()),
    }
}

/// Parses `pdftotext -bbox-layout` XHTML into pages of words in reading order.
fn parse_layout(xml: &str) -> Result<Vec<PageText>, ExtractError> {
    let mut pages = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<page ") {
        let page = &rest[start..];
        let tag_end = page.find('>').ok_or(ExtractError::Layout("unterminated page tag"))?;
        let close = page.find("</page>").ok_or(ExtractError::Layout("unterminated page element"))?;
        if close < tag_end {
            return Err(ExtractError::Layout("unterminated page tag"));
        }
        let tag = &page[..tag_end];
        let (width, height) = (attribute(tag, "width"), attribute(tag, "height"));
        let (Some(width), Some(height)) = (width, height) else {
            return Err(ExtractError::Layout("page without a size"));
        };
        let number = PageNumber::from_index(pages.len() as u32);
        pages.push(parse_page(number, width, height, &page[tag_end + 1..close]));
        rest = &page[close + "</page>".len()..];
    }
    Ok(pages)
}

fn parse_page(number: PageNumber, width: f32, height: f32, body: &str) -> PageText {
    let mut text = String::new();
    let mut boxes = Vec::new();
    let mut separator: Option<&str> = None;
    // The last piece Poppler gave, which may be only part of the last word.
    let mut last_piece: Option<Rect> = None;
    for element in body.split('<').skip(1) {
        if element.starts_with("block") && !text.is_empty() {
            separator = Some("\n\n");
        } else if element.starts_with("line") && !text.is_empty() {
            separator = separator.or(Some("\n"));
        } else if let Some(word) = element.strip_prefix("word ") {
            let Some((tag, content)) = word.split_once('>') else { continue };
            let word = normalize_word(&decode_entities(content));
            if word.is_empty() {
                continue;
            }
            let rect = word_rect(tag, width, height);
            let piece_before = last_piece.replace(rect).filter(|_| separator.is_none());
            if let Some(piece_before) = piece_before
                && let Some(last) = boxes.last_mut()
                && continues_word(&text, piece_before, &word, rect)
            {
                text.push_str(&word);
                *last = union(*last, rect);
                continue;
            }
            if !text.is_empty() {
                text.push_str(separator.unwrap_or(" "));
            }
            separator = None;
            text.push_str(&word);
            boxes.push(rect);
        }
    }
    PageText { number, width, height, text, boxes }
}

/// Whether `next` is the rest of the word before it on the same line. Poppler splits a
/// word where the font size changes, as in small capitals (`V ISION`, `T rilemmas`): the
/// pieces touch, share a baseline and differ in height. Pieces of one size are separate
/// words even when they touch. A raised or lowered piece, such as a footnote mark, and a
/// piece starting with a digit stay separate words.
fn continues_word(text: &str, previous: Rect, next: &str, rect: Rect) -> bool {
    let height = previous.height().max(rect.height());
    let gap = rect.x_min - previous.x_max;
    text.ends_with(char::is_alphabetic)
        && next.starts_with(char::is_alphabetic)
        && (previous.height() - rect.height()).abs() >= 0.08 * height
        && gap >= -0.5
        && gap <= 0.15 * height
        && (previous.y_max - rect.y_max).abs() <= 0.12 * height
}

fn union(left: Rect, right: Rect) -> Rect {
    Rect {
        x_min: left.x_min.min(right.x_min),
        y_min: left.y_min.min(right.y_min),
        x_max: left.x_max.max(right.x_max),
        y_max: left.y_max.max(right.y_max),
    }
}

/// The number in `name="…"`, where `name` starts the tag or follows whitespace.
fn attribute(tag: &str, name: &str) -> Option<f32> {
    let pattern = format!("{name}=\"");
    let at = tag
        .match_indices(&pattern)
        .map(|(at, _)| at)
        .find(|&at| tag[..at].chars().next_back().is_none_or(char::is_whitespace))?;
    let start = at + pattern.len();
    let end = start + tag[start..].find('"')?;
    tag[start..end].parse().ok().filter(|value: &f32| value.is_finite())
}

/// A word's rectangle, repaired: reversed edges are swapped and the rectangle is
/// clipped to the page, since a viewer cannot show glyphs painted outside it.
fn word_rect(tag: &str, width: f32, height: f32) -> Rect {
    let coordinate = |name| attribute(tag, name).unwrap_or(0.0);
    let (x0, x1) = (coordinate("xMin"), coordinate("xMax"));
    let (y0, y1) = (coordinate("yMin"), coordinate("yMax"));
    let (width, height) = (width.max(0.0), height.max(0.0));
    Rect {
        x_min: x0.min(x1).clamp(0.0, width),
        y_min: y0.min(y1).clamp(0.0, height),
        x_max: x0.max(x1).clamp(0.0, width),
        y_max: y0.max(y1).clamp(0.0, height),
    }
}

fn decode_entities(text: &str) -> String {
    let mut decoded = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        decoded.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        let entity = after.find(';').map(|end| (&after[..end], &after[end + 1..]));
        let character = entity.and_then(|(name, _)| match name {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => {
                let code = match name.strip_prefix("#x").or_else(|| name.strip_prefix("#X")) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok(),
                    None => name.strip_prefix('#').and_then(|digits| digits.parse().ok()),
                };
                code.and_then(char::from_u32)
            }
        });
        if let (Some(character), Some((_, after_entity))) = (character, entity) {
            decoded.push(character);
            rest = after_entity;
        } else {
            decoded.push('&');
            rest = after;
        }
    }
    decoded.push_str(rest);
    decoded
}

/// Folds ligatures and drops characters that would split or hide a word: whitespace,
/// controls, soft hyphens and zero-width characters.
fn normalize_word(word: &str) -> String {
    let mut normal = String::with_capacity(word.len());
    for character in word.chars() {
        match character {
            'ﬀ' => normal.push_str("ff"),
            'ﬁ' => normal.push_str("fi"),
            'ﬂ' => normal.push_str("fl"),
            'ﬃ' => normal.push_str("ffi"),
            'ﬄ' => normal.push_str("ffl"),
            'ﬅ' | 'ﬆ' => normal.push_str("st"),
            '\u{00ad}' | '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{feff}' => {}
            character if character.is_whitespace() || character.is_control() => {}
            character => normal.push(character),
        }
    }
    normal
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAYOUT: &str = r#"<doc>
  <page width="612.000000" height="792.000000">
    <flow>
      <block xMin="149.6" yMin="101.1" xMax="462.4" yMax="116.6">
        <line xMin="149.6" yMin="101.1" xMax="462.4" yMax="116.6">
          <word xMin="149.6" yMin="101.1" xMax="203.1" yMax="116.6">Scaling</word>
          <word xMin="207.4" yMin="101.1" xMax="246.6" yMax="116.6">Laws</word>
        </line>
        <line xMin="149.6" yMin="120.0" xMax="462.4" yMax="130.0">
          <word xMin="149.6" yMin="120.0" xMax="203.1" yMax="130.0">e&#xFB03;cient</word>
          <word xMin="210.0" yMin="120.0" xMax="220.0" yMax="130.0">&amp;</word>
        </line>
      </block>
      <block xMin="0" yMin="0" xMax="1" yMax="1">
        <line xMin="0" yMin="0" xMax="1" yMax="1">
          <word xMin="700" yMin="20" xMax="650" yMax="10">off&#xAD;page</word>
          <word xMin="1" yMin="1" xMax="2" yMax="2">&#x200B;</word>
        </line>
      </block>
    </flow>
  </page>
  <page width="612.000000" height="792.000000">
  </page>
</doc>"#;

    #[test]
    fn should_join_words_lines_and_blocks_with_distinct_separators_when_parsing_a_layout() {
        let pages = parse_layout(LAYOUT).unwrap();
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].text, "Scaling Laws\nefficient &\n\noffpage");
        assert_eq!(pages[0].number, PageNumber::FIRST);
        assert_eq!(pages[1].text, "");
        assert!(pages[1].boxes.is_empty());
    }

    #[test]
    fn should_keep_one_box_per_whitespace_token_when_words_hold_entities_or_invisible_characters() {
        let pages = parse_layout(LAYOUT).unwrap();
        let page = &pages[0];
        assert_eq!(page.text.split_whitespace().count(), page.boxes.len());
        let words: Vec<_> = page.words().map(|(word, _)| word).collect();
        assert_eq!(words, ["Scaling", "Laws", "efficient", "&", "offpage"]);
    }

    #[test]
    fn should_swap_and_clip_a_box_when_its_edges_are_reversed_or_off_the_page() {
        let pages = parse_layout(LAYOUT).unwrap();
        let off_page = pages[0].boxes[4];
        assert_eq!(off_page, Rect { x_min: 612.0, y_min: 10.0, x_max: 612.0, y_max: 20.0 });
    }

    #[test]
    fn should_join_small_capital_pieces_but_not_footnote_marks_when_they_touch_on_a_line() {
        let word = |x0: f32, y0: f32, x1: f32, y1: f32, text: &str| {
            format!(r#"<word xMin="{x0}" yMin="{y0}" xMax="{x1}" yMax="{y1}">{text}</word>"#)
        };
        let line = [
            word(100.0, 100.0, 108.0, 112.0, "V"),
            word(108.2, 102.0, 140.0, 112.2, "ISION"),
            word(140.1, 100.0, 148.0, 112.0, "G"),
            word(143.5, 102.0, 180.0, 112.2, "T"),
            word(180.0, 100.0, 182.0, 106.0, "1"),
            word(182.0, 100.0, 184.0, 106.0, "a"),
            word(190.0, 100.0, 220.0, 112.0, "Darcet"),
            word(220.0, 100.0, 240.0, 112.0, "from"),
            word(240.1, 98.0, 244.0, 104.0, "b"),
        ]
        .concat();
        let layout = format!(
            r#"<page width="612" height="792"><line>{line}</line><line>{}</line></page>"#,
            word(220.0, 120.0, 230.0, 132.0, "x")
        );
        let page = &parse_layout(&layout).unwrap()[0];
        assert_eq!(page.text, "VISIONG T 1 a Darcet from b\nx");
        assert_eq!(page.boxes.len(), 8);
        assert_eq!(page.boxes[0], Rect { x_min: 100.0, y_min: 100.0, x_max: 148.0, y_max: 112.2 });
    }

    #[test]
    fn should_refuse_a_layout_when_a_page_is_unterminated_or_has_no_size() {
        assert!(parse_layout("<page width=\"1\" height=\"1\">").is_err());
        assert!(parse_layout("<page width=\"1\"></page>").is_err());
        assert!(parse_layout("<page width=\"x\" height=\"1\"></page>").is_err());
        assert!(parse_layout("no pages at all").unwrap().is_empty());
    }

    #[test]
    fn should_keep_unknown_or_unterminated_entities_as_text_when_decoding() {
        assert_eq!(decode_entities("a &bogus; b &amp; c &#65;&#x42; &"), "a &bogus; b & c AB &");
        assert_eq!(decode_entities("&#xD800;"), "&#xD800;");
        assert_eq!(decode_entities("&#99999999999;"), "&#99999999999;");
    }

    #[test]
    fn should_read_title_pages_and_joined_subject_when_parsing_pdfinfo() {
        let info = parse_info(
            "Title:           Scaling Laws: A Study\nSubject:         ML\nKeywords:        scaling; laws\n\
             Author:          \nPages:           30\nPage size:       612 x 792 pts\n",
        );
        assert_eq!(info.title.as_deref(), Some("Scaling Laws: A Study"));
        assert_eq!(info.author, None);
        assert_eq!(info.subject.as_deref(), Some("ML; scaling; laws"));
        assert_eq!(info.page_count, 30);
        assert_eq!(parse_info(""), PdfInfo::default());
    }
}
