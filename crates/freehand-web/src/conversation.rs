//! The conversation transcript and its timeline rail, ported from the page's `app.js` conversation
//! sections and `timeline.js`.
//!
//! [`Conversation`] is the DOM-free reducer: it replays a session's snapshot history and then applies live
//! server events, folding a turn's work into one collapsed group while leaving the turn's last reply in
//! sight. [`Timeline`] is the rail's view state: which user turns exist, how many marks the room allows,
//! which one is current, and what a hover preview says.
//!
//! The wasm half draws both into the page's existing classes (`#log > .you`, `.say`, `details.turn`,
//! `details.work.cmds`, `details.step`, `nav.timeline`). Every string from a message, tool call, command or
//! error is written as a text node or an attribute, never as HTML. Markdown stays a separate product port:
//! [`Markup`] is the typed boundary it can implement without manufacturing an HTML string.
//!
//! Event order is the page's order: items carry a sequence number, a turn folds only what stood between its
//! message and its last reply, and queued messages split a turn without themselves entering the fold.

pub const EXCERPT_MAX: usize = 240;
pub const OUTPUT_KEEP: usize = 6000;
pub const DOT: i32 = 10;
pub const BAR: i32 = 16;
pub const REACH: i32 = 168;

/// A tool call's arguments. Bash is the only tool whose arguments the page shows structurally; every other
/// tool shows the JSON its host serialized.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Args {
    Bash {
        command: String,
        description: String,
    },
    Raw(String),
}

impl Args {
    pub fn bash(command: impl Into<String>) -> Self {
        Args::Bash {
            command: command.into(),
            description: String::new(),
        }
    }

    pub fn described(command: impl Into<String>, description: impl Into<String>) -> Self {
        Args::Bash {
            command: command.into(),
            description: description.into(),
        }
    }

    pub fn raw(json: impl Into<String>) -> Self {
        Args::Raw(json.into())
    }
}

/// One server event, typed as the page's `showEvent` sees it.
///
/// Timestamps are the journal's seconds, as `control.history` serializes them; the page multiplies them by
/// a thousand. Live events that carry no timestamp are placed at the caller's `now` by [`Conversation::apply`].
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    User {
        n: Option<usize>,
        at: Option<i64>,
        text: String,
        queued: bool,
        images: usize,
        pics: Vec<String>,
    },
    Assistant {
        at: Option<i64>,
        text: String,
        cut: bool,
    },
    Text {
        delta: String,
    },
    BlockEnd,
    ModelCall,
    ToolStart {
        name: String,
        args: Args,
    },
    ToolOutput {
        delta: String,
    },
    ToolEnd {
        output: String,
        ok: bool,
        status: String,
    },
    Tool {
        name: String,
        args: Args,
        output: String,
        ok: bool,
        status: String,
        done: bool,
    },
    ContextEdit {
        you: bool,
        viewed: bool,
        note: String,
    },
    Shared {
        text: String,
    },
    Finish {
        at: Option<i64>,
        summary: String,
    },
    Compaction {
        note: String,
    },
    Interrupt {
        at: Option<i64>,
    },
    TurnEnd {
        at: Option<i64>,
        status: String,
        summary: String,
        kept: Option<bool>,
    },
    Changes {
        files: usize,
        added: i64,
        deleted: i64,
        commit: Option<String>,
        to: Option<String>,
    },
    Shell {
        command: String,
        output: String,
        rc: i32,
        shared: bool,
    },
}

