//! The decisions behind the browser's file preview: the size label and the picture viewer's geometry.
//!
//! The page reads rectangles and pointer positions; these functions turn them into the next scale and pan.

/// The page's `fileSize`: bytes, then one decimal for KB and MB, as people read them.
pub fn file_size(n: f64) -> String {
    if n < 1000.0 {
        format!("{} B", n as i64)
    } else if n < 1_000_000.0 {
        format!("{:.1} KB", n / 1000.0)
    } else {
        format!("{:.1} MB", n / 1_000_000.0)
    }
}

/// The scale that fits the whole image in the stage, never above its own pixels.
pub fn fit_scale(
    stage_width: f64,
    stage_height: f64,
    natural_width: f64,
    natural_height: f64,
) -> f64 {
    if natural_width <= 0.0 || natural_height <= 0.0 {
        return 1.0;
    }
    (stage_width / natural_width)
        .min(stage_height / natural_height)
        .min(1.0)
}

/// The smallest scale the buttons allow: a twentieth of the fitted size, or 5 per cent.
pub fn min_scale(fit: f64) -> f64 {
    fit.min(0.05)
}

pub fn clamp(value: f64, low: f64, high: f64) -> f64 {
    value.max(low).min(high)
}

/// The scale a wheel notch asks for: an exponential step, capped per event.
pub fn wheel_scale(scale: f64, delta_y: f64, delta_mode: u32, page: f64, ctrl: bool) -> f64 {
    let unit = match delta_mode {
        1 => 16.0,
        2 => page,
        _ => 1.0,
    };
    let delta = clamp(delta_y * unit, -300.0, 300.0);
    scale * (-delta * if ctrl { 0.01 } else { 0.002 }).exp()
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pan {
    pub scale: f64,
    pub x: f64,
    pub y: f64,
}

/// Keep the image point under the pointer where it is, including a moving pinch centre.
#[allow(clippy::too_many_arguments)]
pub fn zoom_at(
    scale: f64,
    x: f64,
    y: f64,
    next: f64,
    px: f64,
    py: f64,
    dx: f64,
    dy: f64,
    low: f64,
    high: f64,
) -> Pan {
    let next = clamp(next, low, high);
    Pan {
        scale: next,
        x: px - (px - x) * next / scale + dx,
        y: py - (py - y) * next / scale + dy,
    }
}

/// The percentage beside the picture controls, never below one.
pub fn percent(scale: f64) -> String {
    format!("{}%", (scale * 100.0).round().max(1.0) as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_sizes_match_the_pages_words() {
        assert_eq!(file_size(999.0), "999 B");
        assert_eq!(file_size(1500.0), "1.5 KB");
        assert_eq!(file_size(2_400_000.0), "2.4 MB");
    }

    #[test]
    fn the_picture_fits_and_zooms_around_the_pointer() {
        assert_eq!(fit_scale(800.0, 600.0, 1600.0, 1600.0), 0.375);
        assert_eq!(min_scale(0.375), 0.05);
        assert_eq!(clamp(12.0, 0.05, 8.0), 8.0);
        let pan = zoom_at(1.0, 10.0, -4.0, 2.0, 30.0, 10.0, 5.0, -2.0, 0.05, 8.0);
        assert_eq!(pan.scale, 2.0);
        assert_eq!((pan.x, pan.y), (-5.0, -20.0));
        let same = zoom_at(1.0, 10.0, -4.0, 2.0, 10.0, -4.0, 0.0, 0.0, 0.05, 8.0);
        assert_eq!((same.x, same.y), (10.0, -4.0));
        assert!(wheel_scale(1.0, 100.0, 0, 0.0, false) < 1.0);
        assert_eq!(percent(0.004), "1%");
        assert_eq!(percent(1.25), "125%");
    }
}
