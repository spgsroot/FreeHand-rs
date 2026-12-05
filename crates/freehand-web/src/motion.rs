//! The timing shared by the opening animation and the welcome drawing, ported from `splash.js` and
//! `welcome-motion.js`.
//!
//! The frame function is the page's: a segment clamped to 0..1, the same cubic ease-in-out and
//! ease-out, and the film's millisecond marks. The colour of the drawn name follows the page's theme,
//! so a theme applied after the animation began changes it on the next frame.

/// The opening animation's marks, in milliseconds after the film's 28.0 to 31.0 s.
pub const SPLASH: Timing = Timing {
    draw: [100.0, 1600.0],
    shift: [1300.0, 2600.0],
    word: [1700.0, 3000.0],
    still: None,
    line: None,
    flight: Some([3300.0, 4150.0]),
};

/// The welcome page's marks: a little quicker, then the lettering.
pub const WELCOME: Timing = Timing {
    draw: [80.0, 1300.0],
    shift: [1050.0, 2150.0],
    word: [1400.0, 2500.0],
    still: Some([1300.0, 1900.0]),
    line: Some([2150.0, 3250.0]),
    flight: None,
};

/// One animation's choreography; `move` is the flight back to the sidebar, absent on the welcome page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timing {
    pub draw: [f64; 2],
    pub shift: [f64; 2],
    pub word: [f64; 2],
    pub still: Option<[f64; 2]>,
    pub line: Option<[f64; 2]>,
    pub flight: Option<[f64; 2]>,
}

/// `Math.min(1, Math.max(0, (t - a) / (b - a)))`.
pub fn seg(t: f64, a: f64, b: f64) -> f64 {
    ((t - a) / (b - a)).clamp(0.0, 1.0)
}

/// The page's `io3`.
pub fn io3(k: f64) -> f64 {
    if k < 0.5 {
        4.0 * k * k * k
    } else {
        1.0 - (-2.0 * k + 2.0).powi(3) / 2.0
    }
}

/// The page's `out3`.
pub fn out3(k: f64) -> f64 {
    1.0 - (1.0 - k).powi(3)
}

/// The page's `lerp`.
pub fn lerp(a: f64, b: f64, k: f64) -> f64 {
    a + (b - a) * k
}

/// The name's ink for the page's effective theme, as `splash.js` and `welcome-motion.js` choose it.
pub fn ink(theme: Option<&str>, prefers_dark: bool) -> &'static str {
    if theme == Some("dark") || (theme != Some("light") && prefers_dark) {
        "rgb(245,245,242)"
    } else {
        "rgb(11,11,12)"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_and_eases_are_the_pages() {
        assert_eq!(seg(0.0, 100.0, 1600.0), 0.0);
        assert_eq!(seg(100.0, 100.0, 1600.0), 0.0);
        assert_eq!(seg(1600.0, 100.0, 1600.0), 1.0);
        assert_eq!(seg(5000.0, 100.0, 1600.0), 1.0);
        assert!((io3(0.5) - 0.5).abs() < 1e-9);
        assert_eq!(io3(0.0), 0.0);
        assert_eq!(io3(1.0), 1.0);
        assert_eq!(out3(0.0), 0.0);
        assert_eq!(out3(1.0), 1.0);
        assert_eq!(lerp(2.0, 6.0, 0.25), 3.0);
    }

    #[test]
    fn the_timings_are_the_scripts_and_the_ink_follows_the_theme() {
        assert_eq!(SPLASH.draw, [100.0, 1600.0]);
        assert_eq!(SPLASH.flight, Some([3300.0, 4150.0]));
        assert_eq!(WELCOME.flight, None);
        assert_eq!(WELCOME.still, Some([1300.0, 1900.0]));
        assert_eq!(WELCOME.line, Some([2150.0, 3250.0]));
        assert_eq!(ink(Some("dark"), false), "rgb(245,245,242)");
        assert_eq!(ink(Some("light"), true), "rgb(11,11,12)");
        assert_eq!(ink(None, true), "rgb(245,245,242)");
        assert_eq!(ink(None, false), "rgb(11,11,12)");
        assert_eq!(ink(Some("system"), false), "rgb(11,11,12)");
        assert_eq!(ink(Some("system"), true), "rgb(245,245,242)");
    }

    #[test]
    fn the_animation_reaches_its_marks_in_order() {
        let at = |t: f64| {
            (
                io3(seg(t, SPLASH.draw[0], SPLASH.draw[1])),
                1.0 - io3(seg(t, SPLASH.shift[0], SPLASH.shift[1])),
                out3(seg(t, SPLASH.word[0], SPLASH.word[1])),
            )
        };
        assert_eq!(at(0.0), (0.0, 1.0, 0.0));
        assert_eq!(at(SPLASH.draw[1]), (1.0, 0.9508420573509331, 0.0));
        assert!(at(2000.0).1 < 1.0);
        assert_eq!(at(SPLASH.word[1]).2, 1.0);
    }
}
