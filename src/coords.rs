use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// A 2D coordinate in OS logical screen points (1x points, Retina-independent).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Point {
    /// Horizontal coordinate in logical screen points.
    pub x: f64,
    /// Vertical coordinate in logical screen points.
    pub y: f64,
}

impl Point {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }
}

/// An axis-aligned rectangle in OS logical screen points (1x points).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Rect {
    /// Left edge in logical screen points.
    pub x: f64,
    /// Top edge in logical screen points.
    pub y: f64,
    /// Width in logical screen points.
    pub width: f64,
    /// Height in logical screen points.
    pub height: f64,
}

impl Rect {
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn is_finite(self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && self.width.is_finite()
            && self.height.is_finite()
    }

    pub fn is_empty(self) -> bool {
        !self.is_finite() || self.width <= 0.0 || self.height <= 0.0
    }

    /// Returns the geometric center of the rectangle in logical points.
    pub fn center(self) -> Point {
        Point::new(self.x + self.width / 2.0, self.y + self.height / 2.0)
    }

    /// Checks whether a logical point lies inside `[x, x + width) x [y, y + height)`.
    pub fn contains(self, point: Point) -> bool {
        if self.is_empty() || !point.is_finite() {
            return false;
        }
        point.x >= self.x
            && point.x < self.x + self.width
            && point.y >= self.y
            && point.y < self.y + self.height
    }

    /// Computes the intersection between two rectangles, returning `None` if disjoint.
    pub fn intersect(self, other: Rect) -> Option<Rect> {
        if self.is_empty() || other.is_empty() {
            return None;
        }
        let left = self.x.max(other.x);
        let top = self.y.max(other.y);
        let right = (self.x + self.width).min(other.x + other.width);
        let bottom = (self.y + self.height).min(other.y + other.height);
        let width = right - left;
        let height = bottom - top;
        if width > 0.0 && height > 0.0 {
            Some(Rect::new(left, top, width, height))
        } else {
            None
        }
    }
}

/// Geometry and Retina scaling metadata for an active display.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DisplayInfo {
    /// OS display identifier.
    pub id: u32,
    /// Display origin X in logical screen points.
    pub x: f64,
    /// Display origin Y in logical screen points.
    pub y: f64,
    /// Logical display width in points (1x).
    pub logical_width: f64,
    /// Logical display height in points (1x).
    pub logical_height: f64,
    /// Backing pixel scale factor (e.g. 2.0 on Retina displays, 1.0 on standard displays).
    pub scale_factor: f64,
    /// Whether this display is the primary desktop display.
    pub is_primary: bool,
}

impl DisplayInfo {
    /// Shared headless dry-run geometry on all platforms.
    pub fn virtual_display() -> Self {
        Self {
            id: 1,
            x: 0.0,
            y: 0.0,
            logical_width: 1920.0,
            logical_height: 1080.0,
            scale_factor: 1.0,
            is_primary: true,
        }
    }

    pub fn bounds(&self) -> Rect {
        Rect::new(self.x, self.y, self.logical_width, self.logical_height)
    }
}

/// Metadata attached to every screenshot so models never guess Retina scale factors.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScreenshotMetadata {
    pub origin_x: f64,
    pub origin_y: f64,
    pub logical_width: f64,
    pub logical_height: f64,
    pub image_width: u32,
    pub image_height: u32,
    /// Physical display Retina backing scale factor (DPR, e.g. 2.0 on Retina Macs).
    pub scale_factor: f64,
    /// Actual returned image-pixel-to-logical-point ratio after `--max-image-width` downsampling (`image_width / logical_width`).
    pub effective_scale: f64,
    pub effective_scale_x: f64,
    pub effective_scale_y: f64,
    pub format: String,
    pub note: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

impl ScreenshotMetadata {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        origin: Point,
        logical_width: f64,
        logical_height: f64,
        image_width: u32,
        image_height: u32,
        scale_factor: f64,
        format: impl Into<String>,
        warning: Option<String>,
    ) -> Self {
        let eff_x = if logical_width > 0.0 {
            round4(f64::from(image_width) / logical_width)
        } else {
            1.0
        };
        let eff_y = if logical_height > 0.0 {
            round4(f64::from(image_height) / logical_height)
        } else {
            eff_x
        };
        let note = if origin.x == 0.0 && origin.y == 0.0 {
            format!(
                "Click coordinates MUST use logical screen points (0..{}, 0..{}). Conversion from returned image pixels: logical_x = image_x / {eff_x}, logical_y = image_y / {eff_y} (effective_scale={eff_x}, display_dpr={scale_factor}). Do NOT divide image pixels by scale_factor when downsampled.",
                logical_width.round() as i64,
                logical_height.round() as i64,
            )
        } else {
            format!(
                "Click coordinates MUST use global logical screen points ({}..{}, {}..{}). Conversion from returned image pixels: logical_x = {} + image_x / {eff_x}, logical_y = {} + image_y / {eff_y} (effective_scale={eff_x}, display_dpr={scale_factor}). Do NOT divide image pixels by scale_factor when downsampled.",
                origin.x.round() as i64,
                (origin.x + logical_width).round() as i64,
                origin.y.round() as i64,
                (origin.y + logical_height).round() as i64,
                origin.x.round() as i64,
                origin.y.round() as i64,
            )
        };
        Self {
            origin_x: origin.x,
            origin_y: origin.y,
            logical_width,
            logical_height,
            image_width,
            image_height,
            scale_factor,
            effective_scale: eff_x,
            effective_scale_x: eff_x,
            effective_scale_y: eff_y,
            format: format.into(),
            note,
            warning,
        }
    }
}

