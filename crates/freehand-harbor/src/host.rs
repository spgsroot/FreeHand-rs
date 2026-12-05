//! The async Harbor host flow, authored in Rust.
//!
//! Harbor awaits Python coroutines. PyO3's stable ABI cannot turn a Rust `fn` into a Python
//! coroutine without a runtime crate, so `Flow` implements the coroutine protocol itself:
//! `send`/`throw` drive a Rust state machine that yields asyncio Tasks for the host calls
//! (`environment.exec`, `upload_file`, `download_dir`, `asyncio.sleep`). The Python subclass
//! only declares `async def setup/run` and awaits the resulting object.

use pyo3::exceptions::{
    PyBaseException, PyException, PyRuntimeError, PyStopIteration, PyTypeError,
};
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyTuple};

use crate::AgentCore;

const DEBUG: i32 = 10;
const INFO: i32 = 20;
const WARNING: i32 = 30;
const POLL_SECONDS: u64 = 60;
const VERSION: &str = env!("CARGO_PKG_VERSION");
const HARNESS_WARNING: &str = "freehand: could not download the harness dir";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    SetupStart,
    SetupUser,
    SetupProbe,
    SetupSetup,
    SetupArch,
    RunStart,
    RunStageReset,
    RunUpload(usize),
    RunInstall,
    RunBench,
    RunPoller,
    RunPollerStop,
    RunRefresh,
    RunRefreshReply,
    RunDownload,
    PollStart,
    PollSleep,
    PollMeta,
    Done,
}

impl Phase {
    /// Whether the pending host call is an `environment.exec` whose result is inspected.
    fn exec_reply(self) -> bool {
        matches!(
            self,
            Self::SetupUser
                | Self::SetupProbe
                | Self::SetupSetup
                | Self::SetupArch
                | Self::RunStageReset
                | Self::RunInstall
                | Self::RunBench
                | Self::RunRefreshReply
                | Self::PollMeta
        )
    }
}

#[derive(Default)]
struct Reply {
    code: i32,
    stdout: String,
    stderr: String,
}

enum Step {
    Await(Py<PyAny>),
    Done,
}

/// Resumable state for one Harbor callback. `send` enters with the previous await's outcome;
/// `throw` enters with the exception the host or the task raised at that await.
#[pyclass]
pub struct Flow {
    phase: Phase,
    core: Py<AgentCore>,
    environment: Py<PyAny>,
    instruction: String,
    context: Option<Py<PyAny>>,
    uploads: Vec<(String, String)>,
    poller: Option<Py<PyAny>>,
    awaited: Option<Py<PyAny>>,
    deferred: Option<PyErr>,
    finished: bool,
}

impl Flow {
    pub(crate) fn setup(
        py: Python<'_>,
        core: Py<AgentCore>,
        environment: Py<PyAny>,
    ) -> PyResult<Py<Self>> {
        Self::build(
            py,
            core,
            environment,
            Phase::SetupStart,
            String::new(),
            None,
        )
    }

    pub(crate) fn run(
        py: Python<'_>,
        core: Py<AgentCore>,
        environment: Py<PyAny>,
        instruction: String,
        context: Py<PyAny>,
    ) -> PyResult<Py<Self>> {
        Self::build(
            py,
            core,
            environment,
            Phase::RunStart,
            instruction,
            Some(context),
        )
    }

    fn poll(py: Python<'_>, core: Py<AgentCore>, environment: Py<PyAny>) -> PyResult<Py<Self>> {
        Self::build(py, core, environment, Phase::PollStart, String::new(), None)
    }

    fn build(
        py: Python<'_>,
        core: Py<AgentCore>,
        environment: Py<PyAny>,
        phase: Phase,
        instruction: String,
        context: Option<Py<PyAny>>,
    ) -> PyResult<Py<Self>> {
        Py::new(
            py,
            Self {
                phase,
                core,
                environment,
                instruction,
                context,
                uploads: Vec::new(),
                poller: None,
                awaited: None,
                deferred: None,
                finished: false,
            },
        )
    }

    fn core<R>(&self, py: Python<'_>, f: impl FnOnce(&mut AgentCore) -> R) -> R {
        let mut core = self.core.bind(py).borrow_mut();
        f(&mut core)
    }

    fn upload(&self, py: Python<'_>, index: usize) -> PyResult<Py<PyAny>> {
        let (local, remote) = &self.uploads[index];
        host_task(
            py,
            self.environment
                .bind(py)
                .call_method1("upload_file", (local.as_str(), remote.as_str()))?,
        )
    }

    fn cleanup(&self, py: Python<'_>) {
        self.core(py, |core| core.cleanup_stage());
    }

