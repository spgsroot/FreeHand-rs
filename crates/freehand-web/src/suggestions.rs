//! The opt-in next-question suggestion, ported from `src/freehand/web/suggestions.js`.
//!
//! A suggestion is a paid model call for one finished turn. The page debounces it, drops it when the composer is
//! not empty or a menu is open, cancels it when the person edits or leaves, and keeps a finished result in the
//! server's per-session cache for the return visit. Acceptance writes the draft only; nothing here sends a message.
//!
//! [`Suggestions`] is the DOM-free state and race rules. [`crate::suggestions_wasm`] reads the page, owns timers,
//! carries out the requests and writes the hint. A failed request is never retried: it may already have been billed.

/// How long the page waits after the conversation settles before asking.
pub const DEBOUNCE_MS: u32 = 250;

/// The page state a decision reads at the moment it is taken.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct View {
    pub session: Option<String>,
    pub turn: Option<String>,
    pub enabled: bool,
    pub at_work: bool,
    pub popup_items: usize,
    pub file_pending: bool,
    pub empty: bool,
    pub attachments: bool,
}

/// One answer from the server, or from its cached copy.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Answer {
    pub turn: String,
    pub status: String,
    pub text: String,
}

/// What the adapter must do; the model itself touches no DOM and opens no connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    Hide,
    Show(String),
    Request {
        session: String,
        turn: String,
        token: u64,
    },
    Cancel {
        session: String,
        turn: String,
    },
    SetInput(String),
}

#[derive(Clone, Debug)]
struct Job {
    session: String,
    turn: String,
    token: u64,
    text: Option<String>,
    accepted: bool,
    dismissed: bool,
    requested: bool,
}

/// The suggestion job for the open session and one debounce timer generation.
#[derive(Debug, Default)]
pub struct Suggestions {
    job: Option<Job>,
    navigating: bool,
    shown: bool,
    armed: Option<u64>,
    sequence: u64,
}

impl Suggestions {
    pub fn new() -> Suggestions {
        Suggestions::default()
    }

    /// The token of the debounce timer that is waiting, for the adapter to arm.
    pub fn armed(&self) -> Option<u64> {
        self.armed
    }

    pub fn shown(&self) -> bool {
        self.shown
    }

    /// A state change: decide whether the hint stays, comes back or is dismissed.
    pub fn sync(&mut self, view: &View) -> Vec<Effect> {
        if self.navigating {
            return Vec::new();
        }
        if !eligible(view) {
            return if self.restorable(view) {
                vec![self.hide()]
            } else {
                self.cancel(view)
            };
        }
        if self.same_turn(view) {
            if self.restorable(view)
                && let Some(job) = &self.job
                && let Some(text) = &job.text
            {
                let answer = Answer {
                    turn: job.turn.clone(),
                    status: "ready".to_owned(),
                    text: text.clone(),
                };
                return self.deliver(job.token, view, &answer);
            }
            return Vec::new();
        }
        let effects = self.cancel(view);
        self.sequence += 1;
        self.armed = Some(self.sequence);
        self.job = Some(Job {
            session: view.session.clone().unwrap_or_default(),
            turn: view.turn.clone().unwrap_or_default(),
            token: self.sequence,
            text: None,
            accepted: false,
            dismissed: false,
            requested: false,
        });
        effects
    }

    /// The debounce elapsed: ask once when the job still belongs to the page that armed it.
    pub fn fire(&mut self, token: u64, view: &View) -> Vec<Effect> {
        if self.armed != Some(token) {
            return Vec::new();
        }
        self.armed = None;
        if !self.matches(view) {
            return Vec::new();
        }
        let Some(job) = self.job.as_mut() else {
            return Vec::new();
        };
        if job.token != token || job.dismissed {
            return Vec::new();
        }
        job.requested = true;
        vec![Effect::Request {
            session: job.session.clone(),
            turn: job.turn.clone(),
            token,
        }]
    }

    /// A response for the timer that started it; an answer for another job or turn is stale.
    pub fn deliver(&mut self, token: u64, view: &View, answer: &Answer) -> Vec<Effect> {
        if self.job.as_ref().is_none_or(|job| job.token != token) {
            return Vec::new();
        }
        if !self.matches(view) {
            return Vec::new();
        }
        let Some(job) = self.job.as_mut() else {
            return Vec::new();
        };
        if job.dismissed || answer.turn != job.turn {
            return Vec::new();
        }
        if answer.status != "ready" || answer.text.is_empty() {
            return Vec::new();
        }
        job.text = Some(answer.text.clone());
        self.shown = true;
        vec![Effect::Show(answer.text.clone())]
    }

