//! The page images a model is sent, in two conditions: `clean`, straight from the PDF,
//! and `scan`, degraded to look like a photocopy fed through a scanner. Each image is
//! made at the size the model will see it, so positions in a reply need no rescaling
//! guesswork, and the scan's tilt is known, so truth boxes can be turned with it.
//!
//! A text layer plays no part here: the model gets pixels either way, so a PDF
//! stripped of its text is the same input as the clean condition.

use std::path::{Path, PathBuf};

use lysilogy::model::{PageNumber, Rect};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::process::Command;

use crate::corpus::PaperDir;
use crate::geometry::{Tilt, scaled};
use crate::tool::{self, ToolError};
use crate::truth::PageSize;

/// The side of the square patches an image is billed and seen in.
const PATCH: u32 = 28;
/// The longest edge the API accepts for a high-resolution model without resizing.
const MAX_EDGE: u32 = 2576;
/// A scan is tilted by at least this many degrees and at most `MAX_TILT`, either way.
const MIN_TILT: f32 = 0.4;
const MAX_TILT: f32 = 1.5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, clap::ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Variant {
    /// Rendered from the PDF.
    Clean,
    /// Grey, tilted, blurred, noisy and JPEG-compressed.
    Scan,
}

impl Variant {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Clean => "clean",
            Self::Scan => "scan",
        }
    }
}

/// One rendered page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rendered {
    pub page: PageNumber,
    pub width: u32,
    pub height: u32,
    /// Degrees the page was turned clockwise about its centre; 0 for a clean page.
    pub tilt: f32,
    pub path: PathBuf,
}

impl Rendered {
    #[must_use]
    pub fn media_type(&self) -> &'static str {
        if self.path.extension().is_some_and(|extension| extension == "jpg") {
            "image/jpeg"
        } else {
            "image/png"
        }
    }

    /// Where a rectangle of the PDF page (in points) lies in this image's frame, still
    /// in points: the bounds of the rectangle after the page's tilt.
    #[must_use]
    pub fn place(&self, bounds: Rect, page: PageSize) -> Rect {
        Tilt { degrees: self.tilt, centre_x: page.width / 2.0, centre_y: page.height / 2.0 }.apply(bounds)
    }

    /// A rectangle in this image's pixels, in points of the page.
    #[must_use]
    pub fn points(&self, pixels: Rect, page: PageSize) -> Rect {
        scaled(pixels, page.width / self.width as f32)
    }
}

/// The largest image of a page's shape that costs at most `max_tokens` and fits the
/// API's edge limit, so the API sends it to the model as it is.
#[must_use]
pub fn target_size(page: PageSize, max_tokens: u32) -> (u32, u32) {
    let aspect = f64::from(page.width / page.height);
    let patches = |pixels: u32| pixels.div_ceil(PATCH);
    let fits = |height: u32| {
        let width = (f64::from(height) * aspect).round() as u32;
        width.max(height) <= MAX_EDGE && patches(width) * patches(height) <= max_tokens
    };
    // Heights are tried in whole patches from the tallest down.
    let tallest = (MAX_EDGE / PATCH).min(max_tokens);
    let rows = (1..=tallest).rev().find(|&rows| fits(rows * PATCH)).unwrap_or(1);
    let height = rows * PATCH;
    (((f64::from(height) * aspect).round() as u32).max(1), height)
}

/// A page's tilt as a scan, fixed by the paper and page so a rerun gives the same image.
#[must_use]
pub fn scan_tilt(paper: &str, page: PageNumber) -> f32 {
    let digest = Sha256::digest(format!("{paper}/{page}"));
    let unit = f32::from(digest[0]) / 255.0;
    let size = MIN_TILT + unit * (MAX_TILT - MIN_TILT);
    if digest[1] % 2 == 0 { size } else { -size }
}

async fn render_clean(
    pdf: &Path,
    page: PageNumber,
    (width, height): (u32, u32),
    gray: bool,
) -> Result<Vec<u8>, ToolError> {
    let number = page.get().to_string();
    let mut command = Command::new("pdftoppm");
    command.args(["-png", "-f", &number, "-l", &number]);
    command.args(["-scale-to-x", &width.to_string(), "-scale-to-y", &height.to_string()]);
    if gray {
        command.arg("-gray");
    }
    tool::output("pdftoppm", command.arg(pdf), tool::SHORT).await
}

/// Turns a clean render into a scan: tilt on white paper, soften, add sensor noise,
/// flatten the contrast, shrink to the size sent, and compress as a scanner would.
async fn degrade(clean: &Path, into: &Path, tilt: f32, (width, height): (u32, u32)) -> Result<(), ToolError> {
    let mut command = Command::new("magick");
    command.arg(clean).args(["-colorspace", "Gray", "-virtual-pixel", "white"]);
    command.args(["-distort", "ScaleRotateTranslate", &format!("{tilt}")]);
    command.args(["-blur", "0x1.1", "-attenuate", "0.6", "+noise", "Gaussian"]);
    command.args(["-level", "8%,92%", "-resize", &format!("{width}x{height}!"), "-quality", "55"]);
    tool::output("magick", command.arg(into), tool::SHORT).await.map(drop)
}

