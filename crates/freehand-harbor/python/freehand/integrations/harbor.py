"""Harbor adapter: the native Freehand binary runs inside the task container.

    harbor run -p tasks/<task> -a freehand.integrations.harbor:FreehandAgent -m gpt-6-astra \
        --ak reasoning_effort=high --ak api_base=http://<proxy>/v1

api_base includes the API version (".../v1"); a tagged proxy path keeps its tag, e.g. http://<host>:<port>/t/<job>/v1.
The Rust extension (`freehand_harbor`, crates/freehand-harbor) owns config/task staging, binary selection, the
in-container commands, the async host sequence, and `.state/meta.json` accounting. This module is only the
`FreehandAgent(BaseAgent)` subclass: Harbor awaits Python coroutines, so `setup` and `run` are thin
`async def` declarations over the extension's native awaitables.
"""

from __future__ import annotations

import logging
from pathlib import Path

try:
    from harbor.agents.base import BaseAgent
    from harbor.environments.base import BaseEnvironment
    from harbor.models.agent.context import AgentContext
except ImportError as exc:      # Harbor is the external host, not a package dependency; it needs Python 3.12
    raise ImportError("the Harbor adapter needs the harbor package, which Freehand does not install: "
                      "`pip install harbor` (Python 3.12 or later) in the environment that runs `harbor run`") from exc

try:
    from harbor.agents.capabilities import AgentCapabilities
except ImportError:          # older Harbor: it has no capability model to declare
    AgentCapabilities = None

try:
    import freehand_harbor
    from freehand_harbor import AgentCore
except ImportError as exc:
    raise ImportError("the Harbor adapter's native extension is not installed: build "
                      "crates/freehand-harbor with maturin (or add its wheel to the environment)") from exc


class FreehandAgent(BaseAgent):
    if AgentCapabilities is not None:
        capabilities = AgentCapabilities(reasoning_effort=True)

    def __init__(self, logs_dir: Path, model_name: str | None = None, logger: logging.Logger | None = None,
                 mcp_servers=None, skills_dir: str | None = None, *args, extra_env=None, load_trajectory=None,
                 environment_logs_dir=None, skip_model_parsing: bool = False, **kwargs) -> None:
        super().__init__(logs_dir, model_name, logger, mcp_servers, skills_dir, *args, extra_env=extra_env,
                         load_trajectory=load_trajectory, environment_logs_dir=environment_logs_dir,
                         skip_model_parsing=skip_model_parsing)
        self._core = AgentCore(str(logs_dir), model_name, kwargs, __file__, self.logger)

    @staticmethod
    def name() -> str:
        return "freehand"

    def version(self) -> str | None:
        return freehand_harbor.__version__

    async def setup(self, environment: BaseEnvironment) -> None:
        await self._core.setup(environment)

    async def run(self, instruction: str, environment: BaseEnvironment, context: AgentContext) -> None:
        await self._core.run(instruction, environment, context)