    fn exec(
        &self,
        py: Python<'_>,
        command: &str,
        cwd: Option<&str>,
        env: Option<(&str, &str)>,
    ) -> PyResult<Py<PyAny>> {
        let kwargs = PyDict::new(py);
        if let Some(cwd) = cwd {
            kwargs.set_item("cwd", cwd)?;
        }
        if let Some((key, value)) = env {
            let env = PyDict::new(py);
            env.set_item(key, value)?;
            kwargs.set_item("env", env)?;
        }
        let call = self
            .environment
            .bind(py)
            .call_method("exec", (command,), Some(&kwargs))?;
        host_task(py, call)
    }

    fn advance(
        &mut self,
        py: Python<'_>,
        input: Option<Result<Reply, PyErr>>,
    ) -> PyResult<Py<PyAny>> {
        if self.finished {
            return Err(PyStopIteration::new_err(()));
        }
        match self.resume(py, input)? {
            Step::Await(task) => {
                self.awaited = Some(task.clone_ref(py));
                Ok(task)
            }
            Step::Done => {
                self.finished = true;
                match self.deferred.take() {
                    Some(err) => Err(err),
                    None => Err(PyStopIteration::new_err(())),
                }
            }
        }
    }

    fn pending_input(&mut self, py: Python<'_>) -> PyResult<Option<Result<Reply, PyErr>>> {
        let Some(task) = self.awaited.take() else {
            return Ok(None);
        };
        let value = task.bind(py).call_method0("result");
        Ok(Some(match value {
            Ok(value) if self.phase.exec_reply() => reply(&value),
            Ok(_) => Ok(Reply::default()),
            Err(err) => Err(err),
        }))
    }