    /// A pushed result for the job the page is showing.
    pub fn display(&mut self, view: &View, answer: &Answer) -> Vec<Effect> {
        let Some(token) = self.job.as_ref().map(|job| job.token) else {
            return Vec::new();
        };
        self.deliver(token, view, answer)
    }

    /// Hides the hint and dismisses the job; a requested run is cancelled on the server too.
    pub fn cancel(&mut self, _view: &View) -> Vec<Effect> {
        let mut effects = vec![self.hide()];
        let Some(job) = self.job.as_mut() else {
            return effects;
        };
        if job.dismissed {
            return effects;
        }
        job.dismissed = true;
        self.armed = None;
        if job.requested {
            effects.push(Effect::Cancel {
                session: job.session.clone(),
                turn: job.turn.clone(),
            });
        }
        effects
    }

    /// The person edited the composer: hide an accepted draft suggestion, otherwise dismiss.
    pub fn editing(&mut self, view: &View) -> Vec<Effect> {
        if self.restorable(view) {
            vec![self.hide()]
        } else {
            self.cancel(view)
        }
    }

    /// A draft moved between sessions or was saved: bring an accepted suggestion back when it still fits.
    pub fn draft_changed(&mut self, view: &View) -> Vec<Effect> {
        if self.restorable(view) {
            if eligible(view) {
                self.restore(view)
            } else {
                vec![self.hide()]
            }
        } else if !view.empty {
            self.cancel(view)
        } else {
            Vec::new()
        }
    }

    /// Take the hint into the draft and hide it. Never sends: the sent flag is not touched.
    pub fn accept(&mut self, view: &View) -> Option<Vec<Effect>> {
        if !self.shown {
            return None;
        }
        let (text, dismissed) = {
            let job = self.job.as_ref()?;
            (job.text.clone()?, job.dismissed)
        };
        if dismissed || !self.matches(view) {
            return None;
        }
        if let Some(job) = self.job.as_mut() {
            job.accepted = true;
        }
        self.shown = false;
        Some(vec![Effect::Hide, Effect::SetInput(text)])
    }

    /// Leaving the page is not dismissal: a paid result stays for the return visit.
    pub fn leave(&mut self, view: &View) -> Vec<Effect> {
        self.navigating = true;
        let mut effects = vec![self.hide()];
        let unrequested = self.job.as_ref().is_none_or(|job| job.text.is_none());
        if unrequested {
            effects.extend(self.cancel(view));
        }
        self.armed = None;
        self.job = None;
        effects
    }

    pub fn resume(&mut self, view: &View) -> Vec<Effect> {
        self.navigating = false;
        self.sync(view)
    }

    fn restore(&mut self, view: &View) -> Vec<Effect> {
        let Some(job) = &self.job else {
            return Vec::new();
        };
        let Some(text) = &job.text else {
            return Vec::new();
        };
        let answer = Answer {
            turn: job.turn.clone(),
            status: "ready".to_owned(),
            text: text.clone(),
        };
        self.deliver(job.token, view, &answer)
    }

    fn hide(&mut self) -> Effect {
        self.shown = false;
        Effect::Hide
    }

    fn same_turn(&self, view: &View) -> bool {
        let Some(job) = &self.job else {
            return false;
        };
        job.session == view.session.as_deref().unwrap_or("")
            && job.turn == view.turn.as_deref().unwrap_or("")
    }

    fn current(&self, view: &View) -> bool {
        self.same_turn(view) && view.enabled && !view.at_work
    }

    fn restorable(&self, view: &View) -> bool {
        self.job
            .as_ref()
            .is_some_and(|job| job.accepted && !job.dismissed)
            && self.current(view)
            && !view.attachments
    }

    fn matches(&self, view: &View) -> bool {
        self.current(view) && eligible(view)
    }
}

