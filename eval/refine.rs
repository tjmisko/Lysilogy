//! Crop and refine: a second call for each figure a first run found, with a sharper
//! image of just that part of the page, asking for the body and caption boxes again.
//! The first run's label, kind and caption stand; only the boxes change.

use std::path::Path;

use lysilogy::model::{PageNumber, Rect};
use serde::{Deserialize, Serialize};

use crate::corpus::PaperDir;
use crate::geometry::{grown, intersection, rect, union};
use crate::pages::Rendered;
use crate::score::Prediction;
use crate::tool::{self, ToolError};
use crate::truth::PageSize;

/// The page around a first box that its crop shows, in points: room for an edge the
/// first box drew too far in.
const CONTEXT: f32 = 36.0;
/// The sharpest a crop is rendered, in dots per inch.
const MAX_DPI: f32 = 400.0;
/// The longest edge the API takes without resizing.
const MAX_EDGE: f32 = 2576.0;
/// The side of the square patches an image is billed in.
const PATCH: f32 = 28.0;

/// Where a crop lies on its page, to map positions in it back to the page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Crop {
    /// The label of the figure the crop was made for, as the first run reported it.
    pub label: String,
    /// The crop's top left corner on the page, in points.
    pub x: f32,
    pub y: f32,
    /// Pixels of the crop per point of the page.
    pub scale: f32,
}

impl Crop {
    /// A rectangle in the crop's pixels, in points of the page.
    #[must_use]
    pub fn points(&self, pixels: Rect) -> Rect {
        rect(
            self.x + pixels.x_min / self.scale,
            self.y + pixels.y_min / self.scale,
            self.x + pixels.x_max / self.scale,
            self.y + pixels.y_max / self.scale,
        )
    }
}

/// The part of the page a crop for `prediction` shows: its boxes with `CONTEXT` around
/// them, kept on the page.
#[must_use]
pub fn region(prediction: &Prediction, page: PageSize) -> Rect {
    let boxes = prediction.caption_box.map_or(prediction.body, |caption| union(prediction.body, caption));
    intersection(grown(boxes, CONTEXT), rect(0.0, 0.0, page.width, page.height))
}

/// Pixels per point for a crop of `region` that costs at most `max_tokens` and fits the
/// API's edge limit.
#[must_use]
pub fn scale_for(region: Rect, max_tokens: u32) -> f32 {
    let (width, height) = (region.width().max(1.0), region.height().max(1.0));
    let patches = |scale: f32| ((width * scale) / PATCH).ceil() * ((height * scale) / PATCH).ceil();
    let mut scale = (max_tokens as f32 * PATCH * PATCH / (width * height))
        .sqrt()
        .min(MAX_EDGE / width.max(height))
        .min(MAX_DPI / 72.0);
    // Patches are whole, so the exact fit can go over; step down until it does not.
    while patches(scale) > max_tokens as f32 && scale > 0.01 {
        scale *= 0.99;
    }
    scale
}

/// Renders the crop for one prediction, reusing an image already made.
pub async fn render(
    paper: &PaperDir,
    dir: &Path,
    prediction: &Prediction,
    page: PageSize,
    max_tokens: u32,
) -> Result<(Rendered, Crop), ToolError> {
    let area = region(prediction, page);
    let scale = scale_for(area, max_tokens);
    let pixels = |points: f32| (points * scale).round() as u32;
    let (x, y, width, height) =
        (pixels(area.x_min), pixels(area.y_min), pixels(area.width()), pixels(area.height()));
    let crop = Crop { label: prediction.label.clone(), x: x as f32 / scale, y: y as f32 / scale, scale };
    let name: String = prediction.label.chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect();
    // Named by the pixels it covers: runs with other first boxes cut other crops.
    let path = dir.join(format!("page-{}-{name}-{x}-{y}-{width}x{height}.png", prediction.page));
    if !path.exists() {
        let io = |source| ToolError::Spawn { program: "pdftoppm", source };
        std::fs::create_dir_all(dir).map_err(io)?;
        let mut command = tokio::process::Command::new("pdftoppm");
        let number = prediction.page.get().to_string();
        command.args(["-png", "-f", &number, "-l", &number, "-r", &format!("{}", scale * 72.0)]);
        command.args([
            "-x",
            &x.to_string(),
            "-y",
            &y.to_string(),
            "-W",
            &width.to_string(),
            "-H",
            &height.to_string(),
        ]);
        let png = tool::output("pdftoppm", command.arg(paper.pdf()), tool::SHORT).await?;
        std::fs::write(&path, png).map_err(io)?;
    }
    Ok((Rendered { page: prediction.page, width, height, tilt: 0.0, path }, crop))
}

