use std::time::{Duration, Instant};

pub const PROMPT: &str = "
## Progress updates
Before your first tool call, state in one sentence what you are about to do. While working, give short updates at
key moments: when you find something, change direction, or hit a blocker. Brief is good; silent is not. One sentence
per update is almost always enough. Use the person's language.
Share useful findings, decisions and next steps, not your internal deliberation. Group related operations into one
update rather than narrating each tool call. Do not invent progress or repeat an update when nothing has changed.
Before a lengthy operation, briefly say what you are doing and why. If work remains, include your update with the
next tool call in the same response: a reply without a tool call ends your turn. Finish with the result, not a promise
to keep working.
";

pub const REMINDER: &str = concat!(
    "[harness] The user hasn't heard from you in a while. As you continue, keep them updated when there's ",
    "something to tell: a finding, a change of plan, or a blocker. One short sentence is enough; don't ",
    "narrate internal deliberation or invent progress. If work remains, include the update with your next ",
    "tool call in the same response.",
);

const SILENT_RESPONSES: u8 = 5;
const SILENT_TIME: Duration = Duration::from_secs(60);
const MAX_REMINDERS: u8 = 3;

/// One user turn's silence budget. Updates can only accompany requests the caller already needs.
pub struct Reminder {
    since: Instant,
    silent: u8,
    sent: u8,
}

impl Reminder {
    pub fn new(now: Instant) -> Self {
        Self {
            since: now,
            silent: 0,
            sent: 0,
        }
    }

    pub fn observe(&mut self, text: &str, now: Instant) {
        if text
            .trim_matches(|ch: char| ch.is_whitespace() || ('\x1c'..='\x1f').contains(&ch))
            .is_empty()
        {
            self.silent = self.silent.saturating_add(1);
        } else {
            *self = Self::new(now);
        }
    }

    pub fn note(&mut self, now: Instant) -> Option<&'static str> {
        if self.silent == 0 || self.sent >= MAX_REMINDERS {
            return None;
        }
        if self.silent < SILENT_RESPONSES && now.duration_since(self.since) < SILENT_TIME {
            return None;
        }
        self.sent += 1;
        self.silent = 0;
        self.since = now;
        Some(REMINDER)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_can_carry_at_most_three_reminders_until_the_model_updates_the_user() {
        let origin = Instant::now();
        let mut reminder = Reminder::new(origin);
        let now = origin + Duration::from_secs(60);
        assert_eq!(reminder.note(now), None);
        reminder.observe(" \u{2003}\x1c", now);
        assert_eq!(reminder.note(now), Some(REMINDER));
        assert_eq!(reminder.note(now), None);

        for _ in 0..2 {
            for _ in 0..4 {
                reminder.observe("", now);
                assert_eq!(reminder.note(now), None);
            }
            reminder.observe("", now);
            assert_eq!(reminder.note(now), Some(REMINDER));
        }
        let later = now + Duration::from_secs(120);
        reminder.observe("", later);
        assert_eq!(reminder.note(later), None);

        reminder.observe("Found the cause.", later);
        reminder.observe("", later);
        assert_eq!(reminder.note(later + Duration::from_secs(59)), None);
        assert_eq!(
            reminder.note(later + Duration::from_secs(60)),
            Some(REMINDER)
        );
    }
}
