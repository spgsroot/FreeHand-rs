//! The person's integrated terminals, ported from `freehand/terminals.py`.
//!
//! A terminal is a real pseudo-terminal with its own session and controlling terminal, the
//! `TERM`/`COLORTERM` environment and the folder it was opened in. It is deliberately outside the
//! agent: nothing here registers a tool, forwards output into a prompt or listens on a socket.
//! Bytes move only when [`Terminal::write`] writes them and [`Terminal::read`] hands back what the
//! reader thread decoded.
//!
//! The reader decodes UTF-8 incrementally: an incomplete sequence is held until the rest arrives,
//! and an invalid one becomes `U+FFFD`, so a cursor never lands inside a character. Scrollback is
//! capped at [`MAX_OUTPUT_CHARS`] characters; trimming moves the window's base by the number of
//! dropped characters, which lets a poll with a stale cursor ask for a reset instead of a wrong
//! suffix. Closing signals the whole process group, first with `SIGHUP` and then `SIGKILL`, and
//! waits for the child, so no terminal or process is left behind.

use std::ffi::CStr;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;

/// The window a new terminal starts with, as in `terminals.py`.
pub const DEFAULT_ROWS: u16 = 30;
pub const DEFAULT_COLS: u16 = 100;
/// How many characters of scrollback one terminal keeps.
pub const MAX_OUTPUT_CHARS: usize = 1_000_000;
/// One paste may not exceed this many UTF-8 bytes, as in `terminals.py`.
pub const MAX_INPUT_BYTES: usize = 65_536;

const READ_CHUNK: usize = 16_384;
const INPUT_TIMEOUT: Duration = Duration::from_secs(2);
const INPUT_POLL: Duration = Duration::from_millis(100);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
const REAP_POLL: Duration = Duration::from_millis(10);

