//! The input surface without a terminal: editing, history, completion and the key meanings.

use std::fs::OpenOptions;
use std::io::Write;
use std::time::{Duration, Instant};

use freehand::tui::input::{
    CTRL_C_WINDOW, Completer, Completion, ESC_WINDOW, InputEditor, InputEvent, InputHistory,
    KeyCode, KeyPress, Modifiers,
};

fn editor() -> InputEditor {
    InputEditor::new(InputHistory::in_memory())
}

fn entries(input: &InputEditor) -> Vec<&str> {
    input
        .history()
        .entries()
        .iter()
        .map(String::as_str)
        .collect()
}

fn press(editor: &mut InputEditor, code: KeyCode) -> InputEvent {
    editor.handle_key(KeyPress::new(code, Modifiers::NONE))
}

fn control(editor: &mut InputEditor, c: char) -> InputEvent {
    editor.handle_key(KeyPress::new(KeyCode::Char(c), Modifiers::CONTROL))
}

fn type_text(editor: &mut InputEditor, text: &str) -> InputEvent {
    let mut event = InputEvent::None;
    for c in text.chars() {
        event = press(editor, KeyCode::Char(c));
    }
    event
}

fn commands() -> FixtureCompleter {
    FixtureCompleter
}

struct FixtureCompleter;

impl Completer for FixtureCompleter {
    fn completions(&self, before: &str) -> Vec<Completion> {
        if before == "/he" || before == "/h" {
            return vec![
                Completion::new("/help")
                    .description("show commands")
                    .submit(false),
                Completion::new("/hello").submit(false),
            ];
        }
        if before.starts_with("@sr") {
            return vec![Completion::new("@src/").label("src/")];
        }
        Vec::new()
    }
}

struct SubmitCompleter;

impl Completer for SubmitCompleter {
    fn completions(&self, before: &str) -> Vec<Completion> {
        if before == "/qu" {
            return vec![Completion::new("/quit").submit(true)];
        }
        Vec::new()
    }
}

#[test]
fn shift_enter_alt_enter_and_ctrl_j_add_a_line_instead_of_sending() {
    for newline in [
        KeyPress::new(KeyCode::Enter, Modifiers::SHIFT),
        KeyPress::new(KeyCode::Enter, Modifiers::ALT),
        KeyPress::new(KeyCode::Char('j'), Modifiers::CONTROL),
    ] {
        let mut input = editor();
        type_text(&mut input, "one");
        assert_eq!(input.handle_key(newline), InputEvent::None);
        type_text(&mut input, "two");
        assert_eq!(
            press(&mut input, KeyCode::Enter),
            InputEvent::Submit("one\ntwo".to_owned())
        );
    }
}

#[test]
fn a_backslash_before_the_cursor_starts_a_new_line() {
    let mut input = editor();
    type_text(&mut input, "ab\\cd");
    press(&mut input, KeyCode::Left);
    press(&mut input, KeyCode::Left);
    assert_eq!(press(&mut input, KeyCode::Enter), InputEvent::None);
    assert_eq!(input.text(), "ab\ncd");
}

#[test]
fn arrows_move_inside_a_multiline_message_before_history() {
    let mut input = editor();
    input.set_draft("one\ntwo");
    press(&mut input, KeyCode::Up);
    assert_eq!(input.cursor(), 3);
    press(&mut input, KeyCode::Up);
    assert_eq!(input.cursor(), 3);
    press(&mut input, KeyCode::Down);
    assert_eq!(input.cursor(), 7);
}

#[test]
fn up_and_down_walk_history_and_restore_the_typed_draft() {
    let mut history = InputHistory::in_memory();
    history.record("first").unwrap();
    history.record("second").unwrap();
    let mut input = InputEditor::new(history);
    input.set_draft("draft");

    press(&mut input, KeyCode::Up);
    assert_eq!(input.text(), "second");
    press(&mut input, KeyCode::Up);
    assert_eq!(input.text(), "first");
    press(&mut input, KeyCode::Down);
    assert_eq!(input.text(), "second");
    press(&mut input, KeyCode::Down);
    assert_eq!(input.text(), "draft");
}

