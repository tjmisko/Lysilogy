//! Page images with boxes drawn on them, for checking truth and predictions by eye.

use std::path::Path;

use lysilogy::model::Rect;
use tokio::process::Command;

use crate::tool::{self, ToolError};

/// A box to draw: its rectangle in the image's pixels and a colour `ImageMagick` knows.
#[derive(Debug, Clone, PartialEq)]
pub struct Outline {
    pub bounds: Rect,
    pub colour: &'static str,
}

/// Copies `image` to `into` with `outlines` drawn on it.
pub async fn draw(image: &Path, outlines: &[Outline], into: &Path) -> Result<(), ToolError> {
    if let Some(dir) = into.parent() {
        std::fs::create_dir_all(dir).map_err(|source| ToolError::Spawn { program: "magick", source })?;
    }
    let mut magick = Command::new("magick");
    magick.arg(image).args(["-fill", "none", "-strokewidth", "3"]);
    for outline in outlines {
        let b = outline.bounds;
        let corners = format!("rectangle {:.1},{:.1} {:.1},{:.1}", b.x_min, b.y_min, b.x_max, b.y_max);
        magick.args(["-stroke", outline.colour, "-draw", &corners]);
    }
    tool::output("magick", magick.arg(into), tool::SHORT).await.map(drop)
}