/// Why a terminal operation was refused. The messages are the ones `terminals.py` shows.
#[derive(Debug)]
pub enum Error {
    /// The shell exited; a new terminal needs a new [`Terminal`].
    Exited,
    /// The paste was longer than [`MAX_INPUT_BYTES`].
    TooLarge,
    /// The PTY accepted only part of the paste before the two-second deadline.
    Blocked,
    /// The slave side is gone, usually because the shell closed it.
    Closed,
    Io(io::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Exited => formatter.write_str("This terminal has exited. Start a new terminal."),
            Self::TooLarge => formatter.write_str("Terminal input is limited to 64 KB."),
            Self::Blocked => formatter.write_str(
                "Terminal input is blocked; only part of the paste may have been accepted.",
            ),
            Self::Closed => formatter.write_str("This terminal has closed."),
            Self::Io(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// One poll's answer, matching the dict `Terminal.read` returns in `terminals.py`.
#[derive(Debug, Serialize)]
pub struct Snapshot {
    pub id: String,
    pub cwd: String,
    pub owner: String,
    pub started: f64,
    pub name: String,
    /// The text from the requested cursor on, or from the start after a reset.
    pub output: String,
    /// The cursor fell behind the scrollback's base and `output` restarts at the oldest character.
    pub reset: bool,
    /// The character position to pass to the next [`Terminal::read`].
    pub cursor: usize,
    /// The shell's exit code, negative for a signal, or `None` while it runs.
    pub exit: Option<i32>,
}

/// The shell a new terminal runs: `$SHELL`, or `/bin/bash` when it is unset or empty.
pub fn default_shell() -> PathBuf {
    std::env::var_os("SHELL")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/bin/bash"))
}

/// A user-operated PTY. Dropping it closes the session and reaps the child.
pub struct Terminal {
    shared: Arc<Shared>,
    reader: Mutex<Option<JoinHandle<()>>>,
}

struct Shared {
    id: String,
    owner: String,
    cwd: String,
    name: Mutex<String>,
    started: f64,
    master: Mutex<Option<OwnedFd>>,
    pid: libc::pid_t,
    child: Mutex<Child>,
    output: Mutex<Output>,
}

impl Terminal {
    /// Open the person's shell (`$SHELL`, or `/bin/bash`) in `cwd`.
    pub fn open(cwd: impl AsRef<Path>, owner: &str) -> io::Result<Self> {
        Self::open_with(cwd, owner, &default_shell())
    }

    /// Open `shell` as an interactive shell in `cwd`; tests use this to avoid a real profile.
    pub fn open_with(cwd: impl AsRef<Path>, owner: &str, shell: &Path) -> io::Result<Self> {
        let cwd = cwd.as_ref();
        let id = terminal_id()?;
        let (master, slave) = open_pty()?;
        set_window_size(slave.as_raw_fd(), DEFAULT_ROWS, DEFAULT_COLS)?;
        let stdout = slave.try_clone()?;
        let stderr = slave.try_clone()?;
        let mut command = Command::new(shell);
        command
            .arg("-i")
            .current_dir(cwd)
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .stdin(Stdio::from(slave))
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(stderr));
        // setsid gives the child a new session and process group; the terminal claims the slave
        // as its controlling terminal before exec, as `terminal_child.py` does in its fresh
        // interpreter. stdio is already dup2'd onto 0,1,2 when this closure runs.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(io::Error::last_os_error());
                }
                if libc::ioctl(libc::STDIN_FILENO, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command.spawn()?;
        let pid = child.id() as libc::pid_t;
        let shared = Arc::new(Shared {
            id,
            owner: owner.to_owned(),
            cwd: cwd.to_string_lossy().into_owned(),
            name: Mutex::new(String::new()),
            started: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|elapsed| elapsed.as_secs_f64())
                .unwrap_or(0.0),
            master: Mutex::new(Some(master)),
            pid,
            child: Mutex::new(child),
            output: Mutex::new(Output::default()),
        });
        let reader = {
            let shared = Arc::clone(&shared);
            thread::Builder::new()
                .name("freehand-terminal".to_owned())
                .spawn(move || read_stream(shared))
        };
        let reader = match reader {
            Ok(reader) => reader,
            Err(error) => {
                abort(&shared);
                return Err(error);
            }
        };
        Ok(Self {
            shared,
            reader: Mutex::new(Some(reader)),
        })
    }

    pub fn id(&self) -> &str {
        &self.shared.id
    }

    /// The conversation that opened this terminal; only its owner may drive it.
    pub fn owner(&self) -> &str {
        &self.shared.owner
    }

    pub fn cwd(&self) -> &str {
        &self.shared.cwd
    }

    pub fn name(&self) -> String {
        lock(&self.shared.name).clone()
    }

    pub fn set_name(&self, name: &str) {
        *lock(&self.shared.name) = name.to_owned();
    }

    /// The shell's process id; it is also the process-group id.
    pub fn pid(&self) -> u32 {
        self.shared.pid as u32
    }

    /// Whether the shell is still running, polling the child for an exit.
    pub fn running(&self) -> bool {
        self.exit_status().is_none()
    }

    /// The shell's exit code, negative for a signal, or `None` while it runs.
    pub fn exit_status(&self) -> Option<i32> {
        // A close holds the child while it waits; report the shell as running rather than stall a
        // poll on the server's loop, which must answer `/api/ping` while the close is in progress.
        let mut child = match self.shared.child.try_lock() {
            Ok(child) => child,
            Err(_) => return None,
        };
        match child.try_wait() {
            Ok(Some(status)) => Some(exit_code(status)),
            _ => None,
        }
    }

    /// The suffix after `after` and the cursor to ask with next time.
    ///
    /// A cursor at or past the current one returns an empty suffix; a cursor below the trimmed
    /// base returns everything still kept and `reset: true`.
    pub fn read(&self, after: usize) -> Snapshot {
        let output = lock(&self.shared.output);
        let (text, reset, cursor) = output.suffix(after);
        let name = lock(&self.shared.name).clone();
        Snapshot {
            id: self.shared.id.clone(),
            cwd: self.shared.cwd.clone(),
            owner: self.shared.owner.clone(),
            started: self.shared.started,
            name,
            output: text,
            reset,
            cursor,
            exit: self.exit_status(),
        }
    }

    /// Send text to the shell, waiting for the PTY to accept it.
    pub fn write(&self, text: &str) -> Result<(), Error> {
        if self.exit_status().is_some() {
            return Err(Error::Exited);
        }
        let mut bytes = text.as_bytes();
        if bytes.len() > MAX_INPUT_BYTES {
            return Err(Error::TooLarge);
        }
        let master = lock(&self.shared.master);
        let fd = master.as_ref().ok_or(Error::Closed)?.as_raw_fd();
        let deadline = Instant::now() + INPUT_TIMEOUT;
        while !bytes.is_empty() {
            if Instant::now() >= deadline {
                return Err(Error::Blocked);
            }
            let written = unsafe { libc::write(fd, bytes.as_ptr().cast(), bytes.len()) };
            if written > 0 {
                bytes = &bytes[written as usize..];
                continue;
            }
            let error = io::Error::last_os_error();
            match error.kind() {
                io::ErrorKind::Interrupted => {}
                io::ErrorKind::WouldBlock => wait_writable(fd, INPUT_POLL),
                _ => return Err(Error::Closed),
            }
        }
        Ok(())
    }

    /// Set the window size, clamped as `terminals.py` does, and signal the foreground group.
    pub fn resize(&self, rows: u16, cols: u16) -> io::Result<()> {
        let mut child = lock(&self.shared.child);
        if child.try_wait()?.is_some() {
            return Ok(());
        }
        let master = lock(&self.shared.master);
        if let Some(fd) = master.as_ref() {
            set_window_size(fd.as_raw_fd(), rows.clamp(2, 200), cols.clamp(10, 500))?;
        }
        signal_group(self.shared.pid, libc::SIGWINCH)
    }

    /// Hang up the session, kill it after [`CLOSE_TIMEOUT`] if it lingers, and join the reader.
    pub fn close(&self) {
        let mut child = lock(&self.shared.child);
        if child.try_wait().ok().flatten().is_none() {
            let _ = signal_group(self.shared.pid, libc::SIGHUP);
            if wait_child(&mut child, CLOSE_TIMEOUT).is_none() {
                let _ = signal_group(self.shared.pid, libc::SIGKILL);
                let _ = wait_child(&mut child, CLOSE_TIMEOUT);
            }
        }
        drop(child);
        if let Some(reader) = lock(&self.reader).take() {
            let _ = reader.join();
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.close();
    }
}

#[derive(Default)]
struct Output {
    text: String,
    /// Characters in `text`; kept incrementally so the cursor is character-based, not byte-based.
    chars: usize,
    /// Characters dropped from the front; a cursor below this has fallen out of the window.
    offset: usize,
    decoder: Decoder,
}

impl Output {
    fn append(&mut self, bytes: &[u8]) {
        let text = self.decoder.decode(bytes);
        if text.is_empty() {
            return;
        }
        self.chars += text.chars().count();
        self.text.push_str(&text);
        let excess = self.chars.saturating_sub(MAX_OUTPUT_CHARS);
        if excess > 0 {
            let cut = self
                .text
                .char_indices()
                .nth(excess)
                .map(|(index, _)| index)
                .unwrap_or(self.text.len());
            self.text.drain(..cut);
            self.chars -= excess;
            self.offset += excess;
        }
    }

    fn suffix(&self, after: usize) -> (String, bool, usize) {
        let start = after.saturating_sub(self.offset).min(self.chars);
        let byte = if start == self.chars {
            self.text.len()
        } else {
            self.text
                .char_indices()
                .nth(start)
                .map(|(index, _)| index)
                .unwrap_or(self.text.len())
        };
        (
            self.text[byte..].to_owned(),
            after < self.offset,
            self.offset + self.chars,
        )
    }
}

/// An incremental UTF-8 decoder: incomplete tails wait for the next chunk, invalid bytes become
/// one `U+FFFD`, as Python's `codecs` decoder with `"replace"` does.
#[derive(Default)]
struct Decoder {
    pending: Vec<u8>,
}

impl Decoder {
    fn decode(&mut self, bytes: &[u8]) -> String {
        let mut buffer = std::mem::take(&mut self.pending);
        buffer.extend_from_slice(bytes);
        let mut text = String::with_capacity(buffer.len());
        let mut rest = &buffer[..];
        loop {
            match std::str::from_utf8(rest) {
                Ok(whole) => {
                    text.push_str(whole);
                    break;
                }
                Err(error) => {
                    let valid = error.valid_up_to();
                    // `valid_up_to` always lands on a character boundary.
                    text.push_str(unsafe { std::str::from_utf8_unchecked(&rest[..valid]) });
                    match error.error_len() {
                        Some(length) => {
                            text.push(char::REPLACEMENT_CHARACTER);
                            rest = &rest[valid + length..];
                        }
                        None => {
                            self.pending = rest[valid..].to_vec();
                            break;
                        }
                    }
                }
            }
        }
        text
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Open a PTY pair. The slave is duplicated above the standard fds so the child's dup2 can
/// replace 0,1,2 without the close-on-exec flag closing the original before exec.
fn open_pty() -> io::Result<(OwnedFd, OwnedFd)> {
    // `ptsname` returns a pointer into shared storage, so PTY creation is serialized.
    static NAMES: Mutex<()> = Mutex::new(());
    let _names = lock(&NAMES);
    let master = unsafe { libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY) };
    if master < 0 {
        return Err(io::Error::last_os_error());
    }
    let master = unsafe { OwnedFd::from_raw_fd(master) };
    if unsafe { libc::grantpt(master.as_raw_fd()) } != 0
        || unsafe { libc::unlockpt(master.as_raw_fd()) } != 0
    {
        return Err(io::Error::last_os_error());
    }
    let name = unsafe { libc::ptsname(master.as_raw_fd()) };
    if name.is_null() {
        return Err(io::Error::last_os_error());
    }
    let name = unsafe { CStr::from_ptr(name) }.to_owned();
    let slave = unsafe { libc::open(name.as_ptr(), libc::O_RDWR | libc::O_NOCTTY) };
    if slave < 0 {
        return Err(io::Error::last_os_error());
    }
    let slave = unsafe { OwnedFd::from_raw_fd(slave) };
    let slave = duplicate_above_stdio(slave)?;
    set_close_on_exec(master.as_raw_fd())?;
    set_nonblocking(master.as_raw_fd())?;
    Ok((master, slave))
}

fn duplicate_above_stdio(fd: OwnedFd) -> io::Result<OwnedFd> {
    let copy = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 3) };
    if copy < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(copy) })
}

