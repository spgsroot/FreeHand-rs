//! CPython surface of the Harbor host adapter. Harbor itself stays a Python package: this
//! extension owns the benchmark policy, config/task/prompt staging, native-binary selection,
//! the in-container commands, the async host sequence (see [`host`]) and `.state/meta.json`
//! accounting. `freehand.integrations.harbor` only declares the `BaseAgent` subclass and its
//! two `async def` entry points.

pub mod config;
pub mod host;
pub mod meta;
pub mod stage;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use pyo3::IntoPyObjectExt;
use pyo3::exceptions::{PyImportError, PyRuntimeError};
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyFloat, PyInt, PyList, PyString, PyTuple};
use serde_json::{Map, Value};

use host::Flow;
use stage::{Arch, Stage};

fn runtime_error(message: impl Into<String>) -> PyErr {
    PyRuntimeError::new_err(message.into())
}

/// The wheel's asset package supplies `prompt.md` and the pinned Linux CLI. A source checkout
/// without that package falls back to the prompt beside the selector module.
fn asset_layout(
    py: Python<'_>,
    module_file: &str,
) -> PyResult<(PathBuf, PathBuf, Option<PathBuf>)> {
    match py.import("freehand_harbor_assets") {
        Ok(assets) => {
            let file: String = assets.getattr("__file__")?.extract()?;
            let root = Path::new(&file)
                .parent()
                .unwrap_or(Path::new("."))
                .to_path_buf();
            Ok((root.join("prompt.md"), root.clone(), Some(root)))
        }
        Err(err) if err.is_instance_of::<PyImportError>(py) => {
            let prompt = Path::new(module_file).with_file_name("prompt.md");
            let root = prompt.parent().unwrap_or(Path::new(".")).to_path_buf();
            Ok((prompt, root, None))
        }
        Err(err) => Err(err),
    }
}

#[pyclass(name = "AgentCore")]
struct AgentCore {
    logs_dir: PathBuf,
    prompt_path: PathBuf,
    package_root: PathBuf,
    asset_root: Option<PathBuf>,
    binary: Option<PathBuf>,
    version: String,
    config: Map<String, Value>,
    root: String,
    user: String,
    arch: Option<Arch>,
    stage: Option<Stage>,
    context: Option<Py<PyAny>>,
    run_started: Option<Instant>,
}

#[pymethods]
impl AgentCore {
    #[new]
    #[pyo3(signature = (logs_dir, model_name, overrides, module_file, logger=None))]
    fn new(
        py: Python<'_>,
        logs_dir: String,
        model_name: Option<String>,
        overrides: &Bound<'_, PyDict>,
        module_file: String,
        logger: Option<Py<PyAny>>,
    ) -> PyResult<Self> {
        let mut overrides = py_dict_to_json(overrides)?;
        let root = overrides
            .remove("session_root")
            .map(|value| value_to_text(&value))
            .unwrap_or_else(|| stage::DEFAULT_ROOT.to_owned());
        let built = config::build(model_name.as_deref(), &overrides).map_err(runtime_error)?;
        let (prompt_path, package_root, asset_root) = asset_layout(py, &module_file)?;
        if let Some(logger) = &logger {
            for warning in &built.warnings {
                let message = format!("freehand: ignoring unknown agent kwarg {warning}");
                let _ = logger.bind(py).call_method1("warning", (message,));
            }
        }
        Ok(Self {
            logs_dir: PathBuf::from(logs_dir),
            prompt_path,
            package_root,
            asset_root,
            binary: None,
            version: env!("CARGO_PKG_VERSION").to_owned(),
            config: built.values,
            root,
            user: "root".into(),
            arch: None,
            stage: None,
            context: None,
            run_started: None,
        })
    }

    /// A native awaitable for Harbor's `await agent.setup(environment)`.
    fn setup(slf: PyRef<'_, Self>, py: Python<'_>, environment: Py<PyAny>) -> PyResult<Py<Flow>> {
        Flow::setup(py, slf.into(), environment)
    }

    /// A native awaitable for Harbor's `await agent.run(instruction, environment, context)`.
    fn run(
        slf: PyRef<'_, Self>,
        py: Python<'_>,
        instruction: String,
        environment: Py<PyAny>,
        context: Py<PyAny>,
    ) -> PyResult<Py<Flow>> {
        Flow::run(py, slf.into(), environment, instruction, context)
    }

