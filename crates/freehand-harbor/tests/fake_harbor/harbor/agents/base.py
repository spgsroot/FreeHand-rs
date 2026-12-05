"""Offline stand-in for harbor.agents.base.BaseAgent: only the surface the adapter touches."""

from pathlib import Path


class BaseAgent:
    def __init__(self, logs_dir, model_name=None, logger=None, mcp_servers=None, skills_dir=None, *args,
                 extra_env=None, load_trajectory=None, environment_logs_dir=None, **kwargs):
        self.logs_dir = Path(logs_dir)
        self.model_name = model_name
        self.logger = logger or __import__("logging").getLogger("fake-harbor")
        self.mcp_servers = mcp_servers or []
        self.skills_dir = skills_dir
        self.extra_env = extra_env or {}
        self.load_trajectory = load_trajectory
        self.environment_logs_dir = environment_logs_dir

    @classmethod
    def parse_options(cls, kwargs=None, env=None):
        return None