fn set_close_on_exec(fd: RawFd) -> io::Result<()> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    if unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn set_nonblocking(fd: RawFd) -> io::Result<()> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    if unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn set_window_size(fd: RawFd, rows: u16, cols: u16) -> io::Result<()> {
    let size = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    if unsafe { libc::ioctl(fd, libc::TIOCSWINSZ as _, &size) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Signal every process in the terminal's session; a group that has already gone is not an error.
fn signal_group(pid: libc::pid_t, signal: libc::c_int) -> io::Result<()> {
    if unsafe { libc::kill(-pid, signal) } == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::ESRCH) {
        return Ok(());
    }
    Err(error)
}

fn wait_child(child: &mut Child, timeout: Duration) -> Option<ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) => {}
            Err(_) => return None,
        }
        if Instant::now() >= deadline {
            return None;
        }
        thread::sleep(REAP_POLL);
    }
}

fn exit_code(status: ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status
        .code()
        .or_else(|| status.signal().map(|signal| -signal))
        .unwrap_or(0)
}

fn readable(fd: RawFd) -> bool {
    let mut descriptor = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    loop {
        let ready = unsafe { libc::poll(&mut descriptor, 1, -1) };
        if ready >= 0 {
            return ready > 0;
        }
        if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return false;
        }
    }
}

