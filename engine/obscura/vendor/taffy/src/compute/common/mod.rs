//! Generic code that is shared between multiple layout algorithms
pub(crate) mod alignment;

#[cfg(feature = "content_size")]
pub(crate) mod content_size;

use crate::geometry::Size;

/// Transfer a definite border-box size through a preferred aspect ratio while
/// applying the ratio to the box selected by CSS `box-sizing` and intrinsic
/// ratio provenance.
#[inline]
pub(crate) fn apply_preferred_aspect_ratio(
    size: Size<Option<f32>>,
    aspect_ratio: Option<f32>,
    adjustment: Size<f32>,
) -> Size<Option<f32>> {
    match aspect_ratio {
        Some(ratio) if ratio.is_finite() && ratio > 0.0 => match (size.width, size.height) {
            (Some(width), None) => Size {
                width: Some(width),
                height: Some((width - adjustment.width).max(0.0) / ratio + adjustment.height),
            },
            (None, Some(height)) => Size {
                width: Some((height - adjustment.height).max(0.0) * ratio + adjustment.width),
                height: Some(height),
            },
            _ => size,
        },
        _ => size,
    }
}