#[test]
fn submitting_records_a_message_once() {
    let mut input = editor();
    type_text(&mut input, "hello");
    assert_eq!(
        press(&mut input, KeyCode::Enter),
        InputEvent::Submit("hello".to_owned())
    );
    assert_eq!(entries(&input), vec!["hello"]);

    press(&mut input, KeyCode::Enter);
    assert_eq!(entries(&input), vec!["hello"]);

    input.set_draft("   ");
    press(&mut input, KeyCode::Enter);
    assert_eq!(entries(&input), vec!["hello"]);
}

#[test]
fn ctrl_c_clears_the_draft_and_up_brings_it_back() {
    let mut input = editor();
    type_text(&mut input, "keep me");
    assert_eq!(control(&mut input, 'c'), InputEvent::Cancel);
    assert_eq!(input.text(), "");
    assert_eq!(entries(&input), vec!["keep me"]);
    assert!(input.status().unwrap().contains("Cleared"));

    press(&mut input, KeyCode::Up);
    assert_eq!(input.text(), "keep me");
}

#[test]
fn ctrl_c_quits_only_on_a_second_press_on_an_empty_input() {
    let mut input = editor();
    let start = Instant::now();
    assert_eq!(
        input.handle_key_at(KeyPress::new(KeyCode::Char('c'), Modifiers::CONTROL), start),
        InputEvent::None
    );
    assert_eq!(
        input.handle_key_at(
            KeyPress::new(KeyCode::Char('c'), Modifiers::CONTROL),
            start + Duration::from_millis(500)
        ),
        InputEvent::Exit
    );

    let mut slow = editor();
    let start = Instant::now();
    assert_eq!(
        slow.handle_key_at(KeyPress::new(KeyCode::Char('c'), Modifiers::CONTROL), start),
        InputEvent::None
    );
    assert_eq!(
        slow.handle_key_at(
            KeyPress::new(KeyCode::Char('c'), Modifiers::CONTROL),
            start + CTRL_C_WINDOW + Duration::from_millis(1)
        ),
        InputEvent::None
    );
}

#[test]
fn ctrl_d_deletes_on_text_and_quits_only_on_empty_input() {
    let mut input = editor();
    type_text(&mut input, "ab");
    press(&mut input, KeyCode::Left);
    assert_eq!(control(&mut input, 'd'), InputEvent::None);
    assert_eq!(input.text(), "a");
    assert_eq!(control(&mut input, 'u'), InputEvent::None);
    assert_eq!(input.text(), "");
    assert_eq!(control(&mut input, 'd'), InputEvent::Exit);
}

#[test]
fn busy_ctrl_c_interrupts_and_keeps_the_draft() {
    let mut input = editor();
    input.set_busy(true);
    type_text(&mut input, "work");
    assert_eq!(control(&mut input, 'c'), InputEvent::Interrupt);
    assert_eq!(input.text(), "work");
    assert_eq!(
        press(&mut input, KeyCode::Enter),
        InputEvent::Submit("work".to_owned())
    );
    assert_eq!(press(&mut input, KeyCode::Esc), InputEvent::Interrupt);
    assert_eq!(input.text(), "work");
}

#[test]
fn busy_ctrl_d_asks_before_it_quits() {
    let mut input = editor();
    input.set_busy(true);
    let start = Instant::now();
    assert_eq!(
        input.handle_key_at(KeyPress::new(KeyCode::Char('d'), Modifiers::CONTROL), start),
        InputEvent::None
    );
    assert!(input.status().unwrap().contains("Ctrl-D again"));
    assert_eq!(
        input.handle_key_at(
            KeyPress::new(KeyCode::Char('d'), Modifiers::CONTROL),
            start + Duration::from_secs(1)
        ),
        InputEvent::Exit
    );
}

#[test]
fn esc_twice_clears_typed_text_or_asks_to_rewind() {
    let mut input = editor();
    type_text(&mut input, "gone");
    let start = Instant::now();
    assert_eq!(
        input.handle_key_at(KeyPress::new(KeyCode::Esc, Modifiers::NONE), start),
        InputEvent::None
    );
    assert_eq!(
        input.handle_key_at(
            KeyPress::new(KeyCode::Esc, Modifiers::NONE),
            start + ESC_WINDOW
        ),
        InputEvent::Cancel
    );
    assert_eq!(entries(&input), vec!["gone"]);

    let mut empty = editor();
    let start = Instant::now();
    empty.handle_key_at(KeyPress::new(KeyCode::Esc, Modifiers::NONE), start);
    assert_eq!(
        empty.handle_key_at(
            KeyPress::new(KeyCode::Esc, Modifiers::NONE),
            start + Duration::from_millis(100)
        ),
        InputEvent::Rewind
    );
}