impl Event {
    fn at_ms(&self) -> Option<i64> {
        let at = match self {
            Event::User { at, .. }
            | Event::Assistant { at, .. }
            | Event::Finish { at, .. }
            | Event::Interrupt { at }
            | Event::TurnEnd { at, .. } => *at,
            _ => None,
        }?;
        Some(at.saturating_mul(1000))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SayKind {
    Normal,
    Finish,
    Cut,
}

#[derive(Clone, Debug, PartialEq)]
pub struct User {
    pub n: Option<usize>,
    pub at_ms: i64,
    pub text: String,
    pub queued: bool,
    pub images: usize,
    pub pics: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Say {
    pub text: String,
    pub kind: SayKind,
    pub streaming: bool,
    pub final_turn: bool,
    pub ended_ms: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Turn {
    pub live: bool,
    /// "Worked for 4s", "Worked", or the live model status ("Working").
    pub label: String,
    /// Whole seconds this turn has taken, for the live `took` cell.
    pub seconds: i64,
    pub failed: usize,
    pub stopped: usize,
    pub body: Vec<Item>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Work {
    pub live: bool,
    pub cmds: bool,
    pub mine: bool,
    pub plain: bool,
    pub steps: Vec<Item>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tool {
    pub name: String,
    /// The cleaned bash `description`; only bash gives a card a human title.
    pub description: String,
    /// The exact bash source, never abbreviated, shown when the card is open.
    pub command: String,
    /// Serialized arguments for a non-bash tool, shown after its name.
    pub args: String,
    pub status: String,
    pub output: String,
    pub running: bool,
    pub ok: Option<bool>,
    pub done: bool,
    pub stopped: bool,
    pub failed: bool,
    pub open: bool,
    pub shell: bool,
    pub shared: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Context {
    pub what: String,
    pub note: String,
    pub live: bool,
    pub you: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub text: String,
    pub viewed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Changes {
    pub files: usize,
    pub added: i64,
    pub deleted: i64,
    pub commit: Option<String>,
    pub to: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Receipt {
    pub text: String,
    pub error: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    User(User),
    Say(Say),
    Turn(Turn),
    Work(Work),
    Tool(Tool),
    Context(Context),
    Note(Note),
    Changes(Changes),
    Receipt(Receipt),
}

/// A node with the sequence number that keeps its place in the transcript.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub seq: u64,
    pub node: Node,
}

impl Item {
    pub fn is_work(&self) -> bool {
        match &self.node {
            Node::Work(work) => work.cmds && !work.mine,
            Node::Context(context) => !context.you,
            Node::Note(note) => note.viewed,
            _ => false,
        }
    }

    fn is_plain_note(&self) -> bool {
        matches!(&self.node, Node::Note(note) if !note.viewed)
            || matches!(self.node, Node::Changes(_))
    }
}

/// The transcript reducer. Snapshot replay and live events share one path; the difference is only whether an
/// event without a timestamp advances the clock.
#[derive(Clone, Debug, Default)]
pub struct Conversation {
    items: Vec<Item>,
    next_seq: u64,
    clock_ms: i64,
    turn_start_ms: i64,
    open_turn: bool,
    group_seq: Option<u64>,
    stream_seq: Option<u64>,
    editing_seq: Option<u64>,
    work_description: String,
    replaying: bool,
}

impl Conversation {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replays a session snapshot (the `history` array) and seals its last turn, as `drawHistory` does.
    pub fn replay(events: impl IntoIterator<Item = Event>) -> Self {
        let mut conversation = Conversation::new();
        conversation.replaying = true;
        for event in events {
            conversation.apply_event(event, None);
        }
        conversation.finish();
        conversation.replaying = false;
        conversation
    }

    /// Replays a snapshot that is still running: its last turn stays open for the live events.
    pub fn replay_open(events: impl IntoIterator<Item = Event>) -> Self {
        let mut conversation = Conversation::new();
        conversation.replaying = true;
        for event in events {
            conversation.apply_event(event, None);
        }
        conversation.replaying = false;
        conversation
    }

    /// Opens the running turn of a snapshot with no step of its own yet.
    pub fn begin_live(&mut self) {
        if !self.open_turn {
            self.open_turn = true;
            self.turn_start_ms = self.clock_ms;
        }
        self.ensure_live();
    }

    /// Applies one live event; `now_ms` places events that carry no timestamp.
    pub fn apply(&mut self, event: Event, now_ms: i64) {
        self.replaying = false;
        self.apply_event(event, Some(now_ms));
    }

    /// The ordered, already folded transcript.
    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// The person's messages, in order, as the timeline rail navigates them.
    pub fn turns(&self) -> Vec<TurnInfo> {
        let mut turns = Vec::new();
        for item in &self.items {
            if let Node::User(user) = &item.node
                && !user.queued
            {
                turns.push(TurnInfo {
                    text: excerpt(&user.text),
                    at_ms: user.at_ms,
                });
            }
        }
        turns
    }

    pub fn timeline(&self) -> Timeline {
        Timeline::new(self.turns())
    }

    /// Seals the running turn, as opening a finished snapshot or a turn's end does.
    pub fn finish(&mut self) {
        self.close_stream();
        self.end_group();
        self.clear_editing();
        if self.open_turn {
            self.fold_turn(self.clock_ms);
        }
    }

    fn apply_event(&mut self, event: Event, now_ms: Option<i64>) {
        let before = self.clock_ms;
        if let Some(at) = event.at_ms() {
            self.clock_ms = at;
        } else if let Some(now) = now_ms {
            self.clock_ms = now;
        }
        if self.editing_seq.is_some()
            && !matches!(
                event,
                Event::ToolOutput { .. } | Event::ToolEnd { .. } | Event::ContextEdit { .. }
            )
        {
            self.clear_editing();
        }

        match event {
            Event::User {
                n,
                text,
                queued,
                images,
                pics,
                ..
            } => {
                self.close_stream();
                self.end_group();
                if !queued {
                    if self.open_turn {
                        self.fold_turn(before);
                    }
                    self.open_turn = true;
                    self.turn_start_ms = self.clock_ms;
                    self.work_description.clear();
                } else {
                    self.open_turn = true;
                }
                self.push_top(Node::User(User {
                    n,
                    at_ms: self.clock_ms,
                    text,
                    queued,
                    images,
                    pics,
                }));
            }
            Event::Assistant { text, cut, .. } => {
                self.close_stream();
                self.end_group();
                self.push_top(Node::Say(Say {
                    text,
                    kind: if cut { SayKind::Cut } else { SayKind::Normal },
                    streaming: false,
                    final_turn: false,
                    ended_ms: 0,
                }));
            }
            Event::Text { delta } => {
                if let Some(seq) = self.stream_seq {
                    if let Some(say) = self.say_mut(seq) {
                        say.text.push_str(&delta);
                        say.streaming = true;
                    } else {
                        self.stream_seq = None;
                    }
                }
                if self.stream_seq.is_none() {
                    self.end_group();
                    let seq = self.push_top(Node::Say(Say {
                        text: delta,
                        kind: SayKind::Normal,
                        streaming: true,
                        final_turn: false,
                        ended_ms: 0,
                    }));
                    self.stream_seq = Some(seq);
                }
            }
            Event::BlockEnd => self.pause_stream(),
            Event::ModelCall => {
                self.close_stream();
                self.ensure_live();
            }
            Event::ToolStart { name, args } => {
                self.close_stream();
                self.ensure_live();
                let seq = self.ensure_group();
                let tool = tool_from_start(&name, args);
                if !tool.description.is_empty() {
                    self.work_description = tool.description.clone();
                }
                self.push_step(seq, Node::Tool(tool));
                let editing = matches!(&self.current_tool(), Some(tool)
                    if tool.name == "bash" && tool.command.contains("transcript.json"));
                if editing {
                    self.end_group();
                    let seq = self.push_top(Node::Context(Context {
                        what: "The model is editing its context".to_owned(),
                        note: String::new(),
                        live: true,
                        you: false,
                    }));
                    self.editing_seq = Some(seq);
                }
                self.fold_live();
            }
            Event::ToolOutput { delta } => {
                if let Some(tool) = self.current_tool_mut() {
                    tool.output.push_str(&delta);
                    truncate_tail(&mut tool.output, OUTPUT_KEEP);
                }
            }
            Event::ToolEnd { output, ok, status } => {
                if let Some(tool) = self.current_tool_mut() {
                    end_tool(tool, &output, Some(ok), &status, true);
                }
                self.fold_live();
            }
            Event::Tool {
                name,
                args,
                output,
                ok,
                status,
                done,
            } => {
                self.close_stream();
                if !done {
                    self.ensure_live();
                }
                let seq = self.ensure_group();
                let mut tool = tool_from_start(&name, args);
                if !tool.description.is_empty() {
                    self.work_description = tool.description.clone();
                }
                end_tool(&mut tool, &output, Some(ok), &status, done);
                self.push_step(seq, Node::Tool(tool));
                self.fold_live();
            }
            Event::ContextEdit { you, viewed, note } => {
                self.close_stream();
                self.end_group();
                if viewed {
                    self.push_top(Node::Note(Note {
                        text: format!("The model looked at {note}"),
                        viewed: true,
                    }));
                    self.clear_editing();
                } else {
                    let context = Node::Context(Context {
                        what: if you {
                            "You edited the context".to_owned()
                        } else {
                            "The model edited its context".to_owned()
                        },
                        note,
                        live: false,
                        you,
                    });
                    let seq = self.editing_seq.take();
                    if let Some(seq) = seq {
                        if !self.replace_node(seq, context.clone()) {
                            self.push_top(context);
                        }
                    } else {
                        self.push_top(context);
                    }
                }
                self.fold_live();
            }
            Event::Shared { text } => {
                self.close_stream();
                self.end_group();
                self.push_top(Node::Note(Note {
                    text: format!("Shared with the model: {}", shared_line(&text)),
                    viewed: false,
                }));
            }
            Event::Finish { summary, .. } => {
                self.close_stream();
                self.end_group();
                if !summary.trim().is_empty() {
                    self.push_top(Node::Say(Say {
                        text: summary,
                        kind: SayKind::Finish,
                        streaming: false,
                        final_turn: false,
                        ended_ms: 0,
                    }));
                }
            }
            Event::Compaction { note } => {
                self.close_stream();
                self.end_group();
                self.push_top(Node::Note(Note {
                    text: note,
                    viewed: false,
                }));
            }
            Event::Interrupt { .. } => {
                self.close_stream();
                self.end_group();
                self.push_top(Node::Receipt(Receipt {
                    text: "Stopped".to_owned(),
                    error: false,
                }));
            }
            Event::Changes {
                files,
                added,
                deleted,
                commit,
                to,
            } => {
                self.close_stream();
                self.end_group();
                self.push_top(Node::Changes(Changes {
                    files,
                    added,
                    deleted,
                    commit,
                    to,
                }));
            }
            Event::Shell {
                command,
                output,
                rc,
                shared,
            } => {
                self.close_stream();
                let seq = self.ensure_group();
                let mut tool = tool_from_start("bash", Args::bash(command));
                tool.shell = true;
                tool.shared = shared;
                let status = if rc == 0 {
                    "you ran this".to_owned()
                } else {
                    format!("you ran this · exit {rc}")
                };
                end_tool(&mut tool, &output, Some(rc == 0), &status, true);
                tool.open = true;
                self.push_step(seq, Node::Tool(tool));
                if let Some(Node::Work(work)) = self.find_node_mut(seq) {
                    work.mine = true;
                }
                self.end_group();
            }
            Event::TurnEnd {
                status,
                summary,
                kept,
                ..
            } => {
                let cut = status == "interrupted" && self.stream_seq.is_some();
                self.close_stream();
                if cut {
                    if let Some(seq) = self.last_say_seq()
                        && let Some(say) = self.say_mut(seq)
                    {
                        say.kind = SayKind::Cut;
                    }
                    if let Some(seq) = self.last_say_seq() {
                        let note = if kept.unwrap_or(false) {
                            "Stopped mid-reply: the model has what it wrote so far."
                        } else {
                            "Stopped mid-reply: the model does not keep this part, and it is gone on a reload."
                        };
                        self.insert_after(
                            seq,
                            Node::Note(Note {
                                text: note.to_owned(),
                                viewed: false,
                            }),
                        );
                    }
                }
                self.end_group();
                if self.open_turn {
                    self.fold_turn(self.clock_ms);
                }
                let good = status == "replied" || status == "done";
                if !good {
                    let text = if summary.is_empty() {
                        ending(&status).to_owned()
                    } else {
                        summary
                    };
                    self.push_top(Node::Receipt(Receipt {
                        text,
                        error: status != "interrupted",
                    }));
                }
                self.work_description.clear();
            }
        }
        self.touch_live();
    }

    fn live_index(&self) -> Option<usize> {
        self.items
            .iter()
            .position(|item| matches!(&item.node, Node::Turn(turn) if turn.live))
    }

    fn live_label(&self) -> String {
        if self.work_description.is_empty() {
            "Working".to_owned()
        } else {
            self.work_description.clone()
        }
    }

    fn ensure_live(&mut self) {
        if !self.open_turn || self.live_index().is_some() {
            return;
        }
        let label = self.live_label();
        let seq = self.take_seq();
        self.items.push(Item {
            seq,
            node: Node::Turn(Turn {
                live: true,
                label,
                seconds: self.live_seconds(),
                failed: 0,
                stopped: 0,
                body: Vec::new(),
            }),
        });
    }

    fn live_seconds(&self) -> i64 {
        ((self.clock_ms - self.turn_start_ms) as f64 / 1000.0).round() as i64
    }

    fn touch_live(&mut self) {
        let seconds = self.live_seconds();
        let label = self.live_label();
        if let Some(index) = self.live_index()
            && let Node::Turn(turn) = &mut self.items[index].node
        {
            turn.seconds = seconds;
            turn.label = label;
            let (failed, stopped) = counts(&turn.body);
            turn.failed = failed;
            turn.stopped = stopped;
        }
    }

    fn take_seq(&mut self) -> u64 {
        self.next_seq += 1;
        self.next_seq
    }

    fn push_top(&mut self, node: Node) -> u64 {
        let seq = self.take_seq();
        let item = Item { seq, node };
        match self.live_index() {
            Some(index) => self.items.insert(index, item),
            None => self.items.push(item),
        }
        seq
    }

    fn insert_after(&mut self, seq: u64, node: Node) -> u64 {
        let new = self.take_seq();
        let at = self
            .items
            .iter()
            .position(|item| item.seq == seq)
            .map(|index| index + 1)
            .unwrap_or(self.items.len());
        self.items.insert(at, Item { seq: new, node });
        new
    }

    fn say_mut(&mut self, seq: u64) -> Option<&mut Say> {
        match self.find_node_mut(seq)? {
            Node::Say(say) => Some(say),
            _ => None,
        }
    }

    fn last_say_seq(&self) -> Option<u64> {
        self.items
            .iter()
            .rev()
            .find(|item| matches!(item.node, Node::Say(_)))
            .map(|item| item.seq)
    }

    fn pause_stream(&mut self) {
        if let Some(seq) = self.stream_seq
            && let Some(say) = self.say_mut(seq)
        {
            say.streaming = false;
        }
    }

    fn close_stream(&mut self) {
        self.pause_stream();
        self.stream_seq = None;
    }

    fn ensure_group(&mut self) -> u64 {
        if let Some(seq) = self.group_seq
            && self.find_node(seq).is_some()
        {
            return seq;
        }
        let seq = self.push_top(Node::Work(Work {
            live: true,
            cmds: false,
            mine: false,
            plain: false,
            steps: Vec::new(),
        }));
        self.group_seq = Some(seq);
        seq
    }

    fn push_step(&mut self, group: u64, node: Node) {
        let seq = self.take_seq();
        if let Some(Node::Work(work)) = self.find_node_mut(group) {
            work.cmds = true;
            work.live = true;
            work.plain = false;
            work.steps.push(Item { seq, node });
        }
    }

    fn end_group(&mut self) {
        let Some(seq) = self.group_seq.take() else {
            return;
        };
        if let Some(Node::Work(work)) = self.find_node_mut(seq) {
            work.live = false;
            work.plain = !work.cmds || work.mine;
        }
    }

    fn current_tool(&self) -> Option<&Tool> {
        let group = self.group_seq?;
        let Node::Work(work) = self.find_node(group)? else {
            return None;
        };
        work.steps.iter().rev().find_map(|item| match &item.node {
            Node::Tool(tool) if tool.running => Some(tool),
            _ => None,
        })
    }

    fn current_tool_mut(&mut self) -> Option<&mut Tool> {
        let group = self.group_seq?;
        let Node::Work(work) = self.find_node_mut(group)? else {
            return None;
        };
        work.steps
            .iter_mut()
            .rev()
            .find_map(|item| match &mut item.node {
                Node::Tool(tool) if tool.running => Some(tool),
                _ => None,
            })
    }

    fn fold_live(&mut self) {
        let Some(turn_index) = self.live_index() else {
            return;
        };
        let Some(user_index) = self.last_user_index() else {
            return;
        };
        let mut moved = Vec::new();
        let mut index = turn_index;
        while index > user_index + 1 {
            index -= 1;
            if self.items[index].is_work() {
                moved.push(self.items.remove(index));
            }
        }
        if moved.is_empty() {
            return;
        }
        let turn_index = self.live_index().unwrap_or(turn_index);
        if let Node::Turn(turn) = &mut self.items[turn_index].node {
            turn.body.extend(moved);
            turn.body.sort_by_key(|item| item.seq);
        }
    }

    fn last_user_index(&self) -> Option<usize> {
        self.items
            .iter()
            .rposition(|item| matches!(item.node, Node::User(_)))
    }

    fn clear_editing(&mut self) {
        if let Some(seq) = self.editing_seq.take() {
            self.remove_node(seq);
        }
    }

    /// Folds everything after the last non-queued message into one group per stretch between queued
    /// messages, keeping the final reply in sight.
    fn fold_turn(&mut self, end_ms: i64) {
        let Some(user_index) = self
            .items
            .iter()
            .rposition(|item| matches!(&item.node, Node::User(user) if !user.queued))
        else {
            if let Some(index) = self.live_index() {
                self.items.remove(index);
            }
            return;
        };
        let user_at = match &self.items[user_index].node {
            Node::User(user) => user.at_ms,
            _ => unreachable!(),
        };
        let (live, mut turn_seq) = match self.live_index() {
            Some(index) => match self.items.remove(index) {
                Item {
                    seq,
                    node: Node::Turn(turn),
                } => (turn.body, Some(seq)),
                _ => (Vec::new(), None),
            },
            None => (Vec::new(), None),
        };
        let start = user_index + 1;
        let mut all: Vec<Item> = self.items.drain(start..).collect();
        all.extend(live);
        all.sort_by_key(|item| item.seq);

        let mut segments: Vec<(Vec<Item>, i64)> = Vec::new();
        let mut current = Vec::new();
        let mut queued: Vec<Item> = Vec::new();
        for item in all {
            if matches!(&item.node, Node::User(user) if user.queued) {
                let at = match &item.node {
                    Node::User(user) => user.at_ms,
                    _ => end_ms,
                };
                segments.push((std::mem::take(&mut current), at));
                queued.push(item);
            } else {
                current.push(item);
            }
        }
        segments.push((current, end_ms));

        let last_segment = segments.len() - 1;
        let mut folded = Vec::new();
        for (index, (items, segment_end)) in segments.into_iter().enumerate() {
            let mut run = fold_run(items, user_at, segment_end, &mut turn_seq);
            if index == last_segment
                && let Some(item) = run
                    .iter_mut()
                    .rev()
                    .find(|item| matches!(item.node, Node::Say(_)))
                && let Node::Say(say) = &mut item.node
            {
                say.final_turn = true;
                say.ended_ms = end_ms;
            }
            folded.append(&mut run);
            if let Some(item) = queued.get(index) {
                let seq = item.seq;
                let node = item.node.clone();
                folded.push(Item { seq, node });
            }
        }
        self.items.extend(folded);
        self.group_seq = None;
        self.stream_seq = None;
        self.editing_seq = None;
        self.open_turn = false;
    }

    fn find_node(&self, seq: u64) -> Option<&Node> {
        find_node(&self.items, seq)
    }

    fn find_node_mut(&mut self, seq: u64) -> Option<&mut Node> {
        find_node_mut(&mut self.items, seq)
    }

    fn replace_node(&mut self, seq: u64, node: Node) -> bool {
        if let Some(found) = find_node_mut(&mut self.items, seq) {
            *found = node;
            true
        } else {
            false
        }
    }

    fn remove_node(&mut self, seq: u64) -> bool {
        remove_node(&mut self.items, seq)
    }
}

fn find_node(items: &[Item], seq: u64) -> Option<&Node> {
    for item in items {
        if item.seq == seq {
            return Some(&item.node);
        }
        let nested = match &item.node {
            Node::Turn(turn) => find_node(&turn.body, seq),
            Node::Work(work) => find_node(&work.steps, seq),
            _ => None,
        };
        if nested.is_some() {
            return nested;
        }
    }
    None
}

fn find_node_mut(items: &mut [Item], seq: u64) -> Option<&mut Node> {
    for item in items {
        if item.seq == seq {
            return Some(&mut item.node);
        }
        let nested = match &mut item.node {
            Node::Turn(turn) => find_node_mut(&mut turn.body, seq),
            Node::Work(work) => find_node_mut(&mut work.steps, seq),
            _ => None,
        };
        if nested.is_some() {
            return nested;
        }
    }
    None
}

fn remove_node(items: &mut Vec<Item>, seq: u64) -> bool {
    if let Some(index) = items.iter().position(|item| item.seq == seq) {
        items.remove(index);
        return true;
    }
    for item in items {
        let removed = match &mut item.node {
            Node::Turn(turn) => remove_node(&mut turn.body, seq),
            Node::Work(work) => remove_node(&mut work.steps, seq),
            _ => false,
        };
        if removed {
            return true;
        }
    }
    false
}

fn fold_run(items: Vec<Item>, user_at: i64, end_ms: i64, turn_seq: &mut Option<u64>) -> Vec<Item> {
    let work = items.iter().rposition(Item::is_work);
    let answer = items
        .iter()
        .rposition(|item| matches!(item.node, Node::Say(_)));
    let end = match (work, answer) {
        (Some(work), Some(answer)) if answer > work => answer,
        (Some(work), _) => work + 1,
        _ => 0,
    };
    let mut inside = Vec::new();
    let mut visible = Vec::new();
    for (index, item) in items.into_iter().enumerate() {
        if index < end {
            if item.is_plain_note() {
                visible.push(item);
            } else {
                inside.push(item);
            }
        } else {
            visible.push(item);
        }
    }
    let mut out = Vec::new();
    if !inside.is_empty() {
        let seq = turn_seq.take().unwrap_or(inside[0].seq);
        let took = (end_ms - user_at) as f64 / 1000.0;
        let label = if took >= 1.0 {
            format!("Worked for {}", duration(took))
        } else {
            "Worked".to_owned()
        };
        let seconds = took.round() as i64;
        let (failed, stopped) = counts(&inside);
        out.push(Item {
            seq,
            node: Node::Turn(Turn {
                live: false,
                label,
                seconds,
                failed,
                stopped,
                body: inside,
            }),
        });
    }
    out.extend(visible);
    out
}

fn counts(items: &[Item]) -> (usize, usize) {
    let mut failed = 0;
    let mut stopped = 0;
    for item in items {
        match &item.node {
            Node::Tool(tool) => {
                if tool.failed {
                    failed += 1;
                }
                if tool.stopped {
                    stopped += 1;
                }
            }
            Node::Turn(turn) => {
                let (f, s) = counts(&turn.body);
                failed += f;
                stopped += s;
            }
            Node::Work(work) => {
                let (f, s) = counts(&work.steps);
                failed += f;
                stopped += s;
            }
            _ => {}
        }
    }
    (failed, stopped)
}

fn tool_from_start(name: &str, args: Args) -> Tool {
    let (command, args_json, description) = match args {
        Args::Bash {
            command,
            description,
        } if name == "bash" => (command, String::new(), clean_description(&description)),
        Args::Bash { command, .. } => (command, String::new(), String::new()),
        Args::Raw(json) => (name.to_owned(), json, String::new()),
    };
    let open = description.is_empty();
    Tool {
        name: name.to_owned(),
        description,
        command,
        args: args_json,
        status: "running".to_owned(),
        output: String::new(),
        running: true,
        ok: None,
        done: false,
        stopped: false,
        failed: false,
        open,
        shell: false,
        shared: false,
    }
}

fn end_tool(tool: &mut Tool, output: &str, ok: Option<bool>, status: &str, done: bool) {
    tool.running = false;
    tool.done = done;
    tool.ok = ok;
    tool.status = status.to_owned();
    tool.stopped = status == "stopped";
    tool.failed = ok == Some(false) && !tool.stopped;
    tool.output = if output.is_empty() {
        if done {
            "(no output)".to_owned()
        } else {
            String::new()
        }
    } else {
        output.to_owned()
    };
    tool.open = ok == Some(false);
}

/// Cleans a bash description the way the page's `toolDescription` does: one line, at most 120 characters.
pub fn clean_description(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(120).collect()
}

/// The page's `duration`: whole seconds in the largest useful unit.
pub fn duration(seconds: f64) -> String {
    let seconds = seconds.round() as i64;
    if seconds >= 3600 {
        format!("{}h {}m", seconds / 3600, (seconds % 3600) / 60)
    } else if seconds >= 60 {
        format!("{}m {}s", seconds / 60, seconds % 60)
    } else {
        format!("{seconds}s")
    }
}

fn ending(status: &str) -> &'static str {
    match status {
        "interrupted" => "Stopped",
        "stopped_refusal" => {
            "The provider's safety classifier stopped this response; nothing from it was kept."
        }
        "context_full" => "The conversation no longer fits the model's context window.",
        "stopped_usage_limit" => "Usage limit reached.",
        "stopped_max_turns" => "Stopped at the limit of model calls for one turn.",
        "stopped_max_cost" => "Stopped at this session's cost limit.",
        _ => "The turn failed.",
    }
}

fn shared_line(text: &str) -> String {
    let mut lines = text.split('\n');
    let first = lines.next().unwrap_or("");
    lines
        .next()
        .filter(|line| !line.is_empty())
        .unwrap_or(first)
        .to_owned()
}

fn truncate_tail(text: &mut String, keep: usize) {
    if text.len() <= keep {
        return;
    }
    let mut cut = text.len() - keep;
    while cut < text.len() && !text.is_char_boundary(cut) {
        cut += 1;
    }
    text.replace_range(..cut, "");
}

/// The excerpt a timeline mark shows: trimmed, whitespace collapsed, at most 240 characters.
pub fn excerpt(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return "Attached image".to_owned();
    }
    collapsed.chars().take(EXCERPT_MAX).collect()
}

/// One of the person's messages as the rail navigates it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnInfo {
    pub text: String,
    pub at_ms: i64,
}

/// How many marks fit: equal bars for the earliest turns, one dot each for the latest.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub size: usize,
    pub bars: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mark {
    pub start: usize,
    pub end: usize,
    pub group: bool,
    pub current: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewRow {
    pub index: usize,
    pub at_ms: i64,
    pub excerpt: String,
}

/// What a mark's hover preview says.
#[derive(Clone, Debug, PartialEq)]
pub struct Preview {
    pub start: usize,
    pub end: usize,
    pub title: String,
    pub single: bool,
    pub position: String,
    pub first_at_ms: i64,
    pub last_at_ms: i64,
    pub count_label: String,
    pub rows: Vec<PreviewRow>,
}

/// The rail's view state, independent of the DOM.
#[derive(Clone, Debug, Default)]
pub struct Timeline {
    pub turns: Vec<TurnInfo>,
    pub plan: Plan,
    pub active: usize,
    shape: String,
    open: Option<(usize, usize)>,
}

impl Timeline {
    pub fn new(turns: Vec<TurnInfo>) -> Self {
        let mut timeline = Timeline {
            turns,
            ..Timeline::default()
        };
        timeline.fit(REACH);
        timeline
    }

    pub fn len(&self) -> usize {
        self.turns.len()
    }

    pub fn is_empty(&self) -> bool {
        self.turns.is_empty()
    }

    /// The page's `layout`: dots until they stop fitting, then the earliest turns fold into equal bars.
    pub fn layout(count: usize, room: i32) -> Plan {
        if count as i32 * DOT <= room {
            return Plan { size: 1, bars: 0 };
        }
        for size in 2..count {
            for bars in 1.. {
                if bars * size > count.saturating_sub(2) {
                    break;
                }
                let used = (count - bars * size) as i32 * DOT + bars as i32 * BAR;
                if used <= room {
                    return Plan { size, bars };
                }
            }
        }
        Plan { size: 1, bars: 0 }
    }

    /// Fits the rail into `room` pixels; returns whether the mark shape changed.
    pub fn fit(&mut self, room: i32) -> bool {
        let plan = Timeline::layout(self.turns.len(), room);
        let shape = format!("{}:{}:{}", self.turns.len(), plan.size, plan.bars);
        let changed = shape != self.shape;
        self.plan = plan;
        self.shape = shape;
        changed
    }

    pub fn shape(&self) -> &str {
        &self.shape
    }

    pub fn marks(&self) -> Vec<Mark> {
        if self.turns.len() < 2 {
            return Vec::new();
        }
        let mut marks = Vec::new();
        for bar in 0..self.plan.bars {
            let start = bar * self.plan.size;
            let end = (bar + 1) * self.plan.size - 1;
            marks.push(Mark {
                start,
                end,
                group: true,
                current: self.active >= start && self.active <= end,
            });
        }
        for index in self.plan.bars * self.plan.size..self.turns.len() {
            marks.push(Mark {
                start: index,
                end: index,
                group: false,
                current: self.active == index,
            });
        }
        marks
    }

    pub fn set_active(&mut self, index: usize) {
        if self.turns.is_empty() {
            self.active = 0;
        } else {
            self.active = index.min(self.turns.len() - 1);
        }
    }

    /// Replace the turns read from the transcript, keeping a preview that still names their range.
    pub fn reset_turns(&mut self, turns: Vec<TurnInfo>) {
        let open = self.open;
        self.turns = turns;
        self.active = self.active.min(self.turns.len().saturating_sub(1));
        self.shape.clear();
        self.fit(REACH);
        self.open = open.filter(|(_, end)| *end < self.turns.len());
    }

    /// The page's active turn: the last one whose top is above the reading line, or the last when at the
    /// bottom. `tops` are the turns' client tops and `line` is `bounds.top + 64`.
    pub fn active_at(tops: &[f64], line: f64, at_bottom: bool) -> usize {
        if tops.is_empty() {
            return 0;
        }
        if at_bottom {
            return tops.len() - 1;
        }
        let mut low = 0;
        let mut high = tops.len();
        while low < high {
            let mid = (low + high) / 2;
            if tops[mid] <= line {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        low.saturating_sub(1)
    }

    pub fn measure(&mut self, tops: &[f64], line: f64, at_bottom: bool) -> bool {
        let active = Timeline::active_at(tops, line, at_bottom);
        let changed = active != self.active;
        self.set_active(active);
        changed
    }

    pub fn show_preview(&mut self, start: usize, end: usize) {
        if start <= end && end < self.turns.len() {
            self.open = Some((start, end));
        }
    }

    pub fn hide_preview(&mut self) {
        self.open = None;
    }

    pub fn shown(&self) -> Option<(usize, usize)> {
        self.open
    }

    pub fn preview(&self) -> Option<Preview> {
        let (start, end) = self.open?;
        self.preview_at(start, end)
    }

    pub fn preview_at(&self, start: usize, end: usize) -> Option<Preview> {
        if start > end || end >= self.turns.len() {
            return None;
        }
        let first = &self.turns[start];
        let last = &self.turns[end];
        let single = start == end;
        let position = if single {
            format!("{} of {}", start + 1, self.turns.len())
        } else {
            String::new()
        };
        let count_label = if single {
            String::new()
        } else {
            format!(
                "{} turns · {}–{} of {}",
                end - start + 1,
                start + 1,
                end + 1,
                self.turns.len()
            )
        };
        let rows = if single {
            Vec::new()
        } else {
            (start..=end)
                .map(|index| PreviewRow {
                    index,
                    at_ms: self.turns[index].at_ms,
                    excerpt: self.turns[index].text.clone(),
                })
                .collect()
        };
        Some(Preview {
            start,
            end,
            title: first.text.clone(),
            single,
            position,
            first_at_ms: first.at_ms,
            last_at_ms: last.at_ms,
            count_label,
            rows,
        })
    }

    pub fn marker_label(&self, start: usize, end: usize) -> String {
        let text = self
            .turns
            .get(start)
            .map(|turn| turn.text.as_str())
            .unwrap_or("");
        if start == end {
            format!("Turn {}: {text}", start + 1)
        } else {
            format!("Turns {}–{}: {text}", start + 1, end + 1)
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub use browser::{
    Markup, Motion, PlainText, TimelineRail, render, render_timeline, render_with, seek,
};

#[cfg(target_arch = "wasm32")]
mod browser {
    use super::{
        Changes, Conversation, EXCERPT_MAX, Item, Mark, Node, Preview, REACH, Say, SayKind,
        Timeline, Tool, Turn, TurnInfo, User, Work, duration,
    };
    use wasm_bindgen::prelude::*;
    use web_sys::{Document, Element, FocusOptions, HtmlElement, ScrollBehavior, ScrollToOptions};

    use crate::composer::split_message_files;

    /// Where model-written text becomes nodes.
    ///
    /// The Markdown port implements this later. `source` is untrusted and must never be parsed as HTML: a
    /// rendered document is nodes this trait makes, not a string the renderer interprets.
    pub trait Markup {
        fn draw(&self, node: &Element, source: &str) -> Result<(), JsValue>;
    }

    /// The default boundary: the source is one text node.
    pub struct PlainText;

    impl Markup for PlainText {
        fn draw(&self, node: &Element, source: &str) -> Result<(), JsValue> {
            node.set_text_content(Some(source));
            Ok(())
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Motion {
        Smooth,
        Instant,
    }

    /// Draws the folded transcript into `log`, keeping a node for every item sequence number.
    pub fn render(conversation: &Conversation, log: &Element) -> Result<(), JsValue> {
        render_with(conversation, log, &PlainText)
    }

    pub fn render_with(
        conversation: &Conversation,
        log: &Element,
        markup: &dyn Markup,
    ) -> Result<(), JsValue> {
        sync_children(log, conversation.items(), markup)
    }

    /// Draws the rail and its preview for the current view state, measuring `log` for the active turn.
    pub fn render_timeline(timeline: &mut Timeline, log: &Element) -> Result<(), JsValue> {
        let document = document_of(log)?;
        let (rail, marks, preview) = rail_nodes(&document, log)?;
        let bounds = log.get_bounding_client_rect();
        let at_bottom = log.scroll_height() - log.client_height() - log.scroll_top() < 2;
        let room = std::cmp::min(REACH, bounds.height() as i32 - 24);
        timeline.fit(room);

        let turns = log.query_selector_all(":scope > .you:not(.queued)")?;
        let mut tops = Vec::with_capacity(turns.length() as usize);
        for index in 0..turns.length() {
            if let Some(node) = turns.get(index)
                && let Ok(turn) = node.dyn_into::<Element>()
            {
                tops.push(turn.get_bounding_client_rect().top());
            }
        }
        timeline.measure(&tops, bounds.top() + 64.0, at_bottom);

        let hidden = timeline.len() < 2;
        rail.set_attribute("hidden", "")?;
        if !hidden {
            rail.remove_attribute("hidden")?;
        }
        preview.set_attribute("hidden", "")?;
        let wanted = timeline.marks();
        if hidden || wanted.is_empty() {
            marks.set_text_content(Some(""));
            marks.remove_attribute("data-shape")?;
        } else {
            let shape = format!(
                "{}:{}:{}",
                timeline.len(),
                timeline.plan.size,
                timeline.plan.bars
            );
            if marks.get_attribute("data-shape").as_deref() != Some(shape.as_str()) {
                marks.set_text_content(Some(""));
                for mark in &wanted {
                    marks.append_child(marker(&document, timeline, mark)?.as_ref())?;
                }
                marks.set_attribute("data-shape", &shape)?;
            }
            let children = marks.query_selector_all(":scope > .timeline-mark")?;
            for index in 0..children.length() {
                let Some(node) = children.get(index) else {
                    continue;
                };
                let Ok(button) = node.dyn_into::<Element>() else {
                    continue;
                };
                let Some(mark) = wanted.get(index as usize) else {
                    continue;
                };
                if mark.current {
                    button.set_attribute("aria-current", "step")?;
                } else {
                    button.remove_attribute("aria-current")?;
                }
                if let Some(html) = button.dyn_ref::<HtmlElement>() {
                    html.set_tab_index(if mark.current { 0 } else { -1 });
                }
                let expanded = timeline
                    .shown()
                    .is_some_and(|(start, end)| start == mark.start && end == mark.end);
                button.set_attribute("aria-expanded", if expanded { "true" } else { "false" })?;
            }
        }

        let offset = log
            .dyn_ref::<HtmlElement>()
            .map(HtmlElement::offset_top)
            .unwrap_or(0);
        let _ = rail.dyn_ref::<HtmlElement>().map(|rail| {
            rail.style()
                .set_property("top", &format!("{}px", offset + 8))
        });
        let _ = rail.dyn_ref::<HtmlElement>().map(|rail| {
            rail.style().set_property(
                "height",
                &format!("{}px", (bounds.height() as i32 - 16).max(0)),
            )
        });

        if hidden {
            return Ok(());
        }
        match timeline.preview() {
            Some(preview_state) => {
                preview.remove_attribute("hidden")?;
                draw_preview(&document, &preview, &preview_state)?;
                place_preview(&preview, &bounds, timeline);
            }
            None => preview.set_attribute("hidden", "")?,
        }
        Ok(())
    }

    /// The timeline rail bound to `log`, for the page's pointer and keyboard glue.
    #[wasm_bindgen]
    pub struct TimelineRail {
        log: Element,
        timeline: Timeline,
    }

    #[wasm_bindgen]
    impl TimelineRail {
        #[wasm_bindgen(constructor)]
        pub fn new(log: Element) -> TimelineRail {
            TimelineRail {
                log,
                timeline: Timeline::new(Vec::new()),
            }
        }

        /// Reads the conversation's user turns and redraws the rail and any open preview.
        pub fn render(&mut self) -> Result<(), JsValue> {
            let turns = read_turns(&self.log)?;
            let changed = turns.len() != self.timeline.turns.len()
                || turns
                    .iter()
                    .zip(&self.timeline.turns)
                    .any(|(turn, known)| turn != known);
            if changed {
                self.timeline.reset_turns(turns);
            }
            render_timeline(&mut self.timeline, &self.log)
        }

        /// Shows the preview a mark names.
        pub fn show(&mut self, start: usize, end: usize) -> Result<(), JsValue> {
            self.timeline.show_preview(start, end);
            self.render()
        }

        /// Dismisses the preview.
        pub fn hide(&mut self) -> Result<(), JsValue> {
            self.timeline.hide_preview();
            self.render()
        }

        /// Focuses and scrolls to turn `index`.
        pub fn seek(&self, index: usize, smooth: bool) -> Result<bool, JsValue> {
            seek(
                &self.log,
                index,
                if smooth {
                    Motion::Smooth
                } else {
                    Motion::Instant
                },
            )
        }

        pub fn len(&self) -> usize {
            self.timeline.len()
        }

        pub fn is_empty(&self) -> bool {
            self.timeline.is_empty()
        }
    }

    fn read_turns(log: &Element) -> Result<Vec<TurnInfo>, JsValue> {
        let nodes = log.query_selector_all(":scope > .you:not(.queued)")?;
        let mut turns = Vec::with_capacity(nodes.length() as usize);
        for index in 0..nodes.length() {
            let Some(node) = nodes.get(index) else {
                continue;
            };
            let Ok(node) = node.dyn_into::<Element>() else {
                continue;
            };
            let text = node
                .query_selector(".text")
                .ok()
                .flatten()
                .and_then(|text| text.text_content())
                .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|text| !text.is_empty())
                .map(|text| text.chars().take(EXCERPT_MAX).collect())
                .unwrap_or_else(|| "Attached image".to_owned());
            let at_ms = node
                .get_attribute("data-at")
                .and_then(|at| at.parse::<i64>().ok())
                .unwrap_or(0);
            turns.push(TurnInfo { text, at_ms });
        }
        Ok(turns)
    }

    /// Focuses and scrolls to turn `index`, as a mark's click or Enter does.
    pub fn seek(log: &Element, index: usize, motion: Motion) -> Result<bool, JsValue> {
        let turns = log.query_selector_all(":scope > .you:not(.queued)")?;
        let Some(node) = turns.get(index as u32) else {
            return Ok(false);
        };
        let turn = node.dyn_into::<Element>()?;
        if let Some(html) = turn.dyn_ref::<HtmlElement>() {
            html.set_tab_index(-1);
            let options = FocusOptions::new();
            options.set_prevent_scroll(true);
            html.focus_with_options(&options)?;
        }
        let delta =
            turn.get_bounding_client_rect().top() - log.get_bounding_client_rect().top() - 16.0;
        let options = ScrollToOptions::new();
        options.set_top(log.scroll_top() as f64 + delta);
        options.set_behavior(match motion {
            Motion::Smooth => ScrollBehavior::Smooth,
            Motion::Instant => ScrollBehavior::Instant,
        });
        log.scroll_to_with_scroll_to_options(&options);
        Ok(true)
    }

    fn document_of(node: &Element) -> Result<Document, JsValue> {
        node.owner_document()
            .ok_or_else(|| JsValue::from_str("conversation node has no document"))
    }

    fn rail_nodes(
        document: &Document,
        log: &Element,
    ) -> Result<(Element, Element, Element), JsValue> {
        if let Some(rail) = log.parent_element().and_then(|parent| {
            parent
                .query_selector(":scope > nav.timeline")
                .ok()
                .flatten()
        }) {
            let preview = document
                .get_element_by_id("timeline-preview")
                .ok_or_else(|| JsValue::from_str("timeline rail lost its preview"))?;
            let marks = rail
                .query_selector(":scope > .timeline-marks")?
                .ok_or_else(|| JsValue::from_str("timeline rail lost its marks"))?;
            return Ok((rail, marks, preview));
        }
        let rail = document.create_element("nav")?;
        rail.set_class_name("timeline");
        rail.set_attribute("aria-label", "Conversation turns")?;
        let marks = document.create_element("div")?;
        marks.set_class_name("timeline-marks");
        rail.append_child(&marks)?;
        let preview = document.create_element("aside")?;
        preview.set_class_name("timeline-preview");
        preview.set_id("timeline-preview");
        preview.set_attribute("aria-label", "Conversation preview")?;
        log.after_with_node_1(&rail)?;
        rail.after_with_node_1(&preview)?;
        Ok((rail, marks, preview))
    }

    fn marker(document: &Document, timeline: &Timeline, mark: &Mark) -> Result<Element, JsValue> {
        let button = document.create_element("button")?;
        button.set_class_name(if mark.group {
            "timeline-mark group"
        } else {
            "timeline-mark"
        });
        button.set_attribute("type", "button")?;
        button.set_attribute("data-start", &mark.start.to_string())?;
        button.set_attribute("data-end", &mark.end.to_string())?;
        button.set_attribute("aria-label", &timeline.marker_label(mark.start, mark.end))?;
        button.set_attribute("aria-controls", "timeline-preview")?;
        button.set_attribute("aria-expanded", "false")?;
        button.set_attribute("aria-current", if mark.current { "step" } else { "" })?;
        if !mark.current {
            button.remove_attribute("aria-current")?;
        }
        if let Some(html) = button.dyn_ref::<HtmlElement>() {
            html.set_tab_index(if mark.current { 0 } else { -1 });
        }
        Ok(button)
    }

    fn draw_preview(
        document: &Document,
        preview: &Element,
        state: &Preview,
    ) -> Result<(), JsValue> {
        preview.set_text_content(Some(""));
        let title = element(document, "div", "timeline-title")?;
        title.set_text_content(Some(&state.title));
        preview.append_child(&title)?;
        let meta = element(document, "div", "timeline-meta")?;
        if state.single {
            let position = element(document, "span", "")?;
            position.set_text_content(Some(&state.position));
            let date = element(document, "span", "")?;
            date.set_text_content(Some(&date_label(state.first_at_ms)));
            meta.append_child(&position)?;
            meta.append_child(&date)?;
        } else {
            meta.set_text_content(Some(&range_label(state)));
        }
        preview.append_child(&meta)?;
        if !state.single {
            let list = element(document, "div", "timeline-list")?;
            for row in &state.rows {
                let button = element(document, "button", "timeline-row")?;
                button.set_attribute("type", "button")?;
                button.set_attribute("data-index", &row.index.to_string())?;
                button.set_attribute(
                    "aria-label",
                    &format!("Turn {}: {}", row.index + 1, row.excerpt),
                )?;
                let time = element(document, "span", "timeline-time")?;
                let label = if row.at_ms > 0 {
                    time_label(row.at_ms)
                } else {
                    format!("{}", row.index + 1)
                };
                time.set_text_content(Some(&label));
                let excerpt = element(document, "span", "timeline-excerpt")?;
                excerpt.set_text_content(Some(&row.excerpt));
                button.append_child(&time)?;
                button.append_child(&excerpt)?;
                list.append_child(&button)?;
            }
            preview.append_child(&list)?;
        }
        Ok(())
    }

    fn place_preview(preview: &Element, bounds: &web_sys::DomRect, timeline: &Timeline) {
        let Some((start, end)) = timeline.shown() else {
            return;
        };
        let Some(parent) = preview.parent_element() else {
            return;
        };
        let Ok(Some(anchor)) = parent.query_selector(&format!(
            ".timeline-mark[data-start=\"{start}\"][data-end=\"{end}\"]"
        )) else {
            return;
        };
        let mark = anchor.get_bounding_client_rect();
        if let Some(html) = preview.dyn_ref::<HtmlElement>() {
            let style = html.style();
            let _ = style.set_property(
                "max-height",
                &format!("{}px", (bounds.height() - 16.0).max(0.0)),
            );
            let _ = style.set_property(
                "width",
                &format!("{}px", (bounds.width() - 48.0).clamp(0.0, 340.0)),
            );
            let _ = style.set_property("left", &format!("{}px", bounds.left() + 36.0));
            let height = preview.get_bounding_client_rect().height();
            let top = (mark.top() - height / 2.0)
                .max(bounds.top() + 8.0)
                .min(bounds.bottom() - height - 8.0);
            let _ = style.set_property("top", &format!("{}px", top));
        }
    }

    fn element(document: &Document, tag: &str, class: &str) -> Result<Element, JsValue> {
        let node = document.create_element(tag)?;
        if !class.is_empty() {
            node.set_class_name(class);
        }
        Ok(node)
    }

    fn sync_children(
        container: &Element,
        items: &[Item],
        markup: &dyn Markup,
    ) -> Result<(), JsValue> {
        let document = document_of(container)?;
        let existing = container.query_selector_all(":scope > [data-seq]")?;
        let mut known: Vec<(String, Element)> = Vec::new();
        for index in 0..existing.length() {
            if let Some(node) = existing
                .get(index)
                .and_then(|node| node.dyn_into::<Element>().ok())
                && let Some(seq) = node.get_attribute("data-seq")
            {
                known.push((seq, node));
            }
        }
        for item in items {
            let key = item.seq.to_string();
            let tag = tag_for(&item.node);
            let node = match known.iter().position(|(seq, _)| seq == &key) {
                Some(index) => {
                    let old = known.remove(index).1;
                    if old.tag_name().eq_ignore_ascii_case(tag) {
                        old
                    } else {
                        fresh(&document, tag, &key)?
                    }
                }
                None => fresh(&document, tag, &key)?,
            };
            draw_item(&document, &node, item, markup)?;
            node.remove_attribute("data-fresh")?;
            container.append_child(&node)?;
        }
        for (_, node) in known {
            node.remove();
        }
        Ok(())
    }

    fn tag_for(node: &Node) -> &'static str {
        match node {
            Node::Turn(_) | Node::Work(_) | Node::Tool(_) => "details",
            _ => "div",
        }
    }

    fn fresh(document: &Document, tag: &str, key: &str) -> Result<Element, JsValue> {
        let node = document.create_element(tag)?;
        node.set_attribute("data-seq", key)?;
        node.set_attribute("data-fresh", "")?;
        Ok(node)
    }

    fn draw_item(
        document: &Document,
        node: &Element,
        item: &Item,
        markup: &dyn Markup,
    ) -> Result<(), JsValue> {
        match &item.node {
            Node::User(user) => draw_user(document, node, user),
            Node::Say(say) => draw_say(document, node, say, markup),
            Node::Turn(turn) => draw_turn(document, node, turn, markup),
            Node::Work(work) => draw_work(document, node, work, markup),
            Node::Tool(tool) => draw_tool(document, node, tool),
            Node::Context(context) => {
                let mut class = String::from("ctx");
                if context.live {
                    class.push_str(" live");
                } else if !context.you {
                    class.push_str(" own");
                }
                node.set_class_name(&class);
                node.set_text_content(Some(""));
                let what = element(document, "span", "what")?;
                let label = element(document, "span", if context.live { "shimmer" } else { "" })?;
                label.set_text_content(Some(&context.what));
                what.append_child(&label)?;
                if !context.note.is_empty() {
                    let note = element(document, "span", "n")?;
                    note.set_text_content(Some(&context.note));
                    what.append_child(&note)?;
                }
                node.append_child(&what)?;
                Ok(())
            }
            Node::Note(note) => {
                node.set_class_name(if note.viewed { "note viewed" } else { "note" });
                node.set_text_content(Some(&note.text));
                Ok(())
            }
            Node::Changes(changes) => draw_changes(document, node, changes),
            Node::Receipt(receipt) => {
                node.set_class_name(if receipt.error {
                    "receipt err"
                } else {
                    "receipt"
                });
                node.set_text_content(Some(&receipt.text));
                Ok(())
            }
        }
    }

    fn draw_user(document: &Document, node: &Element, user: &User) -> Result<(), JsValue> {
        let (message, files) = split_message_files(&user.text);
        let mut class = String::from(if user.queued { "you queued" } else { "you" });
        if !files.is_empty() {
            class.push_str(" has-files");
        }
        node.set_class_name(&class);
        if let Some(n) = user.n {
            node.set_attribute("data-n", &n.to_string())?;
        } else {
            node.remove_attribute("data-n")?;
        }
        node.set_attribute("data-at", &user.at_ms.to_string())?;
        node.set_text_content(Some(""));
        if user.queued {
            let tag = element(document, "span", "tag")?;
            tag.set_text_content(Some("Sent while the model worked"));
            node.append_child(&tag)?;
        }
        if !files.is_empty() {
            let list = element(document, "div", "sent-files")?;
            list.set_attribute("role", "group")?;
            list.set_attribute("aria-label", "Attached files")?;
            for file in &files {
                let pill = element(document, "button", "sent-file")?;
                pill.set_attribute("type", "button")?;
                pill.set_attribute("data-file", file.path.as_deref().unwrap_or(""))?;
                pill.set_attribute("title", file.path.as_deref().unwrap_or(""))?;
                let kind = element(document, "span", "sent-file-type")?;
                page_file_icon(&kind, &file.name);
                let name = element(document, "span", "sent-file-name file-name")?;
                name.set_text_content(Some(&file.name));
                pill.append_child(&kind)?;
                pill.append_child(&name)?;
                list.append_child(&pill)?;
            }
            node.append_child(&list)?;
        }
        if !message.is_empty() {
            let text = element(document, "span", "text")?;
            text.set_text_content(Some(&message));
            node.append_child(&text)?;
        }
        if !user.pics.is_empty() {
            let pics = element(document, "div", "pics")?;
            for url in &user.pics {
                let img = element(document, "img", "")?;
                img.set_attribute("src", url)?;
                img.set_attribute("alt", "attached image")?;
                pics.append_child(&img)?;
            }
            node.append_child(&pics)?;
        } else if user.images > 0 {
            let tag = element(document, "span", "tag")?;
            tag.set_text_content(Some(&format!(
                "{} image{} attached",
                user.images,
                if user.images == 1 { "" } else { "s" }
            )));
            node.append_child(&tag)?;
        }
        let actions = element(document, "div", "acts")?;
        let action = |name: &str, title: &str, act: &str| -> Result<Element, JsValue> {
            let button = element(document, "button", &format!("act {act}"))?;
            button.set_attribute("type", "button")?;
            button.set_attribute("title", title)?;
            button.set_attribute("aria-label", title)?;
            if let Some(icon) = page_icon(name) {
                button.append_child(&icon)?;
            }
            Ok(button)
        };
        let copy = action("copy", "Copy", "")?;
        copy.set_attribute("data-act", "copy")?;
        copy.set_attribute("data-text", &user.text)?;
        actions.append_child(&copy)?;
        if let Some(n) = user.n {
            let back = action("rewind", "Go back to before this message", "back")?;
            back.set_attribute("data-act", "rewind")?;
            back.set_attribute("data-n", &n.to_string())?;
            back.set_attribute("data-text", &user.text)?;
            actions.append_child(&back)?;
        }
        node.append_child(&actions)?;
        Ok(())
    }

    fn page_icon(name: &str) -> Option<Element> {
        let global = js_sys::global();
        let function = js_sys::Reflect::get(&global, &JsValue::from_str("freehandIcon"))
            .ok()?
            .dyn_into::<js_sys::Function>()
            .ok()?;
        function
            .call1(&JsValue::NULL, &JsValue::from_str(name))
            .ok()?
            .dyn_into::<Element>()
            .ok()
    }

    fn page_file_icon(span: &Element, name: &str) {
        span.set_inner_html(&crate::markdown::file_icon(name));
    }

    fn draw_say(
        document: &Document,
        node: &Element,
        say: &Say,
        markup: &dyn Markup,
    ) -> Result<(), JsValue> {
        let mut class = String::from("say");
        if say.kind == SayKind::Cut {
            class.push_str(" cut");
        }
        if say.kind == SayKind::Finish {
            class.push_str(" finish");
        }
        if say.final_turn {
            class.push_str(" final");
        }
        node.set_class_name(&class);
        let changed = node.get_attribute("data-raw").as_deref() != Some(say.text.as_str());
        if changed {
            node.set_text_content(Some(""));
            markup.draw(node, &say.text)?;
            node.set_attribute("data-raw", &say.text)?;
        }
        if say.final_turn {
            let foot = match node.query_selector(":scope > .foot")? {
                Some(foot) => foot,
                None => {
                    let foot = element(document, "div", "foot")?;
                    node.append_child(&foot)?;
                    foot
                }
            };
            foot.set_text_content(Some(""));
            let copy = element(document, "button", "act")?;
            copy.set_attribute("type", "button")?;
            copy.set_attribute("title", "Copy")?;
            copy.set_attribute("aria-label", "Copy")?;
            copy.set_attribute("data-act", "copy")?;
            copy.set_attribute("data-text", &say.text)?;
            if let Some(icon) = page_icon("copy") {
                copy.append_child(&icon)?;
            }
            foot.append_child(&copy)?;
            if say.ended_ms > 0 {
                let time = element(document, "time", "")?;
                time.set_text_content(Some(&clock_label(say.ended_ms)));
                let date = js_sys::Date::new(&JsValue::from_f64(say.ended_ms as f64));
                let datetime: String = date.to_iso_string().into();
                let title: String = date.to_locale_string(&locale(), &JsValue::UNDEFINED).into();
                time.set_attribute("datetime", &datetime)?;
                time.set_attribute("title", &title)?;
                foot.append_child(&time)?;
            }
        }
        Ok(())
    }

    fn draw_turn(
        document: &Document,
        node: &Element,
        turn: &Turn,
        markup: &dyn Markup,
    ) -> Result<(), JsValue> {
        node.set_class_name(if turn.live { "turn live" } else { "turn" });
        let summary = ensure_child(document, node, "summary", "")?;
        summary.set_text_content(Some(""));
        let label = element(document, "span", if turn.live { "shimmer" } else { "" })?;
        label.set_text_content(Some(&turn.label));
        if turn.live {
            label.set_attribute("data-label", &turn.label)?;
        }
        summary.append_child(&label)?;
        if turn.failed > 0 && !turn.live {
            let failed = element(document, "span", "n")?;
            failed.set_text_content(Some(&format!("{} failed", turn.failed)));
            summary.append_child(&failed)?;
        }
        if turn.stopped > 0 {
            let stopped = element(document, "span", "n")?;
            stopped.set_text_content(Some(&format!("{} stopped", turn.stopped)));
            summary.append_child(&stopped)?;
        }
        if turn.live {
            let took = element(document, "span", "took")?;
            took.set_text_content(Some(&duration(turn.seconds as f64)));
            summary.append_child(&took)?;
        }
        let body = ensure_child(document, node, "div", "body")?;
        body.set_attribute("tabindex", "0")?;
        body.set_attribute("role", "region")?;
        body.set_attribute("aria-label", "Work details")?;
        sync_children(&body, &turn.body, markup)?;
        node.append_child(&summary)?;
        node.append_child(&body)?;
        Ok(())
    }

    fn draw_work(
        document: &Document,
        node: &Element,
        work: &Work,
        markup: &dyn Markup,
    ) -> Result<(), JsValue> {
        let mut class = String::from("work");
        if work.live {
            class.push_str(" live");
        }
        if work.cmds {
            class.push_str(" cmds");
        }
        if work.mine {
            class.push_str(" mine");
        }
        if work.plain {
            class.push_str(" plain");
        }
        node.set_class_name(&class);
        if node.has_attribute("data-fresh") {
            node.set_attribute("open", "")?;
        }
        ensure_child(document, node, "summary", "")?;
        sync_children(node, &work.steps, markup)
    }

    fn draw_tool(document: &Document, node: &Element, tool: &Tool) -> Result<(), JsValue> {
        let mut class = String::from("step");
        if tool.running {
            class.push_str(" running");
        }
        if tool.failed {
            class.push_str(" failed");
        }
        if tool.stopped {
            class.push_str(" stopped");
        }
        if tool.shell {
            class.push_str(" shell");
        }
        node.set_class_name(&class);
        node.set_attribute("data-kind", "tool")?;
        if tool.description.is_empty() {
            node.remove_attribute("data-description")?;
        } else {
            node.set_attribute("data-description", &tool.description)?;
        }
        let wanted_open = if tool.open { "1" } else { "0" };
        if node.get_attribute("data-open").as_deref() != Some(wanted_open) {
            if tool.open {
                node.set_attribute("open", "")?;
            } else {
                node.remove_attribute("open")?;
            }
            node.set_attribute("data-open", wanted_open)?;
        }
        let summary = ensure_child(document, node, "summary", "")?;
        summary.set_text_content(Some(""));
        if !tool.description.is_empty() {
            summary.set_attribute("title", &tool.description)?;
            let cmd = element(document, "span", "cmd description")?;
            cmd.set_text_content(Some(&tool.description));
            summary.append_child(&cmd)?;
        } else {
            summary.remove_attribute("title")?;
            let cmd = element(document, "span", "cmd")?;
            if tool.name == "bash" {
                cmd.append_child(prompt_icon(document)?.as_ref())?;
            }
            cmd.append_child(&document.create_text_node(&tool_title(tool)))?;
            summary.append_child(&cmd)?;
        }
        let status = element(document, "span", "status")?;
        status.set_text_content(Some(&tool.status));
        summary.append_child(&status)?;

        let raw = node.query_selector(":scope > pre.raw-command")?;
        if tool.description.is_empty() {
            if let Some(raw) = raw {
                raw.remove();
            }
        } else {
            let source = match raw {
                Some(source) => source,
                None => {
                    let source = element(document, "pre", "raw-command")?;
                    source.set_attribute("tabindex", "0")?;
                    source.set_attribute("aria-label", "Bash command")?;
                    source
                }
            };
            set_pre_text(&source, &tool.command);
            node.append_child(&source)?;
        }
        let output = ensure_child(document, node, "pre", "tool-output")?;
        output.set_attribute("tabindex", "0")?;
        output.set_attribute("aria-label", "Command output")?;
        set_pre_text(&output, &tool.output);
        node.append_child(&output)?;
        if tool.shell {
            let shared = match node.query_selector(":scope > .shared")? {
                Some(shared) => shared,
                None => {
                    let shared = element(document, "div", "shared")?;
                    node.append_child(&shared)?;
                    shared
                }
            };
            shared.set_text_content(Some(if tool.shared {
                "The model sees this with your next message"
            } else {
                "Not shared with the model"
            }));
        }
        Ok(())
    }

    fn prompt_icon(document: &Document) -> Result<Element, JsValue> {
        const NS: &str = "http://www.w3.org/2000/svg";
        let svg = document.create_element_ns(Some(NS), "svg")?;
        svg.set_attribute("viewBox", "0 0 24 24")?;
        svg.set_attribute("class", "i")?;
        svg.set_attribute("aria-hidden", "true")?;
        let path = document.create_element_ns(Some(NS), "path")?;
        path.set_attribute("d", "M5 7.5l4.5 4.5L5 16.5M12 17h7")?;
        svg.append_child(&path)?;
        Ok(svg)
    }

    fn ensure_child(
        document: &Document,
        parent: &Element,
        tag: &str,
        class: &str,
    ) -> Result<Element, JsValue> {
        let selector = if class.is_empty() {
            format!(":scope > {tag}")
        } else {
            format!(":scope > {tag}.{class}")
        };
        if let Some(node) = parent.query_selector(&selector)? {
            return Ok(node);
        }
        let node = element(document, tag, class)?;
        parent.append_child(&node)?;
        Ok(node)
    }

    fn set_pre_text(pre: &Element, value: &str) {
        if pre.text_content().as_deref() == Some(value) {
            return;
        }
        let follow = pre.scroll_height() - pre.client_height() - pre.scroll_top() < 24;
        pre.set_text_content(Some(value));
        if follow {
            pre.set_scroll_top(pre.scroll_height());
        }
    }

    fn tool_title(tool: &Tool) -> String {
        if tool.name == "bash" {
            tool.command.clone()
        } else if tool.args.is_empty() {
            tool.name.clone()
        } else {
            format!("{} {}", tool.name, tool.args)
        }
    }

    fn draw_changes(document: &Document, node: &Element, changes: &Changes) -> Result<(), JsValue> {
        node.set_class_name("note");
        node.set_text_content(Some(""));
        let chip = element(document, "button", "chip files")?;
        chip.set_attribute("type", "button")?;
        chip.set_attribute("data-act", "changes")?;
        if let Some(commit) = &changes.commit {
            chip.set_attribute("data-commit", commit)?;
        }
        if let Some(to) = &changes.to {
            chip.set_attribute("data-to", to)?;
        }
        if let Some(icon) = page_icon("pencil") {
            chip.append_child(&icon)?;
        }
        let files = element(document, "span", "")?;
        files.set_text_content(Some(&format!(
            "{} file{} changed",
            changes.files,
            if changes.files == 1 { "" } else { "s" }
        )));
        let plus = element(document, "span", "plus")?;
        plus.set_text_content(Some(&format!("+{}", changes.added)));
        let minus = element(document, "span", "minus")?;
        minus.set_text_content(Some(&format!("−{}", changes.deleted)));
        chip.append_child(&files)?;
        chip.append_child(&plus)?;
        chip.append_child(&minus)?;
        node.append_child(&chip)?;
        Ok(())
    }

    fn options(pairs: &[(&str, &str)]) -> JsValue {
        let object = js_sys::Object::new();
        for (name, value) in pairs {
            let _ = js_sys::Reflect::set(
                object.as_ref(),
                &JsValue::from_str(name),
                &JsValue::from_str(value),
            );
        }
        object.into()
    }

    fn date(ms: i64) -> js_sys::Date {
        js_sys::Date::new(&JsValue::from_f64(ms as f64))
    }

    fn locale() -> String {
        web_sys::window()
            .and_then(|window| js_sys::Reflect::get(&window, &JsValue::from_str("navigator")).ok())
            .and_then(|navigator| {
                js_sys::Reflect::get(&navigator, &JsValue::from_str("language")).ok()
            })
            .and_then(|language| language.as_string())
            .unwrap_or_else(|| "en-US".to_owned())
    }

    fn time_label(ms: i64) -> String {
        let options = options(&[("hour", "numeric"), ("minute", "2-digit")]);
        date(ms)
            .to_locale_time_string_with_options(&locale(), &options)
            .into()
    }

    fn day_label(ms: i64) -> String {
        let options = options(&[("month", "short"), ("day", "numeric")]);
        date(ms).to_locale_string(&locale(), &options).into()
    }

    fn date_label(ms: i64) -> String {
        if ms <= 0 {
            return String::new();
        }
        date(ms)
            .to_locale_string(&locale(), &JsValue::UNDEFINED)
            .into()
    }

    fn clock_label(ms: i64) -> String {
        let now = js_sys::Date::new_0();
        let when = date(ms);
        if when.to_date_string() == now.to_date_string() {
            let options = options(&[("hour", "2-digit"), ("minute", "2-digit")]);
            when.to_locale_time_string_with_options(&locale(), &options)
                .into()
        } else {
            let options = options(&[
                ("month", "short"),
                ("day", "numeric"),
                ("hour", "2-digit"),
                ("minute", "2-digit"),
            ]);
            when.to_locale_string(&locale(), &options).into()
        }
    }

    fn range_label(state: &Preview) -> String {
        let range = if state.first_at_ms > 0 && state.last_at_ms > 0 {
            let day = day_label(state.first_at_ms);
            let last_day = day_label(state.last_at_ms);
            let tail = if day == last_day {
                String::new()
            } else {
                format!("{last_day}, ")
            };
            format!(
                "{day}, {} – {tail}{} · ",
                time_label(state.first_at_ms),
                time_label(state.last_at_ms)
            )
        } else {
            String::new()
        };
        format!("{range}{}", state.count_label)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(n: usize, at: i64, text: &str) -> Event {
        Event::User {
            n: Some(n),
            at: Some(at),
            text: text.to_owned(),
            queued: false,
            images: 0,
            pics: Vec::new(),
        }
    }

    fn assistant(at: i64, text: &str) -> Event {
        Event::Assistant {
            at: Some(at),
            text: text.to_owned(),
            cut: false,
        }
    }

    fn tool(name: &str, args: Args, ok: bool, status: &str, output: &str) -> Event {
        Event::Tool {
            name: name.to_owned(),
            args,
            output: output.to_owned(),
            ok,
            status: status.to_owned(),
            done: true,
        }
    }

    fn turn_end(at: i64, status: &str) -> Event {
        Event::TurnEnd {
            at: Some(at),
            status: status.to_owned(),
            summary: String::new(),
            kept: None,
        }
    }

    fn as_tool(item: &Item) -> &Tool {
        match &item.node {
            Node::Tool(tool) => tool,
            other => panic!("not a tool: {other:?}"),
        }
    }

    fn as_work(item: &Item) -> &Work {
        match &item.node {
            Node::Work(work) => work,
            other => panic!("not work: {other:?}"),
        }
    }

    fn as_turn(item: &Item) -> &Turn {
        match &item.node {
            Node::Turn(turn) => turn,
            other => panic!("not a turn: {other:?}"),
        }
    }

    fn all_tools(items: &[Item]) -> Vec<&Tool> {
        let mut tools = Vec::new();
        for item in items {
            match &item.node {
                Node::Tool(tool) => tools.push(tool),
                Node::Turn(turn) => tools.extend(all_tools(&turn.body)),
                Node::Work(work) => tools.extend(all_tools(&work.steps)),
                _ => {}
            }
        }
        tools
    }

    #[test]
    fn snapshot_replay_folds_work_in_event_order_and_keeps_the_answer() {
        let events = vec![
            Event::User {
                n: Some(0),
                at: Some(100),
                text: "Run the checks".to_owned(),
                queued: false,
                images: 0,
                pics: Vec::new(),
            },
            tool("bash", Args::bash("cargo test"), true, "1.0s", "ok"),
            assistant(101, "Tests pass. Checking the diff."),
            tool(
                "bash",
                Args::described("git diff", "Review changes"),
                true,
                "0.1s",
                "the diff",
            ),
            assistant(103, "All done."),
            turn_end(104, "done"),
        ];
        let conversation = Conversation::replay(events);
        let items = conversation.items();
        assert_eq!(items.len(), 3);
        assert!(matches!(items[0].node, Node::User(_)));
        let turn = as_turn(&items[1]);
        assert_eq!(turn.label, "Worked for 4s");
        assert!(!turn.live);
        assert_eq!(turn.body.len(), 3, "{:?}", turn.body);
        let first_work = as_work(&turn.body[0]);
        assert_eq!(as_tool(&first_work.steps[0]).command, "cargo test");
        assert!(
            matches!(&turn.body[1].node, Node::Say(say) if say.text == "Tests pass. Checking the diff.")
        );
        let second_work = as_work(&turn.body[2]);
        assert_eq!(as_tool(&second_work.steps[0]).description, "Review changes");
        let Node::Say(answer) = &items[2].node else {
            panic!("the answer stays in sight");
        };
        assert_eq!(answer.text, "All done.");
        assert!(answer.final_turn);
        assert_eq!(answer.ended_ms, 104_000);
    }

    #[test]
    fn streamed_text_reuses_one_node_across_block_ends_until_a_tool_closes_it() {
        let mut conversation = Conversation::new();
        conversation.apply(user(0, 1, "Explain"), 1_000);
        conversation.apply(Event::ModelCall, 1_000);
        for delta in ["## one", "\n```js\n", "notify();", "\n```\n"] {
            conversation.apply(
                Event::Text {
                    delta: delta.to_owned(),
                },
                1_000,
            );
        }
        conversation.apply(Event::BlockEnd, 1_000);
        conversation.apply(
            Event::Text {
                delta: "\n\n## two".to_owned(),
            },
            1_000,
        );

        let says: Vec<Item> = conversation
            .items()
            .iter()
            .filter(|item| matches!(item.node, Node::Say(_)))
            .cloned()
            .collect();
        assert_eq!(says.len(), 1);
        assert!(matches!(&says[0].node, Node::Say(say) if say.text.ends_with("## two")));

        conversation.apply(
            Event::ToolStart {
                name: "bash".to_owned(),
                args: Args::bash("true"),
            },
            1_000,
        );
        conversation.apply(
            Event::ToolEnd {
                output: String::new(),
                ok: true,
                status: "0.1s".to_owned(),
            },
            1_000,
        );
        conversation.apply(
            Event::Text {
                delta: "After the command.".to_owned(),
            },
            1_000,
        );
        let says: Vec<Item> = conversation
            .items()
            .iter()
            .filter(|item| matches!(item.node, Node::Say(_)))
            .cloned()
            .collect();
        assert_eq!(says.len(), 2, "a tool starts a new reply node");
    }

    #[test]
    fn tool_cards_keep_the_title_source_and_failure_rules() {
        let long = "界".repeat(140);
        let mut conversation = Conversation::new();
        conversation.apply(user(0, 1, "Run"), 1_000);
        conversation.apply(Event::ModelCall, 1_000);
        conversation.apply(
            Event::ToolStart {
                name: "bash".to_owned(),
                args: Args::described("printf '<script>x</script>'", format!("  {long}  ")),
            },
            1_000,
        );
        let tools = all_tools(conversation.items());
        let card = tools.first().expect("the running card");
        assert_eq!(card.description.chars().count(), 120);
        assert_eq!(card.command, "printf '<script>x</script>'");
        assert!(
            !card.open,
            "a title keeps the source closed until asked for"
        );
        assert!(card.running);

        conversation.apply(
            Event::ToolOutput {
                delta: "partial".to_owned(),
            },
            1_000,
        );
        conversation.apply(
            Event::ToolEnd {
                output: String::new(),
                ok: false,
                status: "exit 1".to_owned(),
            },
            1_001,
        );
        let tools = all_tools(conversation.items());
        let card = tools.first().expect("the failed card");
        assert!(card.failed && !card.stopped);
        assert!(card.open, "a failed command opens its error");
        assert_eq!(card.status, "exit 1");
        assert_eq!(card.output, "(no output)");

        conversation.apply(
            Event::ToolStart {
                name: "bash".to_owned(),
                args: Args::bash("sleep 5"),
            },
            1_002,
        );
        conversation.apply(
            Event::ToolEnd {
                output: "kept output".to_owned(),
                ok: false,
                status: "stopped".to_owned(),
            },
            1_003,
        );
        let tools = all_tools(conversation.items());
        assert_eq!(tools.len(), 2);
        assert!(tools[1].stopped && !tools[1].failed);
        assert_eq!(tools[1].output, "kept output");
    }

    #[test]
    fn a_finished_turn_labels_counts_and_never_opens_a_quiet_note_in_its_body() {
        let events = vec![
            Event::User {
                n: Some(0),
                at: Some(100),
                text: "Run checks".to_owned(),
                queued: false,
                images: 0,
                pics: Vec::new(),
            },
            Event::Shared {
                text: "shared\nsecond line".to_owned(),
            },
            tool("bash", Args::bash("false"), false, "exit 1", "failed"),
            tool("bash", Args::bash("sleep 5"), false, "stopped", ""),
            assistant(101, "Stopped"),
            turn_end(104, "done"),
        ];
        let conversation = Conversation::replay(events);
        let items = conversation.items();
        assert!(
            items
                .iter()
                .any(|item| matches!(&item.node, Node::Note(note)
                if note.text == "Shared with the model: second line"))
        );
        let turn = items
            .iter()
            .find_map(|item| match &item.node {
                Node::Turn(turn) => Some(turn),
                _ => None,
            })
            .expect("the folded turn");
        assert_eq!(turn.failed, 1);
        assert_eq!(turn.stopped, 1);
        assert_eq!(turn.label, "Worked for 4s");
        assert!(!turn.body.iter().any(Item::is_plain_note));
        assert!(
            items
                .iter()
                .any(|item| matches!(&item.node, Node::Say(say) if say.final_turn))
        );
    }

    #[test]
    fn a_short_turn_says_worked_and_a_live_one_shows_its_status() {
        let conversation = Conversation::replay(vec![
            user(0, 100, "Run"),
            tool("bash", Args::bash("true"), true, "0.1s", "ok"),
            assistant(100, "Done"),
            turn_end(100, "done"),
        ]);
        let items = conversation.items();
        assert_eq!(as_turn(&items[1]).label, "Worked");
    }

    #[test]
    fn live_work_folds_into_the_working_line_and_a_bad_status_adds_a_receipt() {
        let mut conversation = Conversation::new();
        conversation.apply(user(0, 100, "Go"), 100_000);
        conversation.apply(Event::ModelCall, 100_500);
        conversation.apply(
            Event::ToolStart {
                name: "bash".to_owned(),
                args: Args::described("pytest", "Run tests"),
            },
            101_000,
        );
        let turn = conversation
            .items()
            .iter()
            .find_map(|item| match &item.node {
                Node::Turn(turn) if turn.live => Some(turn),
                _ => None,
            })
            .expect("the working line");
        assert_eq!(turn.label, "Run tests");
        assert_eq!(turn.seconds, 1);
        let work = as_work(&turn.body[0]);
        assert_eq!(as_tool(&work.steps[0]).description, "Run tests");

        conversation.apply(
            Event::ToolEnd {
                output: "boom".to_owned(),
                ok: false,
                status: "exit 1".to_owned(),
            },
            102_000,
        );
        conversation.apply(
            Event::TurnEnd {
                at: Some(103),
                status: "error".to_owned(),
                summary: "provider failed".to_owned(),
                kept: None,
            },
            103_000,
        );
        let items = conversation.items();
        let receipt = items
            .iter()
            .find_map(|item| match &item.node {
                Node::Receipt(receipt) => Some(receipt),
                _ => None,
            })
            .unwrap();
        assert_eq!(receipt.text, "provider failed");
        assert!(receipt.error);
        let turn = items
            .iter()
            .find_map(|item| match &item.node {
                Node::Turn(turn) => Some(turn),
                _ => None,
            })
            .unwrap();
        assert_eq!(turn.failed, 1);
    }

    #[test]
    fn interrupted_streams_keep_the_cut_text_and_explain_what_the_model_keeps() {
        let mut conversation = Conversation::new();
        conversation.apply(user(0, 100, "Write"), 100_000);
        conversation.apply(Event::ModelCall, 100_000);
        conversation.apply(
            Event::Text {
                delta: "half a reply".to_owned(),
            },
            100_200,
        );
        conversation.apply(
            Event::TurnEnd {
                at: Some(101),
                status: "interrupted".to_owned(),
                summary: String::new(),
                kept: Some(true),
            },
            101_000,
        );
        let items = conversation.items();
        let say = items
            .iter()
            .find_map(|item| match &item.node {
                Node::Say(say) => Some(say),
                _ => None,
            })
            .unwrap();
        assert_eq!(say.text, "half a reply");
        assert_eq!(say.kind, SayKind::Cut);
        assert!(items.iter().any(|item| matches!(
            &item.node,
            Node::Note(note) if note.text == "Stopped mid-reply: the model has what it wrote so far."
        )));
        assert!(items.iter().any(
            |item| matches!(&item.node, Node::Receipt(receipt) if receipt.text == "Stopped"
                    && !receipt.error)
        ));
    }

    #[test]
    fn queued_messages_stay_out_of_the_timeline_and_out_of_the_fold() {
        let conversation = Conversation::replay(vec![
            user(0, 100, "First"),
            Event::User {
                n: None,
                at: Some(101),
                text: "Sent while working".to_owned(),
                queued: true,
                images: 0,
                pics: Vec::new(),
            },
            assistant(102, "Answer"),
            turn_end(103, "done"),
        ]);
        let turns = conversation.turns();
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].text, "First");
        assert!(
            conversation
                .items()
                .iter()
                .any(|item| matches!(&item.node, Node::User(User { queued: true, .. })))
        );
    }

    #[test]
    fn timeline_excerpts_and_fallbacks_match_the_rail() {
        assert_eq!(excerpt("  one \n two\t"), "one two");
        assert_eq!(excerpt("   "), "Attached image");
        assert_eq!(excerpt(&"x".repeat(300)).len(), EXCERPT_MAX);
        let conversation = Conversation::replay(vec![Event::User {
            n: Some(0),
            at: Some(10),
            text: String::new(),
            queued: false,
            images: 1,
            pics: Vec::new(),
        }]);
        assert_eq!(conversation.turns()[0].text, "Attached image");
        assert_eq!(conversation.turns()[0].at_ms, 10_000);
    }

    #[test]
    fn layout_folds_the_earliest_turns_into_equal_bars() {
        assert_eq!(Timeline::layout(4, 168), Plan { size: 1, bars: 0 });
        assert_eq!(Timeline::layout(143, 168), Plan { size: 20, bars: 7 });
        let turns = (0..143)
            .map(|index| TurnInfo {
                text: format!("question {index}"),
                at_ms: 1_732_500_000_000 + index as i64 * 120_000,
            })
            .collect();
        let mut timeline = Timeline::new(turns);
        timeline.fit(168);
        let marks = timeline.marks();
        assert_eq!(marks.len(), 10);
        let bars: Vec<&Mark> = marks.iter().filter(|mark| mark.group).collect();
        assert_eq!(bars.len(), 7);
        assert_eq!((bars[0].start, bars[0].end), (0, 19));
        assert_eq!((bars[6].start, bars[6].end), (120, 139));
        assert_eq!(
            marks[7..]
                .iter()
                .map(|mark| (mark.start, mark.end))
                .collect::<Vec<_>>(),
            vec![(140, 140), (141, 141), (142, 142)]
        );
        timeline.set_active(141);
        assert!(
            timeline
                .marks()
                .iter()
                .any(|mark| mark.current && mark.start == 141)
        );
        let preview = timeline.preview_at(0, 19).unwrap();
        assert_eq!(preview.rows.len(), 20);
        assert_eq!(preview.count_label, "20 turns · 1–20 of 143");
        assert_eq!(preview.title, "question 0");
        let single = timeline.preview_at(1, 1).unwrap();
        assert!(single.single);
        assert_eq!(single.position, "2 of 143");
        assert_eq!(timeline.marker_label(0, 19), "Turns 1–20: question 0");
    }

    #[test]
    fn the_active_mark_follows_the_scroll_and_the_last_turn_at_the_bottom() {
        let tops = [0.0, 100.0, 400.0];
        assert_eq!(Timeline::active_at(&tops, 64.0, false), 0);
        assert_eq!(Timeline::active_at(&tops, 200.0, false), 1);
        assert_eq!(Timeline::active_at(&tops, 500.0, false), 2);
        assert_eq!(Timeline::active_at(&tops, 0.0, true), 2);
        assert_eq!(Timeline::active_at(&[], 0.0, false), 0);
    }

    #[test]
    fn descriptions_outputs_and_durations_match_the_page() {
        assert_eq!(clean_description("  a   b\nc "), "a b c");
        assert_eq!(duration(1.4), "1s");
        assert_eq!(duration(59.6), "1m 0s");
        assert_eq!(duration(3725.0), "1h 2m");
        assert_eq!(ending("stopped_usage_limit"), "Usage limit reached.");
    }
}

#[cfg(all(test, target_arch = "wasm32"))]
mod browser_tests {
    use super::*;
    use wasm_bindgen::{JsCast, JsValue};
    use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};
    use web_sys::{Document, Element, HtmlElement};

    wasm_bindgen_test_configure!(run_in_browser);

    fn document() -> Document {
        web_sys::window().unwrap().document().unwrap()
    }

    fn host(document: &Document, height: i32) -> (Element, Element) {
        let wrapper = document.create_element("div").unwrap();
        let log = document.create_element("div").unwrap();
        log.set_attribute("id", "log").unwrap();
        log.set_attribute(
            "style",
            &format!("height:{height}px;width:400px;overflow:auto;position:relative"),
        )
        .unwrap();
        wrapper.append_child(&log).unwrap();
        document.body().unwrap().append_child(&wrapper).unwrap();
        (wrapper, log)
    }

    fn user(n: usize, at: i64, text: &str) -> Event {
        Event::User {
            n: Some(n),
            at: Some(at),
            text: text.to_owned(),
            queued: false,
            images: 0,
            pics: Vec::new(),
        }
    }

    fn tool(name: &str, args: Args, ok: bool, status: &str, output: &str) -> Event {
        Event::Tool {
            name: name.to_owned(),
            args,
            output: output.to_owned(),
            ok,
            status: status.to_owned(),
            done: true,
        }
    }

    fn turn_end(at: i64, status: &str) -> Event {
        Event::TurnEnd {
            at: Some(at),
            status: status.to_owned(),
            summary: String::new(),
            kept: None,
        }
    }

    fn text(element: &Element) -> String {
        element.text_content().unwrap_or_default()
    }

    fn has_class(element: &Element, class: &str) -> bool {
        element
            .class_name()
            .split_whitespace()
            .any(|name| name == class)
    }

    #[wasm_bindgen_test]
    fn untrusted_transcript_text_is_written_as_text_not_markup() {
        let document = document();
        let (wrapper, log) = host(&document, 200);
        let bad = "window.__freehandBad = true";
        let mut conversation = Conversation::new();
        conversation.apply(
            Event::User {
                n: Some(0),
                at: Some(1),
                text: format!("<img src=x onerror=\"{bad}\"> question"),
                queued: false,
                images: 0,
                pics: Vec::new(),
            },
            1_000,
        );
        conversation.apply(Event::ModelCall, 1_000);
        conversation.apply(
            Event::ToolStart {
                name: "bash".to_owned(),
                args: Args::described(
                    format!("printf '<script>{bad}</script>'"),
                    format!("<img src=x onerror=\"{bad}\">检查"),
                ),
            },
            1_100,
        );
        conversation.apply(
            Event::ToolOutput {
                delta: format!("<script>{bad}</script>"),
            },
            1_200,
        );
        conversation.apply(
            Event::ToolEnd {
                output: format!("<b>{bad}</b>"),
                ok: false,
                status: "exit 1".to_owned(),
            },
            1_300,
        );
        conversation.apply(
            Event::Text {
                delta: format!("<script>{bad}</script>"),
            },
            1_400,
        );
        conversation.apply(turn_end(2, "done"), 1_500);
        render(&conversation, &log).unwrap();

        assert!(log.query_selector("img").unwrap().is_none());
        assert!(log.query_selector("script").unwrap().is_none());
        assert!(log.query_selector("b").unwrap().is_none());
        assert_eq!(
            text(&log.query_selector(".you > .text").unwrap().unwrap()),
            format!("<img src=x onerror=\"{bad}\"> question")
        );
        assert_eq!(
            text(&log.query_selector(".tool-output").unwrap().unwrap()),
            format!("<b>{bad}</b>")
        );
        assert_eq!(
            text(&log.query_selector(".raw-command").unwrap().unwrap()),
            format!("printf '<script>{bad}</script>'")
        );
        assert!(
            log.query_selector(".say")
                .unwrap()
                .unwrap()
                .text_content()
                .unwrap()
                .contains(&format!("<script>{bad}</script>"))
        );
        let window = web_sys::window().unwrap();
        let touched = js_sys::Reflect::get(&window, &JsValue::from_str("__freehandBad")).unwrap();
        assert!(touched.is_undefined(), "no event handler from the text ran");
        wrapper.remove();
    }

    #[wasm_bindgen_test]
    fn streamed_deltas_keep_one_say_node_and_its_source() {
        let document = document();
        let (wrapper, log) = host(&document, 200);
        let mut conversation = Conversation::new();
        conversation.apply(user(0, 1, "Explain"), 1_000);
        conversation.apply(Event::ModelCall, 1_000);
        conversation.apply(
            Event::Text {
                delta: "one".to_owned(),
            },
            1_100,
        );
        render(&conversation, &log).unwrap();
        let first = log.query_selector(".say").unwrap().expect("the reply node");
        assert_eq!(text(&first), "one");

        conversation.apply(
            Event::Text {
                delta: " two".to_owned(),
            },
            1_200,
        );
        render(&conversation, &log).unwrap();
        let second = log.query_selector(".say").unwrap().unwrap();
        assert!(
            first.is_same_node(Some(&second)),
            "streaming keeps the node"
        );
        assert_eq!(text(&second), "one two");
        assert_eq!(second.get_attribute("data-raw").unwrap(), "one two");

        conversation.apply(Event::BlockEnd, 1_200);
        conversation.apply(
            Event::Text {
                delta: " three".to_owned(),
            },
            1_300,
        );
        render(&conversation, &log).unwrap();
        assert_eq!(log.query_selector_all(".say").unwrap().length(), 1);
        let third = log.query_selector(".say").unwrap().unwrap();
        assert!(first.is_same_node(Some(&third)));
        assert_eq!(text(&third), "one two three");

        conversation.apply(turn_end(2, "done"), 1_400);
        render(&conversation, &log).unwrap();
        let final_say = log
            .query_selector(".say.final")
            .unwrap()
            .expect("the answer");
        assert!(first.is_same_node(Some(&final_say)));
        assert!(
            final_say
                .query_selector(":scope > .foot > time")
                .unwrap()
                .is_some()
        );
        wrapper.remove();
    }

    #[wasm_bindgen_test]
    fn tool_cards_show_the_title_the_exact_source_and_the_failure() {
        let document = document();
        let (wrapper, log) = host(&document, 200);
        let mut conversation = Conversation::new();
        conversation.apply(user(0, 1, "Run the checks"), 1_000);
        conversation.apply(Event::ModelCall, 1_000);
        conversation.apply(
            Event::ToolStart {
                name: "bash".to_owned(),
                args: Args::described(
                    "uv run pytest -q\nprintf 'done\\n'",
                    "<img src=x onerror=\"window.badTitle=true\">检查 & 验证",
                ),
            },
            1_100,
        );
        render(&conversation, &log).unwrap();
        let step = log.query_selector(".turn.live .step").unwrap().unwrap();
        assert!(has_class(&step, "running"));
        assert_eq!(
            text(
                &step
                    .query_selector("summary .cmd.description")
                    .unwrap()
                    .unwrap()
            ),
            "<img src=x onerror=\"window.badTitle=true\">检查 & 验证"
        );
        assert_eq!(
            text(
                &step
                    .query_selector(":scope > .raw-command")
                    .unwrap()
                    .unwrap()
            ),
            "uv run pytest -q\nprintf 'done\\n'"
        );
        assert!(!step.has_attribute("open"));
        assert!(log.query_selector("img").unwrap().is_none());

        conversation.apply(
            Event::ToolOutput {
                delta: "streamed test output".to_owned(),
            },
            1_200,
        );
        render(&conversation, &log).unwrap();
        assert_eq!(
            text(
                &step
                    .query_selector(":scope > .tool-output")
                    .unwrap()
                    .unwrap()
            ),
            "streamed test output"
        );
        conversation.apply(
            Event::ToolEnd {
                output: "A test failed".to_owned(),
                ok: false,
                status: "exit 1".to_owned(),
            },
            1_300,
        );
        render(&conversation, &log).unwrap();
        let failed = log.query_selector(".turn.live .step").unwrap().unwrap();
        assert!(has_class(&failed, "failed"));
        assert!(failed.has_attribute("open"));
        assert_eq!(
            text(&failed.query_selector(".status").unwrap().unwrap()),
            "exit 1"
        );
        assert_eq!(
            text(
                &failed
                    .query_selector(":scope > .tool-output")
                    .unwrap()
                    .unwrap()
            ),
            "A test failed"
        );
        assert!(
            text(&log.query_selector(".turn.live > summary").unwrap().unwrap())
                .contains("检查 & 验证")
        );
        wrapper.remove();
    }

    #[wasm_bindgen_test]
    fn replay_folds_a_turn_and_labels_failures_and_stops() {
        let document = document();
        let (wrapper, log) = host(&document, 200);
        let conversation = Conversation::replay(vec![
            user(0, 100, "Run checks"),
            tool("bash", Args::bash("false"), false, "exit 1", "failed"),
            Event::Assistant {
                at: Some(102),
                text: "Checking the next one.".to_owned(),
                cut: false,
            },
            tool(
                "bash",
                Args::described("sleep 5", "Wait"),
                false,
                "stopped",
                "",
            ),
            Event::Assistant {
                at: Some(103),
                text: "Stopped".to_owned(),
                cut: false,
            },
            turn_end(104, "done"),
        ]);
        render(&conversation, &log).unwrap();
        let turn = log
            .query_selector(".turn")
            .unwrap()
            .expect("the folded turn");
        assert!(!turn.has_attribute("open"));
        let summary = text(&turn.query_selector(":scope > summary").unwrap().unwrap());
        assert!(summary.contains("Worked for 4s"), "{summary}");
        assert!(summary.contains("1 failed"), "{summary}");
        assert!(summary.contains("1 stopped"), "{summary}");
        assert_eq!(
            log.query_selector_all(".turn .work.cmds").unwrap().length(),
            2
        );
        let steps = log.query_selector_all(".turn .step").unwrap();
        assert_eq!(steps.length(), 2);
        let first = steps.get(0).unwrap().dyn_into::<Element>().unwrap();
        let second = steps.get(1).unwrap().dyn_into::<Element>().unwrap();
        assert_eq!(
            text(&first.query_selector("summary .cmd").unwrap().unwrap()),
            "false"
        );
        assert_eq!(
            text(&second.query_selector("summary .cmd").unwrap().unwrap()),
            "Wait"
        );
        assert_eq!(
            text(
                &second
                    .query_selector(":scope > .raw-command")
                    .unwrap()
                    .unwrap()
            ),
            "sleep 5"
        );
        assert_eq!(
            text(
                &first
                    .query_selector(":scope > .tool-output")
                    .unwrap()
                    .unwrap()
            ),
            "failed"
        );
        let answer = log
            .query_selector(".say.final")
            .unwrap()
            .expect("the answer");
        assert!(text(&answer).starts_with("Stopped"));
        assert_eq!(answer.get_attribute("data-raw").unwrap(), "Stopped");
        wrapper.remove();
    }

    #[wasm_bindgen_test]
    fn the_rail_measures_its_marks_previews_and_seeks() {
        let document = document();
        let (wrapper, log) = host(&document, 200);
        let events: Vec<Event> = (0..143)
            .map(|index| Event::User {
                n: Some(index),
                at: Some(1_732_500_000 + index as i64 * 120),
                text: format!("问题 {} <img src=x onerror=alert(1)>", index + 1),
                queued: false,
                images: 0,
                pics: Vec::new(),
            })
            .collect();
        let conversation = Conversation::replay(events);
        render(&conversation, &log).unwrap();
        let mut timeline = conversation.timeline();
        render_timeline(&mut timeline, &log).unwrap();
        let rail = log
            .parent_element()
            .unwrap()
            .query_selector(":scope > nav.timeline")
            .unwrap()
            .expect("the rail");
        assert!(!rail.has_attribute("hidden"));
        assert_eq!(
            wrapper
                .query_selector_all(".timeline-mark")
                .unwrap()
                .length(),
            10
        );
        let bars = log
            .parent_element()
            .unwrap()
            .query_selector_all(".timeline-mark.group")
            .unwrap();
        assert_eq!(bars.length(), 7);
        let current = log
            .parent_element()
            .unwrap()
            .query_selector(".timeline-mark[aria-current=step]")
            .unwrap()
            .expect("a current mark");
        assert_eq!(current.get_attribute("data-start").unwrap(), "0");

        timeline.show_preview(0, 19);
        render_timeline(&mut timeline, &log).unwrap();
        let preview = document.get_element_by_id("timeline-preview").unwrap();
        assert!(!preview.has_attribute("hidden"));
        assert_eq!(
            text(&preview.query_selector(".timeline-title").unwrap().unwrap()),
            "问题 1 <img src=x onerror=alert(1)>"
        );
        assert_eq!(
            preview
                .query_selector_all(".timeline-row")
                .unwrap()
                .length(),
            20
        );
        assert!(
            text(&preview.query_selector(".timeline-meta").unwrap().unwrap()).contains("20 turns")
        );
        assert!(preview.query_selector("img").unwrap().is_none());
        let expanded = log
            .parent_element()
            .unwrap()
            .query_selector(".timeline-mark[aria-expanded=true]")
            .unwrap()
            .expect("the preview's mark");
        assert_eq!(expanded.get_attribute("data-start").unwrap(), "0");

        assert!(seek(&log, 100, Motion::Instant).unwrap());
        let turns = log
            .query_selector_all(":scope > .you:not(.queued)")
            .unwrap();
        let wanted = turns.get(100).unwrap().dyn_into::<Element>().unwrap();
        assert!(
            document
                .active_element()
                .unwrap()
                .is_same_node(Some(&wanted))
        );
        assert!(log.scroll_top() > 0);

        log.set_scroll_top(log.scroll_height());
        render_timeline(&mut timeline, &log).unwrap();
        let last = log
            .parent_element()
            .unwrap()
            .query_selector(".timeline-mark[aria-current=step]")
            .unwrap()
            .expect("the last mark");
        assert_eq!(last.get_attribute("data-start").unwrap(), "142");

        timeline.show_preview(0, 0);
        render_timeline(&mut timeline, &log).unwrap();
        let single_meta = text(
            &document
                .get_element_by_id("timeline-preview")
                .unwrap()
                .query_selector(".timeline-meta")
                .unwrap()
                .unwrap(),
        );
        assert!(single_meta.contains("1 of 143"), "{single_meta}");
        assert!(single_meta.contains("2024"), "{single_meta}");
        wrapper.remove();
    }

    #[wasm_bindgen_test]
    fn one_turn_hides_the_rail_and_an_empty_one_leaves_it_empty() {
        let document = document();
        let (wrapper, log) = host(&document, 200);
        let conversation = Conversation::replay(vec![
            user(0, 100, "Only"),
            Event::Assistant {
                at: Some(101),
                text: "One answer".to_owned(),
                cut: false,
            },
            turn_end(102, "done"),
        ]);
        render(&conversation, &log).unwrap();
        let mut timeline = conversation.timeline();
        render_timeline(&mut timeline, &log).unwrap();
        let rail = log
            .parent_element()
            .unwrap()
            .query_selector(":scope > nav.timeline")
            .unwrap()
            .expect("the rail still exists");
        assert!(rail.has_attribute("hidden"));
        let preview = document.get_element_by_id("timeline-preview").unwrap();
        assert!(preview.has_attribute("hidden"));
        assert_eq!(
            log.query_selector_all(".timeline-mark").unwrap().length(),
            0
        );
        assert!(!seek(&log, 1, Motion::Instant).unwrap());
        wrapper.remove();
    }

    #[wasm_bindgen_test]
    fn collapsing_a_turn_and_a_step_survives_later_draws_and_the_end_of_the_turn() {
        let document = document();
        let (wrapper, log) = host(&document, 200);
        let mut conversation = Conversation::new();
        conversation.apply(user(0, 1, "Run"), 1_000);
        conversation.apply(Event::ModelCall, 1_000);
        conversation.apply(
            Event::ToolStart {
                name: "bash".to_owned(),
                args: Args::described("pytest -q", "Run tests"),
            },
            1_100,
        );
        render(&conversation, &log).unwrap();
        let live = log
            .query_selector(".turn.live")
            .unwrap()
            .expect("the live turn");
        live.set_attribute("open", "").unwrap();
        let step = log.query_selector(".step").unwrap().unwrap();
        assert!(!step.has_attribute("open"));
        step.set_attribute("open", "").unwrap();

        conversation.apply(
            Event::ToolOutput {
                delta: "running".to_owned(),
            },
            1_200,
        );
        render(&conversation, &log).unwrap();
        let same = log.query_selector(".turn.live").unwrap().unwrap();
        assert!(live.is_same_node(Some(&same)));
        assert!(
            same.has_attribute("open"),
            "a reader's fold is not reopened or closed by a draw"
        );
        assert!(
            log.query_selector(".step")
                .unwrap()
                .unwrap()
                .has_attribute("open")
        );

        conversation.apply(
            Event::ToolEnd {
                output: "ok".to_owned(),
                ok: true,
                status: "0.1s".to_owned(),
            },
            1_300,
        );
        conversation.apply(turn_end(2, "done"), 1_400);
        render(&conversation, &log).unwrap();
        let finished = log
            .query_selector(".turn")
            .unwrap()
            .expect("the folded turn");
        assert!(
            live.is_same_node(Some(&finished)),
            "the working line becomes the folded turn"
        );
        assert!(finished.has_attribute("open"));
        assert!(!has_class(&finished, "live"));
        wrapper.remove();
    }

    struct Bold;

    impl Markup for Bold {
        fn draw(&self, node: &Element, source: &str) -> Result<(), JsValue> {
            let document = node.owner_document().unwrap();
            let bold = document.create_element("b")?;
            bold.set_text_content(Some(source));
            node.append_child(&bold)?;
            Ok(())
        }
    }

    #[wasm_bindgen_test]
    fn the_markup_boundary_receives_the_plain_source_and_no_js_bridge_is_needed() {
        let document = document();
        let (wrapper, log) = host(&document, 200);
        let source = "**bold** <script>bad()</script>";
        let conversation = Conversation::replay(vec![
            user(0, 100, "Say it"),
            Event::Assistant {
                at: Some(101),
                text: source.to_owned(),
                cut: false,
            },
            turn_end(102, "done"),
        ]);
        render_with(&conversation, &log, &Bold).unwrap();
        let say = log.query_selector(".say").unwrap().expect("the reply");
        let bold = say
            .query_selector(":scope > b")
            .unwrap()
            .expect("the boundary drew it");
        assert_eq!(text(&bold), source);
        assert_eq!(say.get_attribute("data-raw").unwrap(), source);
        assert!(log.query_selector("script").unwrap().is_none());
        wrapper.remove();
    }

    #[wasm_bindgen_test]
    fn a_user_message_marks_its_number_and_time_for_the_rail() {
        let document = document();
        let (wrapper, log) = host(&document, 200);
        let mut conversation = Conversation::new();
        conversation.apply(user(4, 1_732_500_000, "hello"), 1_000);
        render(&conversation, &log).unwrap();
        let node = log.query_selector(".you").unwrap().unwrap();
        assert_eq!(node.get_attribute("data-n").unwrap(), "4");
        assert_eq!(node.get_attribute("data-at").unwrap(), "1732500000000");
        assert!(node.dyn_ref::<HtmlElement>().is_some());
        wrapper.remove();
    }

    #[wasm_bindgen_test]
    fn a_queued_message_is_tagged_and_kept_out_of_the_rail() {
        let document = document();
        let (wrapper, log) = host(&document, 200);
        let conversation = Conversation::replay(vec![
            user(0, 100, "First"),
            Event::User {
                n: None,
                at: Some(101),
                text: "While working".to_owned(),
                queued: true,
                images: 0,
                pics: Vec::new(),
            },
            Event::Assistant {
                at: Some(102),
                text: "Answer".to_owned(),
                cut: false,
            },
            turn_end(103, "done"),
        ]);
        render(&conversation, &log).unwrap();
        let queued = log
            .query_selector(".you.queued")
            .unwrap()
            .expect("the queued message");
        assert_eq!(text(&queued), "Sent while the model workedWhile working");
        assert_eq!(conversation.turns().len(), 1);
        wrapper.remove();
    }
}
