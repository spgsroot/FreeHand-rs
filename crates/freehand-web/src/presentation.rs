//! Decisions behind the page's small presentation helpers and its conversation chrome.
//!
//! The browser module in [`crate::presentation_wasm`] owns the nodes, timers and listeners; this
//! module keeps the arithmetic and the wording that used to be authored in `app.js` — formatters,
//! the follow/latest rule, the panel widths and the diagnostics buffer — so a native test can pin
//! them without a page.

/// The page keeps at most this many interface errors for its Copy diagnostics button.
pub const DIAG_LIMIT: usize = 30;
/// One diagnostics detail, clipped as the page clipped it.
pub const DIAG_DETAIL_LIMIT: usize = 500;

/// A toast without a button leaves after this long.
pub const TOAST_MS: i32 = 3000;
/// A toast with a button waits long enough to be read and pressed.
pub const TOAST_ACTION_MS: i32 = 6000;
/// The fade-out before an expired toast is removed.
pub const TOAST_LEAVE_MS: i32 = 200;

/// A copied button shows its check for this long.
pub const COPY_FEEDBACK_MS: i32 = 1600;
/// The page's screen-reader message is written after the previous one clears.
pub const ANNOUNCE_DELAY_MS: i32 = 50;
/// A replayed history's arrival mark.
pub const ARRIVING_MS: i32 = 260;
/// A fold the person opened.
pub const UNFOLDING_MS: i32 = 260;

/// The width a panel starts at before the person has resized it.
pub const SIDE_DEFAULT: f64 = 264.0;
pub const DRAWER_DEFAULT: f64 = 500.0;
/// A window narrower than this keeps a drawer on screen.
pub const DRAWER_WINDOW_MARGIN: f64 = 350.0;
/// One arrow key on a resize handle.
pub const PANEL_KEY_STEP: f64 = 20.0;

/// The first letter as a capital, as the page said `cap`.
pub fn cap(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// A token count in the page's short form: 1.2M, 12.3K, 42.
pub fn tokens(count: f64) -> String {
    if count >= 1e6 {
        format!("{:.1}M", count / 1e6)
    } else if count >= 1000.0 {
        let places = if count >= 1e5 { 0 } else { 1 };
        format!("{:.*}K", places, count / 1000.0)
    } else if !count.is_finite() || count == 0.0 {
        "0".to_owned()
    } else {
        format!("{count}")
    }
}

/// `1 file`, `2 files`: the page never says `1 files`.
pub fn plural(count: u32, word: &str) -> String {
    format!("{count} {word}{}", if count == 1 { "" } else { "s" })
}

/// The unit a relative time lands in, before the page turns an old date into the person's locale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum When {
    Now,
    Minutes(i64),
    Hours(i64),
    Days(i64),
    Date,
}

/// The page's thresholds: under 90 seconds is "now", then minutes, hours, days, then a date.
pub fn when_bucket(now: f64, timestamp: f64) -> When {
    let seconds = (now - timestamp).max(0.0);
    if seconds < 90.0 {
        When::Now
    } else if seconds < 3600.0 {
        When::Minutes((seconds / 60.0).round() as i64)
    } else if seconds < 86400.0 {
        When::Hours((seconds / 3600.0).round() as i64)
    } else if seconds < 7.0 * 86400.0 {
        When::Days((seconds / 86400.0).round() as i64)
    } else {
        When::Date
    }
}

/// The last path segment, or `/` for a path that has none.
pub fn base_name(path: &str) -> String {
    path.split('/')
        .rfind(|part| !part.is_empty())
        .unwrap_or("/")
        .to_owned()
}

/// A reasoning effort as people read it.
pub fn effort_name(effort: &str) -> String {
    match effort {
        "xhigh" => "Extra high".to_owned(),
        other => cap(other),
    }
}

/// A path under the home directory as `~/...`; no project says so.
pub fn short_path(path: Option<&str>, home: Option<&str>) -> String {
    let Some(path) = path else {
        return "No project".to_owned();
    };
    match home.filter(|home| path.starts_with(home)) {
        Some(home) => format!("~{}", &path[home.len()..]),
        None => path.to_owned(),
    }
}

/// What a scroll does to the follow decision: an upward move lets go unless it ends at the bottom;
/// arriving near the bottom follows again and clears the unseen mark.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Follow {
    pub stuck: bool,
    pub unseen: bool,
}

pub fn follow(
    scroll_top: f64,
    last_scroll_top: f64,
    from_bottom: f64,
    stuck: bool,
    unseen: bool,
) -> Follow {
    if scroll_top < last_scroll_top - 1.0 {
        Follow {
            stuck: from_bottom < 8.0,
            unseen,
        }
    } else if from_bottom < 24.0 {
        Follow {
            stuck: true,
            unseen: false,
        }
    } else {
        Follow { stuck, unseen }
    }
}

/// The Back to latest chip hides at the bottom, and is not offered without a session.
pub fn latest_hidden(near_bottom: bool, from_bottom: f64, has_session: bool) -> bool {
    (near_bottom && from_bottom < 140.0) || !has_session
}

pub fn latest_label(unseen: bool) -> &'static str {
    if unseen {
        "New content · Back to latest ↓"
    } else {
        "Back to latest ↓"
    }
}

/// A drawer may not take more than the window keeps for the conversation beside it.
pub fn panel_limit(drawer: bool, max: f64, inner_width: f64) -> f64 {
    if drawer {
        max.min(inner_width - DRAWER_WINDOW_MARGIN)
    } else {
        max
    }
}