#[test]
fn nothing_is_written_until_a_candidate_is_done() {
    let mut input = editor().with_completer(commands());
    type_text(&mut input, "/he");
    assert_eq!(input.menu().len(), 2);
    assert_eq!(press(&mut input, KeyCode::Tab), InputEvent::None);
    assert_eq!(input.text(), "/help");
    assert!(input.menu().is_empty());
    assert_eq!(
        press(&mut input, KeyCode::Enter),
        InputEvent::Submit("/help".to_owned())
    );
}

#[test]
fn enter_takes_a_menu_row_and_a_submit_row_sends_in_one_press() {
    let mut input = editor().with_completer(commands());
    type_text(&mut input, "/he");
    assert_eq!(press(&mut input, KeyCode::Enter), InputEvent::None);
    assert_eq!(input.text(), "/help");

    let mut submit = editor().with_completer(SubmitCompleter);
    type_text(&mut submit, "/qu");
    assert_eq!(
        press(&mut submit, KeyCode::Enter),
        InputEvent::Submit("/quit".to_owned())
    );
}

#[test]
fn arrows_pick_a_menu_row_and_tab_inserts_a_file_candidate() {
    let mut input = editor().with_completer(commands());
    type_text(&mut input, "/he");
    press(&mut input, KeyCode::Down);
    assert_eq!(input.menu_index(), 1);
    press(&mut input, KeyCode::Tab);
    assert_eq!(input.text(), "/hello");

    let mut files = editor().with_completer(commands());
    type_text(&mut files, "@sr");
    press(&mut files, KeyCode::Tab);
    assert_eq!(files.text(), "@src/");
}

#[test]
fn escaping_closes_the_menu_before_it_arms_the_clear() {
    let mut input = editor().with_completer(commands());
    type_text(&mut input, "/he");
    press(&mut input, KeyCode::Esc);
    assert!(input.menu().is_empty());
    press(&mut input, KeyCode::Up);
    assert_eq!(input.text(), "/he");
}

#[test]
fn ctrl_r_searches_history_and_esc_puts_the_draft_back() {
    let mut history = InputHistory::in_memory();
    history.record("fix parser").unwrap();
    history.record("write docs").unwrap();
    history.record("fix tests").unwrap();
    let mut input = InputEditor::new(history);
    input.set_draft("draft");
    control(&mut input, 'r');
    assert_eq!(input.text(), "fix tests");
    type_text(&mut input, "docs");
    assert_eq!(input.text(), "write docs");
    assert_eq!(press(&mut input, KeyCode::Enter), InputEvent::None);
    assert_eq!(input.text(), "write docs");
    assert_eq!(
        entries(&input),
        vec!["draft", "fix tests", "write docs", "fix parser"]
    );

    let mut cancelled = InputEditor::new({
        let mut history = InputHistory::in_memory();
        history.record("fix parser").unwrap();
        history
    });
    cancelled.set_draft("draft");
    control(&mut cancelled, 'r');
    assert_eq!(cancelled.text(), "fix parser");
    press(&mut cancelled, KeyCode::Esc);
    assert_eq!(cancelled.text(), "draft");
}

#[test]
fn the_view_puts_the_cursor_after_the_text_and_wraps_by_width() {
    let mut input = editor();
    input.set_draft("ab");
    let view = input.render(20);
    assert_eq!(view.lines, vec!["› ab".to_owned()]);
    assert_eq!((view.cursor_row, view.cursor_column), (0, 4));

    input.set_draft("a\nbb");
    let view = input.render(20);
    assert_eq!(view.lines, vec!["› a".to_owned(), "  bb".to_owned()]);
    assert_eq!((view.cursor_row, view.cursor_column), (1, 4));

    input.set_draft("abcdef");
    let view = input.render(6);
    assert_eq!(view.lines, vec!["› abcd".to_owned(), "  ef".to_owned()]);
    assert_eq!((view.cursor_row, view.cursor_column), (1, 4));

    input.set_draft("你a");
    let view = input.render(20);
    assert_eq!((view.cursor_row, view.cursor_column), (0, 5));
}