    fn resume(
        &mut self,
        py: Python<'_>,
        mut input: Option<Result<Reply, PyErr>>,
    ) -> PyResult<Step> {
        loop {
            match self.phase {
                Phase::SetupStart => {
                    self.phase = Phase::SetupUser;
                    let command = self.core(py, |core| core.user_command().to_owned());
                    return Ok(Step::Await(self.exec(py, &command, None, None)?));
                }
                Phase::SetupUser => {
                    let reply = take(&mut input)?;
                    self.core(py, |core| core.set_user(&reply.stdout));
                    self.phase = Phase::SetupProbe;
                    let command = self.core(py, |core| core.root_probe_command());
                    return Ok(Step::Await(self.exec(py, &command, None, None)?));
                }
                Phase::SetupProbe => {
                    let reply = take(&mut input)?;
                    let previous =
                        self.core(py, |core| core.pick_root(&reply.stdout, &reply.stderr))?;
                    if let Some(previous) = previous {
                        let root = self.core(py, |core| core.root().to_owned());
                        log(
                            py,
                            INFO,
                            format!(
                                "freehand: {previous} is not writable for this image's agent user, \
                                 using {root} instead"
                            ),
                            None,
                        );
                    }
                    self.phase = Phase::SetupSetup;
                    let command = self.core(py, |core| core.setup_command());
                    return Ok(Step::Await(self.exec(py, &command, None, None)?));
                }
                Phase::SetupSetup => {
                    let reply = take(&mut input)?;
                    if reply.code != 0 {
                        let message = self.core(py, |core| {
                            core.setup_error(reply.code, &reply.stdout, &reply.stderr)
                        });
                        return Err(PyRuntimeError::new_err(message));
                    }
                    self.phase = Phase::SetupArch;
                    let command = self.core(py, |core| core.arch_command().to_owned());
                    return Ok(Step::Await(self.exec(py, &command, None, None)?));
                }
                Phase::SetupArch => {
                    let reply = take(&mut input)?;
                    self.core(py, |core| core.set_arch(&reply.stdout))?;
                    let arch = self.core(py, |core| core.arch().unwrap_or_default().to_owned());
                    log(
                        py,
                        INFO,
                        format!("freehand {VERSION}: container {arch}"),
                        None,
                    );
                    self.phase = Phase::Done;
                }
                Phase::RunStart => {
                    if let Some(context) = self.context.take() {
                        self.core(py, |core| core.set_context(context));
                    }
                    let instruction = self.instruction.clone();
                    self.core(py, |core| {
                        core.begin_run();
                        core.prepare(&instruction)
                    })?;
                    let command = match self.core(py, |core| core.stage_reset_command()) {
                        Ok(command) => command,
                        Err(err) => {
                            self.cleanup(py);
                            return Err(err);
                        }
                    };
                    let task = match self.exec(py, &command, None, None) {
                        Ok(task) => task,
                        Err(err) => {
                            self.cleanup(py);
                            return Err(err);
                        }
                    };
                    self.phase = Phase::RunStageReset;
                    return Ok(Step::Await(task));
                }
                Phase::RunStageReset => {
                    match input.take() {
                        Some(Err(err)) => {
                            self.cleanup(py);
                            return Err(err);
                        }
                        Some(Ok(reply)) if reply.code != 0 => {
                            let message = self.core(py, |core| {
                                core.stage_error(reply.code, &reply.stdout, &reply.stderr)
                            });
                            self.cleanup(py);
                            return Err(PyRuntimeError::new_err(message));
                        }
                        Some(Ok(_)) => {}
                        None => return Err(resumed_without_result()),
                    }
                    let uploads = match self.core(py, |core| core.uploads()) {
                        Ok(uploads) => uploads,
                        Err(err) => {
                            self.cleanup(py);
                            return Err(err);
                        }
                    };
                    self.uploads = uploads;
                    if self.uploads.is_empty() {
                        self.phase = Phase::RunInstall;
                        let command = self.core(py, |core| core.install_command());
                        let task = match self.exec(py, &command, None, None) {
                            Ok(task) => task,
                            Err(err) => {
                                self.cleanup(py);
                                return Err(err);
                            }
                        };
                        return Ok(Step::Await(task));
                    }
                    self.phase = Phase::RunUpload(0);
                    let task = match self.upload(py, 0) {
                        Ok(task) => task,
                        Err(err) => {
                            self.cleanup(py);
                            return Err(err);
                        }
                    };
                    return Ok(Step::Await(task));
                }
                Phase::RunUpload(index) => {
                    if let Some(Err(err)) = input.take() {
                        self.cleanup(py);
                        return Err(err);
                    }
                    let next = index + 1;
                    if next < self.uploads.len() {
                        self.phase = Phase::RunUpload(next);
                        let task = match self.upload(py, next) {
                            Ok(task) => task,
                            Err(err) => {
                                self.cleanup(py);
                                return Err(err);
                            }
                        };
                        return Ok(Step::Await(task));
                    }
                    self.phase = Phase::RunInstall;
                    let command = self.core(py, |core| core.install_command());
                    let task = match self.exec(py, &command, None, None) {
                        Ok(task) => task,
                        Err(err) => {
                            self.cleanup(py);
                            return Err(err);
                        }
                    };
                    return Ok(Step::Await(task));
                }
                Phase::RunInstall => {
                    let message = match input.take() {
                        Some(Err(err)) => {
                            self.cleanup(py);
                            return Err(err);
                        }
                        Some(Ok(reply)) => (reply.code != 0).then(|| {
                            self.core(py, |core| {
                                core.install_error(reply.code, &reply.stdout, &reply.stderr)
                            })
                        }),
                        None => return Err(resumed_without_result()),
                    };
                    self.cleanup(py);
                    if let Some(message) = message {
                        return Err(PyRuntimeError::new_err(message));
                    }
                    let summary = self.core(py, |core| core.summary());
                    log(py, INFO, format!("freehand: {summary}"), None);
                    let poller =
                        Flow::poll(py, self.core.clone_ref(py), self.environment.clone_ref(py))?;
                    let poller = host_task(py, poller.into_bound(py).into_any())?;
                    self.poller = Some(poller);
                    let root = self.core(py, |core| core.root().to_owned());
                    let command = self.core(py, |core| core.run_command());
                    match self.exec(py, &command, Some(&root), Some(("FREEHAND_SESSION", &root))) {
                        Ok(task) => {
                            self.phase = Phase::RunBench;
                            return Ok(Step::Await(task));
                        }
                        Err(err) => {
                            self.deferred = Some(err);
                            self.phase = Phase::RunPoller;
                        }
                    }
                }
                Phase::RunBench => {
                    match input.take() {
                        Some(Err(err)) => self.deferred = Some(err),
                        Some(Ok(reply)) => {
                            log(
                                py,
                                INFO,
                                format!("freehand: benchmark exited {}", reply.code),
                                None,
                            );
                        }
                        None => return Err(resumed_without_result()),
                    }
                    self.phase = Phase::RunPoller;
                }
                Phase::RunPoller => {
                    if let Some(poller) = self.poller.take() {
                        poller.bind(py).call_method0("cancel")?;
                        self.phase = Phase::RunPollerStop;
                        return Ok(Step::Await(poller));
                    }
                    self.phase = Phase::RunRefresh;
                }
                Phase::RunPollerStop => {
                    if let Some(Err(err)) = input.take()
                        && !suppress_poller_stop(py, &err)
                    {
                        return Err(err);
                    }
                    self.phase = Phase::RunRefresh;
                }
                Phase::RunRefresh => {
                    let command = self.core(py, |core| core.meta_command());
                    match self.exec(py, &command, None, None) {
                        Ok(task) => {
                            self.phase = Phase::RunRefreshReply;
                            return Ok(Step::Await(task));
                        }
                        Err(err) if suppress_cleanup(py, &err) => {
                            log(py, WARNING, HARNESS_WARNING, Some(&err));
                            self.phase = Phase::Done;
                        }
                        Err(err) => return Err(err),
                    }
                }
                Phase::RunRefreshReply => match input.take() {
                    Some(Err(err)) if suppress_cleanup(py, &err) => {
                        log(py, WARNING, HARNESS_WARNING, Some(&err));
                        self.phase = Phase::Done;
                    }
                    Some(Err(err)) => return Err(err),
                    Some(Ok(reply)) => {
                        if reply.code == 0
                            && !reply.stdout.trim().is_empty()
                            && let Err(err) = self.core(py, |core| core.refresh(py, &reply.stdout))
                        {
                            if suppress_cleanup(py, &err) {
                                log(py, WARNING, HARNESS_WARNING, Some(&err));
                                self.phase = Phase::Done;
                            } else {
                                return Err(err);
                            }
                        }
                        if !matches!(self.phase, Phase::Done) {
                            let root = self.core(py, |core| core.root().to_owned());
                            let logs = self.core(py, |core| core.harness_logs());
                            let logs = py.import("pathlib")?.getattr("Path")?.call1((logs,))?;
                            let call = self
                                .environment
                                .bind(py)
                                .call_method1("download_dir", (root.as_str(), logs));
                            match call.and_then(|call| host_task(py, call)) {
                                Ok(task) => {
                                    self.phase = Phase::RunDownload;
                                    return Ok(Step::Await(task));
                                }
                                Err(err) if suppress_cleanup(py, &err) => {
                                    log(py, WARNING, HARNESS_WARNING, Some(&err));
                                    self.phase = Phase::Done;
                                }
                                Err(err) => return Err(err),
                            }
                        }
                    }
                    None => return Err(resumed_without_result()),
                },
                Phase::RunDownload => {
                    match input.take() {
                        Some(Err(err)) if suppress_cleanup(py, &err) => {
                            log(py, WARNING, HARNESS_WARNING, Some(&err));
                        }
                        Some(Err(err)) => return Err(err),
                        Some(Ok(_)) => {}
                        None => return Err(resumed_without_result()),
                    }
                    self.phase = Phase::Done;
                }
                Phase::PollStart => {
                    let sleep = py
                        .import("asyncio")?
                        .getattr("sleep")?
                        .call1((POLL_SECONDS,))?;
                    self.phase = Phase::PollSleep;
                    return Ok(Step::Await(host_task(py, sleep)?));
                }
                Phase::PollSleep => {
                    if let Some(Err(err)) = input.take() {
                        return Err(err);
                    }
                    let command = self.core(py, |core| core.meta_command());
                    match self.exec(py, &command, None, None) {
                        Ok(task) => {
                            self.phase = Phase::PollMeta;
                            return Ok(Step::Await(task));
                        }
                        Err(err) if suppress_cleanup(py, &err) => {
                            log(py, DEBUG, "freehand: meta poll failed", Some(&err));
                            self.phase = Phase::PollStart;
                        }
                        Err(err) => return Err(err),
                    }
                }
                Phase::PollMeta => {
                    match input.take() {
                        Some(Err(err)) if suppress_cleanup(py, &err) => {
                            log(py, DEBUG, "freehand: meta poll failed", Some(&err));
                        }
                        Some(Err(err)) => return Err(err),
                        Some(Ok(reply)) => {
                            if reply.code == 0
                                && !reply.stdout.trim().is_empty()
                                && let Err(err) =
                                    self.core(py, |core| core.refresh(py, &reply.stdout))
                            {
                                if suppress_cleanup(py, &err) {
                                    log(py, DEBUG, "freehand: meta poll failed", Some(&err));
                                } else {
                                    return Err(err);
                                }
                            }
                        }
                        None => return Err(resumed_without_result()),
                    }
                    self.phase = Phase::PollStart;
                }
                Phase::Done => return Ok(Step::Done),
            }
        }
    }
}