pub fn panel_clamp(size: f64, min: f64, limit: f64) -> f64 {
    size.max(min).min(limit).round()
}

pub fn panel_default(drawer: bool) -> f64 {
    if drawer { DRAWER_DEFAULT } else { SIDE_DEFAULT }
}

/// The size an arrow, Home or End asks for, before the clamp.
pub fn panel_key(key: &str, width: f64, min: f64, max: f64, direction: f64) -> Option<f64> {
    Some(match key {
        "ArrowLeft" => width - PANEL_KEY_STEP * direction,
        "ArrowRight" => width + PANEL_KEY_STEP * direction,
        "Home" => min,
        "End" => max,
        _ => return None,
    })
}

/// One diagnostics detail: the value as text, at most the page's limit.
pub fn diag_detail(detail: &str) -> String {
    detail.chars().take(DIAG_DETAIL_LIMIT).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_counts_read_as_the_page_wrote_them() {
        assert_eq!(cap("hello"), "Hello");
        assert_eq!(cap(""), "");
        assert_eq!(tokens(0.0), "0");
        assert_eq!(tokens(999.0), "999");
        assert_eq!(tokens(1500.0), "1.5K");
        assert_eq!(tokens(120_000.0), "120K");
        assert_eq!(tokens(1_250_000.0), "1.2M");
        assert_eq!(plural(1, "file"), "1 file");
        assert_eq!(plural(0, "session"), "0 sessions");
        assert_eq!(base_name("/a/b/readme.md"), "readme.md");
        assert_eq!(base_name("/"), "/");
        assert_eq!(effort_name("xhigh"), "Extra high");
        assert_eq!(effort_name("low"), "Low");
        assert_eq!(
            short_path(Some("/home/me/work"), Some("/home/me")),
            "~/work"
        );
        assert_eq!(short_path(Some("/opt/work"), Some("/home/me")), "/opt/work");
        assert_eq!(short_path(None, Some("/home/me")), "No project");
    }

    #[test]
    fn relative_times_use_the_page_thresholds() {
        let now = 10_000_000.0;
        assert_eq!(when_bucket(now, now), When::Now);
        assert_eq!(when_bucket(now, now - 89.0), When::Now);
        assert_eq!(when_bucket(now, now - 90.0), When::Minutes(2));
        assert_eq!(when_bucket(now, now - 1800.0), When::Minutes(30));
        assert_eq!(when_bucket(now, now - 7200.0), When::Hours(2));
        assert_eq!(when_bucket(now, now - 2.0 * 86400.0), When::Days(2));
        assert_eq!(when_bucket(now, now - 8.0 * 86400.0), When::Date);
        assert_eq!(when_bucket(now, now + 5.0), When::Now);
    }

    #[test]
    fn scrolling_up_lets_go_until_the_bottom_brings_following_back() {
        let up = follow(100.0, 300.0, 40.0, true, true);
        assert!(!up.stuck && up.unseen);
        let bottom = follow(300.0, 300.0, 4.0, false, true);
        assert!(bottom.stuck && !bottom.unseen);
        let upward_near_bottom = follow(100.0, 300.0, 4.0, false, true);
        assert!(upward_near_bottom.stuck && upward_near_bottom.unseen);
        let down = follow(310.0, 300.0, 500.0, false, true);
        assert!(!down.stuck && down.unseen);
        let arrives = follow(310.0, 300.0, 10.0, false, true);
        assert!(arrives.stuck && !arrives.unseen);
    }

    #[test]
    fn the_latest_chip_speaks_only_when_it_has_something_to_say() {
        assert!(latest_hidden(true, 139.0, true));
        assert!(!latest_hidden(true, 141.0, true));
        assert!(!latest_hidden(false, 900.0, true));
        assert!(latest_hidden(false, 0.0, false));
        assert_eq!(latest_label(true), "New content · Back to latest ↓");
        assert_eq!(latest_label(false), "Back to latest ↓");
    }

    #[test]
    fn a_drawer_stays_inside_a_narrow_window() {
        assert_eq!(panel_limit(true, 900.0, 1500.0), 900.0);
        assert_eq!(panel_limit(true, 900.0, 800.0), 450.0);
        assert_eq!(panel_limit(false, 420.0, 800.0), 420.0);
        assert_eq!(panel_clamp(1000.0, 340.0, 450.0), 450.0);
        assert_eq!(panel_clamp(100.0, 340.0, 450.0), 340.0);
        assert_eq!(panel_default(true), 500.0);
        assert_eq!(panel_default(false), 264.0);
        assert_eq!(
            panel_key("ArrowLeft", 264.0, 210.0, 420.0, 1.0),
            Some(244.0)
        );
        assert_eq!(
            panel_key("ArrowRight", 264.0, 210.0, 420.0, -1.0),
            Some(244.0)
        );
        assert_eq!(panel_key("Home", 500.0, 340.0, 900.0, -1.0), Some(340.0));
        assert_eq!(panel_key("End", 500.0, 340.0, 900.0, -1.0), Some(900.0));
        assert_eq!(panel_key("PageUp", 500.0, 340.0, 900.0, -1.0), None);
    }

    #[test]
    fn a_diagnostics_detail_is_clipped_not_rewrapped() {
        let long = "x".repeat(DIAG_DETAIL_LIMIT + 20);
        assert_eq!(diag_detail(&long).chars().count(), DIAG_DETAIL_LIMIT);
        assert_eq!(diag_detail("short"), "short");
    }
}