#[test]
fn the_view_shows_candidates_and_the_flash() {
    let mut input = editor().with_completer(commands());
    type_text(&mut input, "/he");
    let view = input.render(40);
    assert!(view.lines.iter().any(|line| line.contains("/help")));
    assert!(view.lines.iter().any(|line| line.contains("show commands")));

    control(&mut input, 'c');
    let view = input.render(40);
    assert!(view.lines.iter().any(|line| line.contains("Cleared")));
}

#[test]
fn a_draft_can_be_prefilled_and_a_returned_message_goes_before_it() {
    let mut input = editor();
    input.set_draft("hello");
    assert_eq!(input.cursor(), 5);
    input.prepend_draft("queued");
    assert_eq!(input.text(), "queued\n\nhello");
    assert_eq!(input.cursor(), 6);

    let mut empty = editor();
    empty.prepend_draft("queued");
    assert_eq!(empty.text(), "queued");

    let mut cleared = editor().with_completer(commands());
    type_text(&mut cleared, "/he");
    cleared.set_draft("x");
    assert!(cleared.menu().is_empty());
}

#[test]
fn the_history_file_keeps_this_folders_messages_first() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("history");
    let a = root.path().join("a");
    let b = root.path().join("b");

    let mut first = InputHistory::load(&path, &a).unwrap();
    first.record("from a").unwrap();
    let mut second = InputHistory::load(&path, &b).unwrap();
    second.record("from b").unwrap();
    let mut file = OpenOptions::new().append(true).open(&path).unwrap();
    writeln!(file, "\n# 2025-01-01 00:00:00\n+old entry").unwrap();

    let loaded = InputHistory::load(&path, &a).unwrap();
    let loaded_entries: Vec<&str> = loaded.entries().iter().map(String::as_str).collect();
    assert_eq!(loaded_entries, vec!["from a", "old entry", "from b"]);

    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("# "));
    assert!(text.contains("+from a"));
    assert!(text.contains("+from b"));
}

#[test]
fn a_missing_history_file_is_empty_and_a_repeat_is_not_stored_twice() {
    let root = tempfile::tempdir().unwrap();
    let mut history = InputHistory::load(root.path().join("history"), root.path()).unwrap();
    assert!(history.entries().is_empty());
    history.record("same").unwrap();
    history.record("same").unwrap();
    let recorded_entries: Vec<&str> = history.entries().iter().map(String::as_str).collect();
    assert_eq!(recorded_entries, vec!["same"]);
}

#[test]
fn vim_mode_has_normal_and_insert_modes() {
    let mut input = editor();
    input.set_vim(true);
    type_text(&mut input, "hello world");
    assert_eq!(input.text(), "hello world");

    press(&mut input, KeyCode::Esc);
    assert!(input.vim_normal());
    press(&mut input, KeyCode::Char('0'));
    press(&mut input, KeyCode::Char('x'));
    press(&mut input, KeyCode::Char('x'));
    assert_eq!(input.text(), "llo world");

    press(&mut input, KeyCode::Char('A'));
    assert!(!input.vim_normal());
    type_text(&mut input, "!");
    assert_eq!(input.text(), "llo world!");

    // Esc in insert mode enters normal mode; the next two leave their usual clear meaning.
    press(&mut input, KeyCode::Esc);
    assert!(input.vim_normal());
    press(&mut input, KeyCode::Esc);
    assert_eq!(press(&mut input, KeyCode::Esc), InputEvent::Cancel);
    assert_eq!(input.text(), "");

    press(&mut input, KeyCode::Char('i'));
    type_text(&mut input, "again");
    assert_eq!(input.text(), "again");
    input.set_vim(false);
    assert!(!input.vim() && !input.vim_normal());
}

#[test]
fn mouse_capture_is_on_until_it_is_turned_off() {
    let mut input = editor();
    assert!(input.mouse());
    input.set_mouse(false);
    assert!(!input.mouse());
    input.set_mouse(true);
    assert!(input.mouse());
}

#[test]
fn an_empty_picker_has_nothing_to_choose() {
    assert_eq!(
        freehand::tui::input::choose("Copy which code block?", &[]).unwrap(),
        None
    );
}
