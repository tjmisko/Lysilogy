//! The position records `truth.tex` writes during a compile, grouped into floats.
//!
//! Positions here are in PDF points measured from the page's lower left corner, as
//! pdfTeX saves them; `truth` turns them into top-left rectangles once it knows the
//! page's height.

use lysilogy::model::PageNumber;

/// TeX scaled points in one PDF point: 65,536 sp to a TeX point, 72.27 of those to
/// an inch, 72 PDF points to an inch.
const SP_PER_BP: f32 = 65_536.0 * 72.27 / 72.0;
/// TeX points in one PDF point.
const PT_PER_BP: f32 = 72.27 / 72.0;

/// What a float holds, from LaTeX's name for its type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Figure,
    Table,
    /// An algorithm, listing or any other float type a package defines.
    Other,
}

impl Kind {
    fn of(captype: &str) -> Self {
        match captype {
            "figure" => Self::Figure,
            "table" => Self::Table,
            _ => Self::Other,
        }
    }
}

/// A band of a page: its left edge, width, and top and bottom heights above the page's
/// lower edge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Band {
    pub left: f32,
    pub width: f32,
    pub top: f32,
    pub bottom: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CaptionMarks {
    pub kind: Kind,
    /// The float's printed number, such as `3` or `A.2`.
    pub number: String,
    pub band: Band,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FloatMarks {
    pub kind: Kind,
    pub page: PageNumber,
    pub band: Band,
    pub captions: Vec<CaptionMarks>,
}

/// Everything one compile recorded.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Marks {
    pub floats: Vec<FloatMarks>,
    /// Captions set outside any float (`\captionof`, wrapped figures), by page.
    pub stray_captions: Vec<PageNumber>,
    /// Floats whose records do not pair up: a start with no end, an end on another
    /// page, or a caption that never closes.
    pub broken: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("line {line} of the position records is malformed: {text:?}")]
pub struct MalformedMark {
    pub line: usize,
    pub text: String,
}

#[derive(Debug, Clone, Copy)]
struct Position {
    x: f32,
    y: f32,
    page: PageNumber,
}

/// The last three fields of a record, and the fields before them.
fn split(line: &str) -> Option<(Vec<&str>, Position)> {
    let mut fields: Vec<&str> = line.split('|').collect();
    if fields.len() < 4 {
        return None;
    }
    let page = PageNumber::new(fields.pop()?.trim().parse().ok()?)?;
    let y: f32 = fields.pop()?.trim().parse().ok()?;
    let x: f32 = fields.pop()?.trim().parse().ok()?;
    Some((fields, Position { x: x / SP_PER_BP, y: y / SP_PER_BP, page }))
}

/// A TeX length such as `229.5pt`, in PDF points.
fn length(text: &str) -> Option<f32> {
    let points: f32 = text.trim().strip_suffix("pt")?.parse().ok()?;
    (points.is_finite() && points > 0.0).then_some(points / PT_PER_BP)
}

struct OpenFloat {
    kind: Kind,
    start: Position,
    captions: Vec<CaptionMarks>,
}

struct OpenCaption {
    kind: Kind,
    number: String,
    width: f32,
    start: Position,
}