fn eligible(view: &View) -> bool {
    view.session.is_some()
        && view.enabled
        && view.turn.is_some()
        && !view.at_work
        && view.popup_items == 0
        && !view.file_pending
        && view.empty
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(turn: &str) -> View {
        View {
            session: Some("session".to_owned()),
            turn: Some(turn.to_owned()),
            enabled: true,
            empty: true,
            ..View::default()
        }
    }

    fn ready(turn: &str, text: &str) -> Answer {
        Answer {
            turn: turn.to_owned(),
            status: "ready".to_owned(),
            text: text.to_owned(),
        }
    }

    fn request(effects: &[Effect]) -> Option<(&str, &str)> {
        effects.iter().find_map(|effect| match effect {
            Effect::Request { session, turn, .. } => Some((session.as_str(), turn.as_str())),
            _ => None,
        })
    }

    fn shown(effects: &[Effect]) -> Option<&str> {
        effects.iter().find_map(|effect| match effect {
            Effect::Show(text) => Some(text.as_str()),
            _ => None,
        })
    }

    fn take_input(effects: &[Effect]) -> Option<&str> {
        effects.iter().find_map(|effect| match effect {
            Effect::SetInput(text) => Some(text.as_str()),
            _ => None,
        })
    }

    #[test]
    fn waits_for_the_debounce_then_asks_once() {
        let mut suggestions = Suggestions::new();
        let view = view("turn-one");
        assert_eq!(suggestions.sync(&view), vec![Effect::Hide]);
        let token = suggestions.armed().expect("a debounce timer");
        let effects = suggestions.fire(token, &view);
        assert_eq!(request(&effects), Some(("session", "turn-one")));
        assert!(suggestions.armed().is_none());
        assert!(suggestions.fire(token, &view).is_empty());
    }

    #[test]
    fn ignores_the_answer_of_another_turn() {
        let mut suggestions = Suggestions::new();
        let first = view("turn-one");
        suggestions.sync(&first);
        let token = suggestions.armed().expect("a debounce timer");
        suggestions.fire(token, &first);
        let stale = suggestions.deliver(token, &view("turn-two"), &ready("turn-one", "stale"));
        assert!(stale.is_empty());
        assert!(!suggestions.shown());
    }

    #[test]
    fn ignores_an_answer_after_leaving_and_resuming() {
        let mut suggestions = Suggestions::new();
        let page = view("turn-one");
        suggestions.sync(&page);
        let token = suggestions.armed().expect("a debounce timer");
        suggestions.fire(token, &page);
        suggestions.leave(&page);
        assert!(!suggestions.shown());
        let resumed = suggestions.resume(&page);
        assert_eq!(resumed, vec![Effect::Hide]);
        let second = suggestions.armed().expect("a fresh debounce timer");
        assert_ne!(second, token);
        let late = suggestions.deliver(token, &page, &ready("turn-one", "late"));
        assert!(late.is_empty());
        let mut effects = suggestions.fire(second, &page);
        assert_eq!(request(&effects), Some(("session", "turn-one")));
        effects = suggestions.deliver(second, &page, &ready("turn-one", "cached"));
        assert_eq!(shown(&effects), Some("cached"));
    }

    #[test]
    fn cancelling_before_the_request_stops_the_turn_for_good() {
        let mut suggestions = Suggestions::new();
        let page = view("turn-one");
        suggestions.sync(&page);
        let effects = suggestions.cancel(&page);
        assert!(effects.contains(&Effect::Hide));
        assert!(suggestions.armed().is_none());
        assert!(suggestions.sync(&page).is_empty());
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, Effect::Cancel { .. }))
        );
    }

    #[test]
    fn cancelling_after_the_request_tells_the_server_once() {
        let mut suggestions = Suggestions::new();
        let page = view("turn-one");
        suggestions.sync(&page);
        let token = suggestions.armed().expect("a debounce timer");
        suggestions.fire(token, &page);
        let effects = suggestions.cancel(&page);
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, Effect::Cancel { session, turn }
            if session == "session" && turn == "turn-one"))
        );
        let again = suggestions.cancel(&page);
        assert!(
            !again
                .iter()
                .any(|effect| matches!(effect, Effect::Cancel { .. }))
        );
    }

    #[test]
    fn acceptance_only_writes_the_draft() {
        let mut suggestions = Suggestions::new();
        let page = view("turn-one");
        suggestions.sync(&page);
        let token = suggestions.armed().expect("a debounce timer");
        suggestions.fire(token, &page);
        suggestions.deliver(token, &page, &ready("turn-one", "Next step?"));
        let effects = suggestions.accept(&page).expect("the hint is visible");
        assert_eq!(take_input(&effects), Some("Next step?"));
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, Effect::Request { .. }))
        );
        assert!(!suggestions.shown());
        assert!(suggestions.accept(&page).is_none());
    }

    #[test]
    fn a_draft_change_restores_the_accepted_suggestion_without_asking_again() {
        let mut suggestions = Suggestions::new();
        let page = view("turn-one");
        suggestions.sync(&page);
        let token = suggestions.armed().expect("a debounce timer");
        suggestions.fire(token, &page);
        suggestions.deliver(token, &page, &ready("turn-one", "Next step?"));
        suggestions.accept(&page).expect("the hint is visible");
        let effects = suggestions.draft_changed(&page);
        assert_eq!(shown(&effects), Some("Next step?"));
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, Effect::Request { .. }))
        );

        let mut attached = page.clone();
        attached.attachments = true;
        attached.empty = false;
        let hidden = suggestions.draft_changed(&attached);
        assert!(hidden.contains(&Effect::Hide));
        assert!(!suggestions.shown());
    }

    #[test]
    fn typed_text_cancels_the_pending_suggestion() {
        let mut suggestions = Suggestions::new();
        let page = view("turn-one");
        suggestions.sync(&page);
        let token = suggestions.armed().expect("a debounce timer");
        suggestions.fire(token, &page);
        suggestions.deliver(token, &page, &ready("turn-one", "Next step?"));
        let mut typed = page.clone();
        typed.empty = false;
        let effects = suggestions.draft_changed(&typed);
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, Effect::Cancel { .. }))
        );
        assert!(!suggestions.shown());
    }

    #[test]
    fn a_failed_answer_is_not_retried() {
        let mut suggestions = Suggestions::new();
        let page = view("turn-one");
        suggestions.sync(&page);
        let token = suggestions.armed().expect("a debounce timer");
        suggestions.fire(token, &page);
        let failed = Answer {
            turn: "turn-one".to_owned(),
            status: "failed".to_owned(),
            text: String::new(),
        };
        assert!(suggestions.deliver(token, &page, &failed).is_empty());
        assert!(suggestions.sync(&page).is_empty());
        assert!(suggestions.armed().is_none());
        assert!(!suggestions.shown());
    }

    #[test]
    fn navigation_keeps_a_paid_result_for_the_return_visit() {
        let mut suggestions = Suggestions::new();
        let page = view("turn-one");
        suggestions.sync(&page);
        let token = suggestions.armed().expect("a debounce timer");
        suggestions.fire(token, &page);
        suggestions.deliver(token, &page, &ready("turn-one", "Next step?"));
        let leaving = suggestions.leave(&page);
        assert!(
            !leaving
                .iter()
                .any(|effect| matches!(effect, Effect::Cancel { .. }))
        );
        let resumed = suggestions.resume(&page);
        assert_eq!(resumed, vec![Effect::Hide]);
        let cached = suggestions
            .armed()
            .expect("the return visit asks the cache");
        let mut effects = suggestions.fire(cached, &page);
        assert_eq!(request(&effects), Some(("session", "turn-one")));
        effects = suggestions.deliver(cached, &page, &ready("turn-one", "Next step?"));
        assert_eq!(shown(&effects), Some("Next step?"));
    }

    #[test]
    fn a_menu_or_pending_file_blocks_the_question() {
        let mut suggestions = Suggestions::new();
        let mut page = view("turn-one");
        page.popup_items = 1;
        assert_eq!(suggestions.sync(&page), vec![Effect::Hide]);
        assert!(suggestions.armed().is_none());
        page.popup_items = 0;
        page.file_pending = true;
        assert_eq!(suggestions.sync(&page), vec![Effect::Hide]);
        assert!(suggestions.armed().is_none());
    }

    #[test]
    fn leaving_before_an_answer_cancels_the_request() {
        let mut suggestions = Suggestions::new();
        let page = view("turn-one");
        suggestions.sync(&page);
        let token = suggestions.armed().expect("a debounce timer");
        suggestions.fire(token, &page);
        let effects = suggestions.leave(&page);
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, Effect::Cancel { .. }))
        );
        assert!(suggestions.armed().is_none());
    }
}
