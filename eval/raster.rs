//! A page as grey pixels, to find where ink is. Poppler's `pdftoppm` renders the page;
//! this module only reads the PGM it prints.

use std::path::Path;

use lysilogy::model::{PageNumber, Rect};

use crate::geometry::rect;
use crate::tool::{self, ToolError};

/// The resolution truth is measured at: one pixel is half a PDF point.
pub const TRUTH_DPI: u32 = 144;
/// A pixel darker than this is ink. Anti-aliased edges and pale fills count; JPEG
/// speckle near white does not.
const INK_BELOW: u8 = 235;

#[derive(Debug, thiserror::Error)]
pub enum RasterError {
    #[error(transparent)]
    Tool(#[from] ToolError),
    #[error("pdftoppm printed something other than a binary PGM: {0}")]
    Format(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gray {
    pub width: u32,
    pub height: u32,
    pixels: Vec<u8>,
}

impl Gray {
    /// Reads a binary PGM (`P5`) with 8-bit samples.
    pub fn from_pgm(bytes: &[u8]) -> Result<Self, RasterError> {
        let mut at = 0;
        let mut token = || -> Result<&[u8], RasterError> {
            loop {
                while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
                    at += 1;
                }
                if bytes.get(at) != Some(&b'#') {
                    break;
                }
                while bytes.get(at).is_some_and(|&byte| byte != b'\n') {
                    at += 1;
                }
            }
            let start = at;
            while bytes.get(at).is_some_and(|byte| !byte.is_ascii_whitespace()) {
                at += 1;
            }
            if start == at {
                Err(RasterError::Format("the header ends early"))
            } else {
                Ok(&bytes[start..at])
            }
        };
        if token()? != b"P5" {
            return Err(RasterError::Format("not a P5 file"));
        }
        let mut number = || -> Result<u32, RasterError> {
            std::str::from_utf8(token()?)
                .ok()
                .and_then(|text| text.parse().ok())
                .ok_or(RasterError::Format("a header field is not a number"))
        };
        let (width, height, max) = (number()?, number()?, number()?);
        if max != 255 {
            return Err(RasterError::Format("samples are not 8-bit"));
        }
        // One whitespace byte separates the header from the samples.
        let pixels = bytes.get(at + 1..).unwrap_or_default();
        if width == 0 || height == 0 || pixels.len() != width as usize * height as usize {
            return Err(RasterError::Format("the sample count does not match the size"));
        }
        Ok(Self { width, height, pixels: pixels.to_vec() })
    }

    #[cfg(test)]
    pub fn blank(width: u32, height: u32) -> Self {
        Self { width, height, pixels: vec![255; width as usize * height as usize] }
    }

    #[cfg(test)]
    pub fn fill(&mut self, area: Rect, value: u8) {
        for y in area.y_min as u32..area.y_max as u32 {
            for x in area.x_min as u32..area.x_max as u32 {
                self.pixels[(y * self.width + x) as usize] = value;
            }
        }
    }

    /// The smallest rectangle holding all ink inside `within`, in pixels with exclusive
    /// far edges; `None` when that part of the page is blank.
    #[must_use]
    pub fn ink(&self, within: Rect) -> Option<Rect> {
        let clamp = |value: f32, limit: u32| value.max(0.0).min(limit as f32) as u32;
        let (x0, x1) = (clamp(within.x_min.floor(), self.width), clamp(within.x_max.ceil(), self.width));
        let (y0, y1) = (clamp(within.y_min.floor(), self.height), clamp(within.y_max.ceil(), self.height));
        let mut found: Option<(u32, u32, u32, u32)> = None;
        for y in y0..y1 {
            let row = &self.pixels[(y * self.width + x0) as usize..(y * self.width + x1) as usize];
            let Some(first) = row.iter().position(|&pixel| pixel < INK_BELOW) else { continue };
            let last = row.iter().rposition(|&pixel| pixel < INK_BELOW).unwrap_or(first);
            let (left, right) = (x0 + first as u32, x0 + last as u32 + 1);
            found = Some(match found {
                None => (left, y, right, y + 1),
                Some((min_x, min_y, max_x, _)) => (min_x.min(left), min_y, max_x.max(right), y + 1),
            });
        }
        found.map(|(min_x, min_y, max_x, max_y)| rect(min_x as f32, min_y as f32, max_x as f32, max_y as f32))
    }
}

impl Gray {
    /// `r` (in pixels) with each edge moved out a pixel at a time while the line of
    /// pixels just past it holds ink, by at most `reach` pixels an edge: a box that
    /// nicks a figure's ink grows to the white space around it.
    #[must_use]
    pub fn snap_out(&self, r: Rect, reach: f32) -> Rect {
        let mut at = r;
        loop {
            let before = at;
            if at.y_min > r.y_min - reach
                && self.ink(rect(at.x_min, at.y_min - 1.0, at.x_max, at.y_min)).is_some()
            {
                at.y_min -= 1.0;
            }
            if at.y_max < r.y_max + reach
                && self.ink(rect(at.x_min, at.y_max, at.x_max, at.y_max + 1.0)).is_some()
            {
                at.y_max += 1.0;
            }
            if at.x_min > r.x_min - reach
                && self.ink(rect(at.x_min - 1.0, at.y_min, at.x_min, at.y_max)).is_some()
            {
                at.x_min -= 1.0;
            }
            if at.x_max < r.x_max + reach
                && self.ink(rect(at.x_max, at.y_min, at.x_max + 1.0, at.y_max)).is_some()
            {
                at.x_max += 1.0;
            }
            if at == before {
                return at;
            }
        }
    }
}

/// Reads an image file in grey, through `ImageMagick`.
pub fn read(path: &Path) -> Result<Gray, RasterError> {
    let output = std::process::Command::new("magick")
        .arg(path)
        .args(["-colorspace", "Gray", "-depth", "8", "pgm:-"])
        .output()
        .map_err(|source| ToolError::Spawn { program: "magick", source })?;
    Gray::from_pgm(&output.stdout)
}

/// Renders one page of `pdf` in grey at `dpi`.
pub async fn render(pdf: &Path, page: PageNumber, dpi: u32) -> Result<Gray, RasterError> {
    let page = page.get().to_string();
    let mut command = tokio::process::Command::new("pdftoppm");
    command.args(["-gray", "-r", &dpi.to_string(), "-f", &page, "-l", &page]).arg(pdf);
    Gray::from_pgm(&tool::output("pdftoppm", &mut command, tool::SHORT).await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_read_size_and_samples_when_the_header_has_a_comment() {
        let mut bytes = b"P5\n# made by a test\n3 2\n255\n".to_vec();
        bytes.extend([255, 0, 255, 255, 255, 255]);
        let gray = Gray::from_pgm(&bytes).unwrap();
        assert_eq!((gray.width, gray.height), (3, 2));
        assert_eq!(gray.ink(rect(0.0, 0.0, 3.0, 2.0)), Some(rect(1.0, 0.0, 2.0, 1.0)));
    }

    #[test]
    fn should_refuse_a_pgm_when_it_is_truncated_ascii_or_sixteen_bit() {
        for bad in [&b"P5\n3 2\n255\n\0\0"[..], b"P2\n1 1\n255\n0", b"P5\n1 1\n65535\n\0\0", b"P5\n1", b""] {
            assert!(Gray::from_pgm(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn should_bound_only_the_ink_inside_the_asked_area() {
        let mut page = Gray::blank(100, 100);
        page.fill(rect(10.0, 10.0, 20.0, 20.0), 0);
        page.fill(rect(60.0, 60.0, 90.0, 70.0), 100);
        assert_eq!(page.ink(rect(0.0, 0.0, 100.0, 100.0)), Some(rect(10.0, 10.0, 90.0, 70.0)));
        assert_eq!(page.ink(rect(50.0, 50.0, 100.0, 100.0)), Some(rect(60.0, 60.0, 90.0, 70.0)));
        assert_eq!(page.ink(rect(15.0, 0.0, 70.0, 65.0)), Some(rect(15.0, 10.0, 70.0, 65.0)));
        assert_eq!(page.ink(rect(30.0, 30.0, 50.0, 50.0)), None);
    }

    #[test]
    fn should_grow_a_box_to_the_white_around_the_ink_it_nicks_when_snapping() {
        let mut page = Gray::blank(100, 100);
        page.fill(rect(20.0, 20.0, 60.0, 50.0), 0);
        page.fill(rect(20.0, 56.0, 60.0, 60.0), 0);
        assert_eq!(page.snap_out(rect(22.0, 23.0, 58.0, 50.0), 10.0), rect(20.0, 20.0, 60.0, 50.0));
        assert_eq!(
            page.snap_out(rect(20.0, 20.0, 60.0, 50.0), 10.0),
            rect(20.0, 20.0, 60.0, 50.0),
            "already in white"
        );
        assert_eq!(
            page.snap_out(rect(30.0, 30.0, 40.0, 40.0), 4.0),
            rect(26.0, 26.0, 44.0, 44.0),
            "stops at its reach"
        );
    }

    #[test]
    fn should_ignore_near_white_pixels_and_areas_off_the_page() {
        let mut page = Gray::blank(10, 10);
        page.fill(rect(2.0, 2.0, 4.0, 4.0), 240);
        assert_eq!(page.ink(rect(0.0, 0.0, 10.0, 10.0)), None);
        assert_eq!(page.ink(rect(-50.0, -50.0, -1.0, -1.0)), None);
        assert_eq!(page.ink(rect(20.0, 20.0, 30.0, 30.0)), None);
        page.fill(rect(9.0, 9.0, 10.0, 10.0), 0);
        assert_eq!(page.ink(rect(5.0, 5.0, 500.0, 500.0)), Some(rect(9.0, 9.0, 10.0, 10.0)));
    }
}