#[derive(Debug, Error, PartialEq)]
pub enum CoordError {
    #[error("Coordinates must be finite numbers, got ({x}, {y})")]
    NonFinite { x: f64, y: f64 },

    #[error("No active displays are available")]
    NoDisplays,

    #[error(
        "Coordinates ({x:.1}, {y:.1}) are outside all active display bounds ({bounds_summary})"
    )]
    OutOfBounds {
        x: f64,
        y: f64,
        bounds_summary: String,
    },

    #[error("Invalid dimensions: width={width}, height={height}")]
    InvalidDimensions { width: f64, height: f64 },

    #[error(
        "Region ({x:.1}, {y:.1}, {width:.1}x{height:.1}) does not intersect any active display"
    )]
    RegionOutOfBounds {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    },
}

/// Computes target scaled image dimensions `(width, height)` preserving aspect ratio
/// without upscaling when `source_width <= max_width`.
pub fn compute_scaled_dimensions(
    source_width: u32,
    source_height: u32,
    max_width: u32,
) -> Result<(u32, u32), CoordError> {
    if source_width == 0 || source_height == 0 {
        return Err(CoordError::InvalidDimensions {
            width: f64::from(source_width),
            height: f64::from(source_height),
        });
    }
    if max_width == 0 || source_width <= max_width {
        return Ok((source_width, source_height));
    }
    let ratio = f64::from(max_width) / f64::from(source_width);
    let target_height = (f64::from(source_height) * ratio).round().max(1.0) as u32;
    Ok((max_width, target_height))
}

/// Converts a logical screen point (1x OS points) into pixel coordinates inside a
/// potentially Retina-captured and downscaled screenshot image.
#[allow(dead_code)]
pub fn logical_to_image(
    logical_point: Point,
    capture_origin: Point,
    logical_size: (f64, f64),
    image_size: (u32, u32),
) -> Result<Point, CoordError> {
    if !logical_point.is_finite() {
        return Err(CoordError::NonFinite {
            x: logical_point.x,
            y: logical_point.y,
        });
    }
    let (lw, lh) = logical_size;
    let (iw, ih) = image_size;
    if !lw.is_finite() || !lh.is_finite() || lw <= 0.0 || lh <= 0.0 || iw == 0 || ih == 0 {
        return Err(CoordError::InvalidDimensions {
            width: lw,
            height: lh,
        });
    }
    let bounds = Rect::new(capture_origin.x, capture_origin.y, lw, lh);
    if !bounds.contains(logical_point) {
        return Err(CoordError::OutOfBounds {
            x: logical_point.x,
            y: logical_point.y,
            bounds_summary: format!(
                "[{:.0}..{:.0}, {:.0}..{:.0}]",
                bounds.x,
                bounds.x + bounds.width,
                bounds.y,
                bounds.y + bounds.height
            ),
        });
    }
    let norm_x = (logical_point.x - capture_origin.x) / lw;
    let norm_y = (logical_point.y - capture_origin.y) / lh;
    Ok(Point::new(norm_x * f64::from(iw), norm_y * f64::from(ih)))
}

/// Converts pixel coordinates inside a downscaled screenshot image back into
/// OS logical screen points (1x points).
#[allow(dead_code)]
pub fn image_to_logical(
    image_point: Point,
    capture_origin: Point,
    logical_size: (f64, f64),
    image_size: (u32, u32),
) -> Result<Point, CoordError> {
    if !image_point.is_finite() {
        return Err(CoordError::NonFinite {
            x: image_point.x,
            y: image_point.y,
        });
    }
    let (lw, lh) = logical_size;
    let (iw, ih) = image_size;
    if !lw.is_finite() || !lh.is_finite() || lw <= 0.0 || lh <= 0.0 || iw == 0 || ih == 0 {
        return Err(CoordError::InvalidDimensions {
            width: lw,
            height: lh,
        });
    }
    let img_w = f64::from(iw);
    let img_h = f64::from(ih);
    if image_point.x < 0.0
        || image_point.x >= img_w
        || image_point.y < 0.0
        || image_point.y >= img_h
    {
        return Err(CoordError::OutOfBounds {
            x: image_point.x,
            y: image_point.y,
            bounds_summary: format!("[0..{iw}, 0..{ih}]"),
        });
    }
    let norm_x = image_point.x / img_w;
    let norm_y = image_point.y / img_h;
    Ok(Point::new(
        capture_origin.x + norm_x * lw,
        capture_origin.y + norm_y * lh,
    ))
}