    #[getter]
    fn root(&self) -> &str {
        &self.root
    }

    #[getter]
    fn user(&self) -> &str {
        &self.user
    }

    #[getter]
    fn arch(&self) -> Option<&'static str> {
        self.arch.map(Arch::name)
    }

    #[getter]
    fn binary(&self) -> Option<String> {
        self.binary.as_ref().map(|path| path.display().to_string())
    }

    fn summary(&self) -> String {
        let text = |key: &str| self.config.get(key).map(value_to_text).unwrap_or_default();
        stage::summary(&text("model"), &text("reasoning_effort"), &text("api_base"))
    }

    fn harness_logs(&self) -> String {
        self.logs_dir.join("harness").display().to_string()
    }

    fn user_command(&self) -> &'static str {
        stage::user_command()
    }

    fn set_user(&mut self, stdout: &str) {
        let user = stdout.trim();
        self.user = if user.is_empty() {
            "an unknown user".into()
        } else {
            user.to_owned()
        };
    }

    fn root_probe_command(&self) -> String {
        stage::root_probe_command(&self.root)
    }

    /// Returns the previous root when the probe had to move away from it.
    fn pick_root(&mut self, stdout: &str, stderr: &str) -> PyResult<Option<String>> {
        let picked = stage::pick_root(stdout, stderr).map_err(runtime_error)?;
        if picked == self.root {
            return Ok(None);
        }
        let previous = std::mem::replace(&mut self.root, picked);
        Ok(Some(previous))
    }

    fn setup_command(&self) -> String {
        stage::setup_command(&self.root)
    }

    fn setup_error(&self, code: i32, stdout: &str, stderr: &str) -> String {
        stage::setup_error(&self.root, code, stdout, stderr)
    }

    fn arch_command(&self) -> &'static str {
        stage::arch_command()
    }

    fn set_arch(&mut self, stdout: &str) -> PyResult<()> {
        self.arch = Some(Arch::parse(stdout).map_err(runtime_error)?);
        Ok(())
    }

    fn begin_run(&mut self) {
        self.run_started = Some(Instant::now());
    }

    fn set_context(&mut self, context: Py<PyAny>) {
        self.context = Some(context);
    }

    fn prepare(&mut self, instruction: &str) -> PyResult<()> {
        let arch = self.arch.ok_or_else(|| {
            runtime_error("freehand: container architecture is unknown; call setup() before run()")
        })?;
        let env: HashMap<String, String> = std::env::vars().collect();
        let binary =
            stage::select_binary(arch, &env, &self.package_root, self.asset_root.as_deref())
                .map_err(runtime_error)?;
        let stage = Stage::create(
            &self.root,
            &self.user,
            instruction,
            &self.config,
            &self.prompt_path,
            &binary,
        )
        .map_err(runtime_error)?;
        self.binary = Some(binary);
        self.stage = Some(stage);
        Ok(())
    }

    fn uploads(&self) -> PyResult<Vec<(String, String)>> {
        self.stage
            .as_ref()
            .map(Stage::uploads)
            .ok_or_else(|| runtime_error("freehand: no staged uploads; call prepare() first"))
    }

    fn stage_path(&self) -> PyResult<String> {
        self.stage
            .as_ref()
            .map(|stage| stage.stage_path().to_owned())
            .ok_or_else(|| runtime_error("freehand: no staged uploads; call prepare() first"))
    }

    fn stage_reset_command(&self) -> PyResult<String> {
        Ok(stage::stage_reset_command(&self.stage_path()?))
    }

    fn stage_error(&self, code: i32, stdout: &str, stderr: &str) -> String {
        stage::stage_error(&self.stage_path().unwrap_or_default(), code, stdout, stderr)
    }

    fn install_command(&self) -> String {
        let stage = self
            .stage
            .as_ref()
            .map(Stage::stage_path)
            .unwrap_or_default();
        stage::install_command(&self.root, stage)
    }

    fn install_error(&self, code: i32, stdout: &str, stderr: &str) -> String {
        stage::install_error(&self.root, &self.user, code, stdout, stderr)
    }

    fn run_command(&self) -> String {
        stage::run_command(&self.root)
    }

    fn meta_command(&self) -> String {
        stage::meta_command(&self.root)
    }

    fn cleanup_stage(&mut self) {
        if let Some(mut stage) = self.stage.take() {
            stage.cleanup();
        }
    }

    /// Parse one `meta.json` snapshot and publish it on the Harbor AgentContext.
    fn refresh(&mut self, py: Python<'_>, text: &str) -> PyResult<()> {
        let elapsed = self
            .run_started
            .map(|started| started.elapsed().as_secs_f64())
            .unwrap_or(0.0);
        let elapsed = (elapsed * 10.0).round() / 10.0;
        let logs = self.logs_dir.join("harness").display().to_string();
        let (metrics, metadata) =
            meta::parse(text, &self.version, &logs, elapsed).map_err(runtime_error)?;
        let Some(context) = self.context.as_ref() else {
            return Ok(());
        };
        let context = context.bind(py);
        context.setattr("n_input_tokens", metrics.input_tokens)?;
        context.setattr("n_cache_tokens", metrics.cached_tokens)?;
        context.setattr("n_output_tokens", metrics.output_tokens)?;
        context.setattr("cost_usd", metrics.cost_usd)?;
        context.setattr("metadata", value_to_py(py, &Value::Object(metadata))?)?;
        Ok(())
    }
}