/// Renders every page of a paper for `variant` at up to `max_tokens` a page, reusing
/// images already made.
pub async fn render(
    paper: &PaperDir,
    sizes: &[PageSize],
    variant: Variant,
    max_tokens: u32,
) -> Result<Vec<Rendered>, ToolError> {
    let dir = paper.pages(&format!("{}-{max_tokens}", variant.as_str()));
    let io = |source| ToolError::Spawn { program: "pdftoppm", source };
    std::fs::create_dir_all(&dir).map_err(io)?;
    let mut rendered = Vec::with_capacity(sizes.len());
    for (index, &size) in sizes.iter().enumerate() {
        let page = PageNumber::from_index(index as u32);
        let (width, height) = target_size(size, max_tokens);
        let (tilt, extension) = match variant {
            Variant::Clean => (0.0, "png"),
            Variant::Scan => (scan_tilt(paper.id.as_str(), page), "jpg"),
        };
        let path = dir.join(format!("page-{page}.{extension}"));
        if !path.exists() {
            match variant {
                Variant::Clean => {
                    let png = render_clean(&paper.pdf(), page, (width, height), false).await?;
                    std::fs::write(&path, png).map_err(io)?;
                }
                Variant::Scan => {
                    // Degraded at twice the size, then shrunk, as a scan loses detail.
                    let large = dir.join(format!("page-{page}.large.png"));
                    let png = render_clean(&paper.pdf(), page, (width * 2, height * 2), true).await?;
                    std::fs::write(&large, png).map_err(io)?;
                    degrade(&large, &path, tilt, (width, height)).await?;
                    std::fs::remove_file(&large).map_err(io)?;
                }
            }
        }
        rendered.push(Rendered { page, width, height, tilt, path });
    }
    Ok(rendered)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LETTER: PageSize = PageSize { width: 612.0, height: 792.0 };

    #[test]
    fn should_stay_within_the_token_and_edge_limits_when_sizing_a_page() {
        for max_tokens in [400, 1568, 3000, 4784, 100_000] {
            for page in
                [LETTER, PageSize { width: 595.0, height: 842.0 }, PageSize { width: 792.0, height: 612.0 }]
            {
                let (width, height) = target_size(page, max_tokens);
                let tokens = width.div_ceil(PATCH) * height.div_ceil(PATCH);
                assert!(tokens <= max_tokens, "{width}x{height} costs {tokens} of {max_tokens}");
                assert!(width.max(height) <= MAX_EDGE, "{width}x{height}");
                let aspect = width as f32 / height as f32;
                assert!((aspect - page.width / page.height).abs() < 0.01, "{width}x{height}");
            }
        }
    }

    #[test]
    fn should_use_most_of_the_token_budget_when_sizing_a_letter_page() {
        let (width, height) = target_size(LETTER, 4784);
        assert_eq!((width, height), (1688, 2184));
        let (width, height) = target_size(LETTER, 1568);
        assert!(width.div_ceil(PATCH) * height.div_ceil(PATCH) > 1400, "{width}x{height}");
    }

    #[test]
    fn should_tilt_each_page_the_same_way_every_time_within_the_limits() {
        let page = |number| PageNumber::new(number).unwrap();
        assert!(
            (scan_tilt("2309.16588v2", page(3)) - scan_tilt("2309.16588v2", page(3))).abs() < f32::EPSILON
        );
        let tilts: Vec<f32> = (1..=40).map(|number| scan_tilt("2309.16588v2", page(number))).collect();
        assert!(tilts.iter().all(|tilt| (MIN_TILT..=MAX_TILT).contains(&tilt.abs())), "{tilts:?}");
        assert!(tilts.iter().any(|&tilt| tilt > 0.0) && tilts.iter().any(|&tilt| tilt < 0.0));
    }

    #[test]
    fn should_map_pixels_to_points_and_turn_truth_with_the_page() {
        let image = Rendered {
            page: PageNumber::FIRST,
            width: 1224,
            height: 1584,
            tilt: 0.0,
            path: PathBuf::from("p.png"),
        };
        let pixels = Rect { x_min: 200.0, y_min: 400.0, x_max: 600.0, y_max: 800.0 };
        let points = image.points(pixels, LETTER);
        assert_eq!(points, Rect { x_min: 100.0, y_min: 200.0, x_max: 300.0, y_max: 400.0 });
        assert_eq!(image.place(points, LETTER), points);
        let turned = Rendered { tilt: 1.0, ..image }.place(points, LETTER);
        assert!(turned.width() > points.width() && turned.height() > points.height(), "{turned:?}");
        assert_eq!(
            Rendered { path: PathBuf::from("p.jpg"), ..Rendered { tilt: 0.0, ..turned_image() } }
                .media_type(),
            "image/jpeg"
        );
    }

    fn turned_image() -> Rendered {
        Rendered { page: PageNumber::FIRST, width: 10, height: 10, tilt: 1.0, path: PathBuf::from("p.png") }
    }
}
