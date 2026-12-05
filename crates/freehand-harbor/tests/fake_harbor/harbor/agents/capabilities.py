class AgentCapabilities:
    def __init__(self, **values):
        self.base_url = values.get("base_url", False)
        self.reasoning_effort = values.get("reasoning_effort", False)