#[pymethods]
impl Flow {
    fn __await__(slf: PyRef<'_, Self>) -> Py<Self> {
        Py::from(slf)
    }

    fn __iter__(slf: PyRef<'_, Self>) -> Py<Self> {
        Py::from(slf)
    }

    fn __next__(&mut self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let input = self.pending_input(py)?;
        self.advance(py, input)
    }

    fn send(&mut self, py: Python<'_>, _value: &Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
        let input = self.pending_input(py)?;
        self.advance(py, input)
    }

    #[pyo3(signature = (*args))]
    fn throw(&mut self, py: Python<'_>, args: &Bound<'_, PyTuple>) -> PyResult<Py<PyAny>> {
        self.awaited = None;
        let err = exception(args)?;
        self.advance(py, Some(Err(err)))
    }

    fn close(&mut self, py: Python<'_>) {
        self.finished = true;
        for task in [self.awaited.take(), self.poller.take()]
            .into_iter()
            .flatten()
        {
            let _ = task.bind(py).call_method0("cancel");
        }
        if matches!(
            self.phase,
            Phase::RunStageReset | Phase::RunUpload(_) | Phase::RunInstall
        ) {
            self.cleanup(py);
        }
        self.deferred = None;
    }
}

/// Wrap a Python awaitable in an asyncio Task and yield it to the awaiting Task.
fn host_task(py: Python<'_>, awaitable: Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
    let task = py
        .import("asyncio")?
        .getattr("ensure_future")?
        .call1((awaitable,))?;
    // asyncio only waits on a yielded future whose `Future.__await__` marked it blocking;
    // this native coroutine yields the Task directly, so it sets the same flag.
    task.setattr("_asyncio_future_blocking", true)?;
    Ok(task.unbind())
}