fn wait_writable(fd: RawFd, timeout: Duration) {
    let mut descriptor = libc::pollfd {
        fd,
        events: libc::POLLOUT,
        revents: 0,
    };
    let milliseconds = timeout.as_millis().min(i32::MAX as u128) as libc::c_int;
    unsafe { libc::poll(&mut descriptor, 1, milliseconds) };
}

fn read_stream(shared: Arc<Shared>) {
    // Only the reader closes this descriptor; writers keep the guard until their syscall is done.
    let fd = lock(&shared.master)
        .as_ref()
        .expect("master open before reader starts")
        .as_raw_fd();
    let mut buffer = [0_u8; READ_CHUNK];
    loop {
        if !readable(fd) {
            break;
        }
        let count = unsafe { libc::read(fd, buffer.as_mut_ptr().cast(), buffer.len()) };
        if count > 0 {
            lock(&shared.output).append(&buffer[..count as usize]);
        } else if count == 0 {
            break;
        } else {
            let error = io::Error::last_os_error();
            match error.kind() {
                io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock => continue,
                _ => break,
            }
        }
    }
    // The master reports EOF or EIO once every slave copy is closed; reap before closing it.
    // Release the child between polls so `close` can still signal a shell that closed stdio.
    loop {
        let exited = {
            let mut child = lock(&shared.child);
            match child.try_wait() {
                Ok(Some(_)) | Err(_) => true,
                Ok(None) => false,
            }
        };
        if exited {
            break;
        }
        thread::sleep(REAP_POLL);
    }
    drop(lock(&shared.master).take());
}

