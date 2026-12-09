pub(crate) enum Tool {
    Codex,
    Claude,
    OpenCode,
    Antigravity,
    Unknown(String),
}

pub(crate) struct ToolCapabilities {
    pub(crate) input_tokens_include_cache: bool,
}

impl Tool {
    pub(crate) fn parse(value: &str) -> Self {
        match value {
            "codex" => Self::Codex,
            "claude" => Self::Claude,
            "opencode" => Self::OpenCode,
            "antigravity" => Self::Antigravity,
            other => Self::Unknown(other.to_owned()),
        }
    }

    pub(crate) fn id(&self) -> &str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::OpenCode => "opencode",
            Self::Antigravity => "antigravity",
            Self::Unknown(value) => value.as_str(),
        }
    }

    pub(crate) fn capabilities(&self) -> ToolCapabilities {
        ToolCapabilities {
            input_tokens_include_cache: matches!(self, Self::Codex),
        }
    }
}