fn reply(value: &Bound<'_, PyAny>) -> PyResult<Reply> {
    Ok(Reply {
        code: value.getattr("return_code")?.extract::<i32>()?,
        stdout: text_attr(value, "stdout")?,
        stderr: text_attr(value, "stderr")?,
    })
}

fn text_attr(value: &Bound<'_, PyAny>, name: &str) -> PyResult<String> {
    let attr = value.getattr(name)?;
    if attr.is_none() {
        return Ok(String::new());
    }
    if let Ok(text) = attr.extract::<String>() {
        return Ok(text);
    }
    Ok(attr.str()?.to_string_lossy().into_owned())
}

fn take(input: &mut Option<Result<Reply, PyErr>>) -> PyResult<Reply> {
    match input.take() {
        Some(Ok(reply)) => Ok(reply),
        Some(Err(err)) => Err(err),
        None => Err(resumed_without_result()),
    }
}

fn resumed_without_result() -> PyErr {
    PyRuntimeError::new_err("freehand: Harbor flow resumed without a host result")
}

fn suppress_poller_stop(py: Python<'_>, err: &PyErr) -> bool {
    cancelled(py, err) || err.is_instance_of::<PyException>(py)
}

/// Python's cleanup block catches `Exception`; `CancelledError` and the fatal base exceptions
/// still abort it.
fn suppress_cleanup(py: Python<'_>, err: &PyErr) -> bool {
    err.is_instance_of::<PyException>(py)
}

fn cancelled(py: Python<'_>, err: &PyErr) -> bool {
    py.import("asyncio")
        .and_then(|asyncio| asyncio.getattr("CancelledError"))
        .is_ok_and(|class| err.is_instance(py, &class))
}

fn exception(args: &Bound<'_, PyTuple>) -> PyResult<PyErr> {
    if args.is_empty() || args.len() > 3 {
        return Err(PyTypeError::new_err("throw() takes 1 to 3 arguments"));
    }
    let first = args.get_item(0)?;
    let value = if first.is_instance_of::<PyBaseException>() {
        first
    } else {
        match args.len() {
            1 => first.call0()?,
            _ => {
                let arg = args.get_item(1)?;
                if arg.is_none() {
                    first.call0()?
                } else {
                    first.call1((arg,))?
                }
            }
        }
    };
    if args.len() == 3 {
        let traceback = args.get_item(2)?;
        if !traceback.is_none() {
            value.setattr("__traceback__", traceback)?;
        }
    }
    Ok(PyErr::from_value(value))
}

fn log(py: Python<'_>, level: i32, message: impl AsRef<str>, error: Option<&PyErr>) {
    let result = (|| -> PyResult<()> {
        let logger = py
            .import("logging")?
            .call_method1("getLogger", ("freehand.harbor",))?;
        if let Some(error) = error {
            let kwargs = PyDict::new(py);
            kwargs.set_item(
                "exc_info",
                (error.get_type(py), error.value(py), error.traceback(py)),
            )?;
            logger.call_method("log", (level, message.as_ref()), Some(&kwargs))?;
        } else {
            logger.call_method1("log", (level, message.as_ref()))?;
        }
        Ok(())
    })();
    let _ = result;
}