fn py_dict_to_json(dict: &Bound<'_, PyDict>) -> PyResult<Map<String, Value>> {
    let mut map = Map::new();
    for (key, value) in dict.iter() {
        map.insert(key.extract::<String>()?, py_to_json(&value)?);
    }
    Ok(map)
}

fn py_to_json(value: &Bound<'_, PyAny>) -> PyResult<Value> {
    if value.is_none() {
        return Ok(Value::Null);
    }
    if let Ok(flag) = value.cast::<PyBool>() {
        return Ok(Value::Bool(flag.is_true()));
    }
    if let Ok(number) = value.cast::<PyInt>() {
        return Ok(Value::from(number.extract::<i64>()?));
    }
    if let Ok(number) = value.cast::<PyFloat>() {
        let number = number.extract::<f64>()?;
        return Ok(serde_json::Number::from_f64(number).map_or(Value::Null, Value::Number));
    }
    if let Ok(text) = value.cast::<PyString>() {
        return Ok(Value::String(text.to_string_lossy().into_owned()));
    }
    if let Ok(dict) = value.cast::<PyDict>() {
        return Ok(Value::Object(py_dict_to_json(dict)?));
    }
    if let Ok(list) = value.cast::<PyList>() {
        let mut items = Vec::with_capacity(list.len());
        for item in list.iter() {
            items.push(py_to_json(&item)?);
        }
        return Ok(Value::Array(items));
    }
    if let Ok(tuple) = value.cast::<PyTuple>() {
        let mut items = Vec::with_capacity(tuple.len());
        for item in tuple.iter() {
            items.push(py_to_json(&item)?);
        }
        return Ok(Value::Array(items));
    }
    Ok(Value::String(value.str()?.to_string_lossy().into_owned()))
}

fn value_to_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(number) => number.to_string(),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

fn value_to_py<'py>(py: Python<'py>, value: &Value) -> PyResult<Bound<'py, PyAny>> {
    match value {
        Value::Null => Ok(py.None().into_bound(py)),
        Value::Bool(flag) => Ok((*flag).into_bound_py_any(py)?),
        Value::Number(number) => {
            if let Some(value) = number.as_i64() {
                Ok(value.into_bound_py_any(py)?)
            } else {
                Ok(number.as_f64().unwrap_or_default().into_bound_py_any(py)?)
            }
        }
        Value::String(text) => Ok(text.as_str().into_bound_py_any(py)?),
        Value::Array(items) => {
            let list = PyList::empty(py);
            for item in items {
                list.append(value_to_py(py, item)?)?;
            }
            Ok(list.into_any())
        }
        Value::Object(map) => {
            let dict = PyDict::new(py);
            for (key, item) in map {
                dict.set_item(key, value_to_py(py, item)?)?;
            }
            Ok(dict.into_any())
        }
    }
}

#[pymodule]
fn _native(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add_class::<AgentCore>()?;
    module.add_class::<Flow>()?;
    module.add("__version__", env!("CARGO_PKG_VERSION"))?;
    Ok(())
}
