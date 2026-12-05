//! Where a finished turn's notice goes: an unread toast, a system notification, or only the dock's
//! attention request. The page performs the chosen platform call.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Input {
    #[serde(default)]
    pub away: bool,
    #[serde(default)]
    pub current: bool,
    #[serde(default)]
    pub system: bool,
    #[serde(default)]
    pub desktop_attention: bool,
    #[serde(default)]
    pub desktop_notify: bool,
    #[serde(default)]
    pub permission: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Route {
    pub attention: bool,
    pub toast: bool,
    pub system: bool,
}

pub fn route(input: &Input) -> Route {
    let attention = input.away && input.desktop_attention;
    if !input.system {
        return Route {
            attention,
            ..Route::default()
        };
    }
    if input.away {
        Route {
            attention,
            toast: false,
            system: input.desktop_notify || input.permission,
        }
    } else {
        Route {
            attention,
            toast: !input.current,
            system: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn away_prefers_system_and_keeps_attention_separate() {
        let route = route(&Input {
            away: true,
            system: true,
            desktop_attention: true,
            desktop_notify: true,
            ..Input::default()
        });
        assert!(route.attention && route.system && !route.toast);
    }

    #[test]
    fn in_sight_only_an_older_session_toasts() {
        assert!(
            route(&Input {
                system: true,
                desktop_notify: true,
                ..Input::default()
            })
            .toast
        );
        assert!(
            !route(&Input {
                system: true,
                current: true,
                desktop_notify: true,
                ..Input::default()
            })
            .toast
        );
    }

    #[test]
    fn notifications_off_leaves_only_the_attention_request() {
        let route = route(&Input {
            away: true,
            desktop_attention: true,
            permission: true,
            ..Input::default()
        });
        assert!(route.attention && !route.system && !route.toast);
    }
}