/// The instructions for one crop; `{label}` and `{page}` in `template` are filled in.
#[must_use]
pub fn instructions(template: &str, label: &str, page: PageNumber) -> String {
    template.replace("{label}", label).replace("{page}", &page.to_string())
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RefineReply {
    #[serde(rename = "box")]
    pub body: BoxPixels,
    pub caption_box: BoxPixels,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoxPixels {
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
}

impl BoxPixels {
    /// The box as a rectangle; `None` when it has no area.
    #[must_use]
    pub fn rect(self) -> Option<Rect> {
        (self.x2 > self.x1 && self.y2 > self.y1).then(|| rect(self.x1, self.y1, self.x2, self.y2))
    }
}

/// Replaces the boxes of `predictions` with those of the replies to their crops. A
/// reply that failed or gave an empty box leaves the first run's box in place.
pub fn apply(predictions: &mut [Prediction], refined: &[(PageNumber, Crop, Option<RefineReply>)]) {
    for (page, crop, reply) in refined {
        let Some(reply) = reply else { continue };
        let Some(prediction) = predictions
            .iter_mut()
            .find(|prediction| prediction.page == *page && prediction.label == crop.label)
        else {
            continue;
        };
        if let Some(body) = reply.body.rect() {
            prediction.body = crop.points(body);
        }
        if let Some(caption) = reply.caption_box.rect() {
            prediction.caption_box = Some(crop.points(caption));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::marks::Kind;

    fn prediction(body: Rect) -> Prediction {
        Prediction {
            page: PageNumber::FIRST,
            kind: Kind::Figure,
            label: "Figure 2".to_owned(),
            body,
            caption_box: Some(rect(body.x_min, body.y_max + 5.0, body.x_max, body.y_max + 25.0)),
            caption: String::new(),
        }
    }

    const LETTER: PageSize = PageSize { width: 612.0, height: 792.0 };

    #[test]
    fn should_show_both_boxes_with_context_and_stay_on_the_page_when_cropping() {
        let area = region(&prediction(rect(100.0, 100.0, 300.0, 200.0)), LETTER);
        assert_eq!(area, rect(64.0, 64.0, 336.0, 261.0));
        let corner = region(&prediction(rect(0.0, 10.0, 600.0, 200.0)), LETTER);
        assert_eq!((corner.x_min, corner.y_min, corner.x_max), (0.0, 0.0, 612.0));
    }

    #[test]
    fn should_keep_a_crop_within_its_token_budget_and_the_edge_limit() {
        for (area, tokens) in [
            (rect(0.0, 0.0, 272.0, 197.0), 1568),
            (rect(0.0, 0.0, 540.0, 700.0), 1568),
            (rect(0.0, 0.0, 540.0, 60.0), 4784),
            (rect(0.0, 0.0, 30.0, 30.0), 1568),
        ] {
            let scale = scale_for(area, tokens);
            let (width, height) = (area.width() * scale, area.height() * scale);
            let patches = (width / PATCH).ceil() * (height / PATCH).ceil();
            assert!(patches <= tokens as f32, "{area:?}: {patches} patches");
            assert!(width.max(height) <= MAX_EDGE && scale <= MAX_DPI / 72.0 + 1e-4, "{area:?}");
        }
        assert!(scale_for(rect(0.0, 0.0, 272.0, 197.0), 1568) > 2.0, "sharper than a whole page");
    }

    #[test]
    fn should_map_crop_pixels_back_to_page_points() {
        let crop = Crop { label: "Figure 2".to_owned(), x: 64.0, y: 64.0, scale: 4.0 };
        assert_eq!(crop.points(rect(144.0, 144.0, 944.0, 544.0)), rect(100.0, 100.0, 300.0, 200.0));
    }

    #[test]
    fn should_replace_only_the_boxes_of_the_figure_a_crop_was_made_for() {
        let mut predictions = vec![prediction(rect(100.0, 100.0, 300.0, 200.0))];
        let crop = Crop { label: "Figure 2".to_owned(), x: 64.0, y: 64.0, scale: 4.0 };
        let reply = RefineReply {
            body: BoxPixels { x1: 140.0, y1: 140.0, x2: 948.0, y2: 548.0 },
            caption_box: BoxPixels { x1: 0.0, y1: 0.0, x2: 0.0, y2: 0.0 },
        };
        let other = Crop { label: "Figure 3".to_owned(), ..crop.clone() };
        apply(&mut predictions, &[(PageNumber::FIRST, crop, Some(reply)), (PageNumber::FIRST, other, None)]);
        assert_eq!(predictions[0].body, rect(99.0, 99.0, 301.0, 201.0));
        assert_eq!(
            predictions[0].caption_box,
            Some(rect(100.0, 205.0, 300.0, 225.0)),
            "an empty box is ignored"
        );
    }
}