/// Validates that a logical point lies inside at least one active display.
pub fn validate_point_in_displays(
    point: Point,
    displays: &[DisplayInfo],
) -> Result<&DisplayInfo, CoordError> {
    if !point.is_finite() {
        return Err(CoordError::NonFinite {
            x: point.x,
            y: point.y,
        });
    }
    if displays.is_empty() {
        return Err(CoordError::NoDisplays);
    }
    for display in displays {
        if display.bounds().contains(point) {
            return Ok(display);
        }
    }
    let bounds_summary = displays
        .iter()
        .map(|d| {
            format!(
                "display#{}: [{:.0}..{:.0}, {:.0}..{:.0}]",
                d.id,
                d.x,
                d.x + d.logical_width,
                d.y,
                d.y + d.logical_height
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    Err(CoordError::OutOfBounds {
        x: point.x,
        y: point.y,
        bounds_summary,
    })
}

/// Validates a capture region in logical coordinates and ensures it intersects at least one display.
pub fn validate_region_in_displays(
    region: Rect,
    displays: &[DisplayInfo],
) -> Result<Rect, CoordError> {
    if !region.is_finite() || region.width <= 0.0 || region.height <= 0.0 {
        return Err(CoordError::InvalidDimensions {
            width: region.width,
            height: region.height,
        });
    }
    if displays.is_empty() {
        return Err(CoordError::NoDisplays);
    }
    let intersects_any = displays
        .iter()
        .any(|d| d.bounds().intersect(region).is_some());
    if !intersects_any {
        return Err(CoordError::RegionOutOfBounds {
            x: region.x,
            y: region.y,
            width: region.width,
            height: region.height,
        });
    }
    Ok(region)
}

/// Splits a scroll delta `(delta_x, delta_y)` into smooth incremental pixel steps whose
/// integer components sum exactly to `(delta_x, delta_y)`.
#[allow(dead_code)]
pub fn split_scroll_deltas(delta_x: i32, delta_y: i32) -> Vec<(i32, i32)> {
    if delta_x == 0 && delta_y == 0 {
        return Vec::new();
    }
    let max_abs = delta_x.saturating_abs().max(delta_y.saturating_abs());
    let steps = if max_abs <= 40 {
        1usize
    } else {
        (max_abs / 30).clamp(2, 8) as usize
    };
    let steps_i32 = steps as i32;
    let base_x = delta_x / steps_i32;
    let rem_x = delta_x % steps_i32;
    let base_y = delta_y / steps_i32;
    let rem_y = delta_y % steps_i32;

    let mut out = Vec::with_capacity(steps);
    for i in 0..steps_i32 {
        let sx = base_x + if i < rem_x.abs() { rem_x.signum() } else { 0 };
        let sy = base_y + if i < rem_y.abs() { rem_y.signum() } else { 0 };
        out.push((sx, sy));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn retina_display() -> DisplayInfo {
        DisplayInfo {
            id: 1,
            x: 0.0,
            y: 0.0,
            logical_width: 1512.0,
            logical_height: 982.0,
            scale_factor: 2.0,
            is_primary: true,
        }
    }

    #[test]
    fn scales_retina_image_preserving_aspect_ratio() {
        // 3024x1964 physical Retina screenshot scaled to max 1280px wide.
        let (w, h) = compute_scaled_dimensions(3024, 1964, 1280).unwrap();
        assert_eq!(w, 1280);
        assert_eq!(h, 831);
    }

    #[test]
    fn does_not_upscale_small_images() {
        let (w, h) = compute_scaled_dimensions(800, 600, 1280).unwrap();
        assert_eq!((w, h), (800, 600));
    }

    #[test]
    fn bidirectional_logical_and_scaled_image_conversion() {
        let origin = Point::new(0.0, 0.0);
        let logical_size = (1512.0, 982.0);
        let image_size = (1280, 831);
        let logical = Point::new(756.0, 491.0);

        let img_pt = logical_to_image(logical, origin, logical_size, image_size).unwrap();
        assert!((img_pt.x - 640.0).abs() < 1e-6);
        assert!((img_pt.y - 415.5).abs() < 1e-6);

        let roundtrip = image_to_logical(img_pt, origin, logical_size, image_size).unwrap();
        assert!((roundtrip.x - logical.x).abs() < 1e-6);
        assert!((roundtrip.y - logical.y).abs() < 1e-6);
    }

    #[test]
    fn bidirectional_conversion_with_non_zero_origin() {
        let origin = Point::new(1512.0, 100.0);
        let logical_size = (1920.0, 1080.0);
        let image_size = (1280, 720);
        let logical = Point::new(1512.0 + 960.0, 100.0 + 540.0);

        let img_pt = logical_to_image(logical, origin, logical_size, image_size).unwrap();
        assert!((img_pt.x - 640.0).abs() < 1e-6);
        assert!((img_pt.y - 360.0).abs() < 1e-6);

        let roundtrip = image_to_logical(img_pt, origin, logical_size, image_size).unwrap();
        assert!((roundtrip.x - logical.x).abs() < 1e-6);
        assert!((roundtrip.y - logical.y).abs() < 1e-6);
    }

    #[test]
    fn rejects_out_of_bounds_and_non_finite_coordinates() {
        let displays = vec![retina_display()];

        assert!(validate_point_in_displays(Point::new(0.0, 0.0), &displays).is_ok());
        assert!(validate_point_in_displays(Point::new(1511.9, 981.9), &displays).is_ok());

        assert!(matches!(
            validate_point_in_displays(Point::new(1512.0, 500.0), &displays),
            Err(CoordError::OutOfBounds { .. })
        ));
        assert!(matches!(
            validate_point_in_displays(Point::new(-1.0, 500.0), &displays),
            Err(CoordError::OutOfBounds { .. })
        ));
        assert!(matches!(
            validate_point_in_displays(Point::new(f64::NAN, 10.0), &displays),
            Err(CoordError::NonFinite { .. })
        ));
        assert!(matches!(
            validate_point_in_displays(Point::new(f64::INFINITY, 10.0), &displays),
            Err(CoordError::NonFinite { .. })
        ));
    }

    #[test]
    fn supports_multi_monitor_negative_offset_coordinates() {
        let displays = vec![
            retina_display(),
            DisplayInfo {
                id: 2,
                x: -1920.0,
                y: 0.0,
                logical_width: 1920.0,
                logical_height: 1080.0,
                scale_factor: 1.0,
                is_primary: false,
            },
        ];

        let matched = validate_point_in_displays(Point::new(-500.0, 400.0), &displays).unwrap();
        assert_eq!(matched.id, 2);
    }

    #[test]
    fn validates_capture_regions() {
        let displays = vec![retina_display()];
        assert!(
            validate_region_in_displays(Rect::new(100.0, 100.0, 400.0, 300.0), &displays).is_ok()
        );
        assert!(matches!(
            validate_region_in_displays(Rect::new(2000.0, 2000.0, 100.0, 100.0), &displays),
            Err(CoordError::RegionOutOfBounds { .. })
        ));
        assert!(matches!(
            validate_region_in_displays(Rect::new(0.0, 0.0, 0.0, 100.0), &displays),
            Err(CoordError::InvalidDimensions { .. })
        ));
    }

    #[test]
    fn splits_scroll_deltas_into_exact_smooth_steps() {
        assert!(split_scroll_deltas(0, 0).is_empty());
        assert_eq!(split_scroll_deltas(0, -25), vec![(0, -25)]);

        let steps = split_scroll_deltas(17, -120);
        assert!(steps.len() >= 2 && steps.len() <= 8);
        let sum_x: i32 = steps.iter().map(|(x, _)| *x).sum();
        let sum_y: i32 = steps.iter().map(|(_, y)| *y).sum();
        assert_eq!(sum_x, 17);
        assert_eq!(sum_y, -120);
    }

    #[test]
    fn screenshot_metadata_distinguishes_display_dpr_and_downsampled_effective_scale() {
        // 400x300 logical region on 2.0x Retina -> 800x600 physical -> downsampled to 640x480.
        let meta = ScreenshotMetadata::new(
            Point::new(100.0, 200.0),
            400.0,
            300.0,
            640,
            480,
            2.0,
            "jpeg",
            None,
        );
        assert_eq!(meta.scale_factor, 2.0);
        assert!((meta.effective_scale - 1.6).abs() < 1e-6);
        assert!((meta.effective_scale_x - 1.6).abs() < 1e-6);
        assert!((meta.effective_scale_y - 1.6).abs() < 1e-6);
        assert!(meta.note.contains("effective_scale=1.6"));
        assert!(meta.note.contains("display_dpr=2"));
    }
}