/// A reader thread that could not start has no thread to clean up, so this reaps directly.
fn abort(shared: &Shared) {
    let _ = signal_group(shared.pid, libc::SIGKILL);
    let mut child = lock(&shared.child);
    let _ = child.wait();
}

fn terminal_id() -> io::Result<String> {
    let mut bytes = [0_u8; 16];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    let mut id = String::with_capacity(32);
    for byte in bytes {
        write!(id, "{byte:02x}").expect("writing to a String cannot fail");
    }
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::{Decoder, MAX_OUTPUT_CHARS, Output};

    #[test]
    fn a_split_utf8_sequence_waits_for_its_last_byte() {
        let mut decoder = Decoder::default();
        assert_eq!(decoder.decode(&[0xc3]), "");
        assert_eq!(decoder.decode(&[0xa9]), "é");
        assert_eq!(decoder.decode(b"ok"), "ok");
        assert_eq!(decoder.decode(&[0xff, b'a']), "\u{FFFD}a");
    }

    #[test]
    fn scrollback_keeps_the_last_million_characters_and_moves_the_cursor() {
        let mut output = Output::default();
        output.append("α".repeat(MAX_OUTPUT_CHARS + 10).as_bytes());
        assert_eq!(output.text.chars().count(), MAX_OUTPUT_CHARS);
        assert_eq!(output.text.chars().next(), Some('α'));
        assert_eq!(output.offset, 10);
        assert_eq!(output.chars, MAX_OUTPUT_CHARS);

        let cursor = MAX_OUTPUT_CHARS + 10;
        let (text, reset, next) = output.suffix(cursor);
        assert_eq!((text.as_str(), reset, next), ("", false, cursor));
        let (text, reset, _) = output.suffix(cursor - 1);
        assert_eq!((text.as_str(), reset), ("α", false));
        let (text, reset, _) = output.suffix(9);
        assert_eq!((text.chars().count(), reset), (MAX_OUTPUT_CHARS, true));
    }
}