/// Groups the records of a `.lytruth` file. A record that does not parse is an error; records
/// that parse but do not pair up are counted in `broken` and left out.
pub fn parse(text: &str) -> Result<Marks, MalformedMark> {
    let mut marks = Marks::default();
    let mut float: Option<OpenFloat> = None;
    let mut caption: Option<OpenCaption> = None;
    for (at, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let malformed = || MalformedMark { line: at + 1, text: line.chars().take(120).collect() };
        let (fields, position) = split(line).ok_or_else(malformed)?;
        match fields.as_slice() {
            ["fs", captype, _width] => {
                if float
                    .replace(OpenFloat { kind: Kind::of(captype), start: position, captions: Vec::new() })
                    .is_some()
                {
                    marks.broken += 1;
                }
                caption = None;
            }
            // The number may hold the separator, so it is every field between the type and the width.
            ["cs", captype, number @ .., width] => {
                let width = length(width).ok_or_else(malformed)?;
                let open =
                    OpenCaption { kind: Kind::of(captype), number: number.join("|"), width, start: position };
                if caption.replace(open).is_some() {
                    marks.broken += 1;
                }
            }
            ["ce", _captype] => {
                let Some(open) = caption.take() else {
                    marks.broken += 1;
                    continue;
                };
                if open.start.page != position.page {
                    marks.broken += 1;
                    continue;
                }
                let band =
                    Band { left: open.start.x, width: open.width, top: open.start.y, bottom: position.y };
                let done = CaptionMarks { kind: open.kind, number: open.number.trim().to_owned(), band };
                match float.as_mut() {
                    Some(float) => float.captions.push(done),
                    None => marks.stray_captions.push(position.page),
                }
            }
            ["fe", _captype, width] => {
                let width = length(width).ok_or_else(malformed)?;
                let Some(open) = float.take() else {
                    marks.broken += 1;
                    continue;
                };
                if open.start.page != position.page || caption.take().is_some() {
                    marks.broken += 1;
                    continue;
                }
                marks.floats.push(FloatMarks {
                    kind: open.kind,
                    page: position.page,
                    band: Band { left: open.start.x, width, top: open.start.y, bottom: position.y },
                    captions: open.captions,
                });
            }
            _ => return Err(malformed()),
        }
    }
    marks.broken += u32::from(float.is_some()) + u32::from(caption.is_some());
    Ok(marks)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE_FIGURE: &str = "fs|figure|229.5pt|4736286|35902800|1\n\
        cs|figure|1|229.5pt|4736286|30308761|1\n\
        ce|figure|4736286|28080537|1\n\
        fe|figure|229.5pt|4736286|28080537|1\n";

    #[test]
    fn should_group_a_float_with_its_caption_when_records_pair_up() {
        let marks = parse(ONE_FIGURE).unwrap();
        assert_eq!((marks.broken, marks.stray_captions.len(), marks.floats.len()), (0, 0, 1));
        let float = &marks.floats[0];
        assert_eq!((float.kind, float.page.get(), float.captions.len()), (Kind::Figure, 1, 1));
        // 4736286 sp is 72.27 TeX points, which is 72 PDF points: one inch.
        assert!((float.band.left - 72.0).abs() < 0.01, "{:?}", float.band);
        assert!((float.band.width - 229.5 * 72.0 / 72.27).abs() < 0.01);
        assert!(float.band.top > float.band.bottom);
        assert_eq!(float.captions[0].number, "1");
        assert!((float.captions[0].band.bottom - float.band.bottom).abs() < 0.01);
    }

    #[test]
    fn should_take_the_width_from_the_end_record_when_a_float_spans_both_columns() {
        let wide = ONE_FIGURE.replace("fe|figure|229.5pt", "fe|figure|469.0pt");
        let marks = parse(&wide).unwrap();
        assert!((marks.floats[0].band.width - 469.0 * 72.0 / 72.27).abs() < 0.01);
    }

    #[test]
    fn should_count_a_caption_as_stray_when_no_float_is_open() {
        let marks = parse("cs|figure|2|200.0pt|100|200|3\nce|figure|100|100|3\n").unwrap();
        assert_eq!(marks.stray_captions.iter().map(|page| page.get()).collect::<Vec<_>>(), [3]);
        assert!(marks.floats.is_empty());
    }

    #[test]
    fn should_count_broken_records_when_a_float_never_ends_or_ends_on_another_page() {
        assert_eq!(parse("fs|figure|229.5pt|1|2|1\n").unwrap().broken, 1);
        let split = "fs|table|229.5pt|1|2|1\nfe|table|229.5pt|1|2|2\n";
        let marks = parse(split).unwrap();
        assert_eq!((marks.broken, marks.floats.len()), (1, 0));
        assert_eq!(parse("fe|table|229.5pt|1|2|2\n").unwrap().broken, 1);
        assert_eq!(parse("ce|table|1|2|2\n").unwrap().broken, 1);
    }

    #[test]
    fn should_keep_other_float_types_and_numbers_that_hold_the_separator() {
        let text = "fs|algorithm|229.5pt|1|900|1\ncs|algorithm|A|1|229.5pt|1|800|1\n\
                    ce|algorithm|1|700|1\nfe|algorithm|229.5pt|1|700|1\n";
        let marks = parse(text).unwrap();
        assert_eq!(marks.floats[0].kind, Kind::Other);
        assert_eq!(marks.floats[0].captions[0].number, "A|1");
    }

    #[test]
    fn should_refuse_a_record_when_a_field_is_missing_or_not_a_number() {
        for bad in [
            "fs|figure|229.5pt|12|x|1",
            "fs|figure",
            "zz|figure|1|2|3",
            "fe|figure|wide|1|2|1",
            "fs|figure|1pt|1|2|0",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert_eq!(parse("\n\n").unwrap(), Marks::default());
    }
}
