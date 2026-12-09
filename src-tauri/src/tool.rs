pub(crate) enum Tool {
    Codex,
    Claude,
    OpenCode,
    Antigravity,
    /// Any other persisted value, preserved verbatim. Retired or future CLI
    /// names keep loading and report cache-exclusive input tokens.
    Unknown(String),
}

/// Every supported CLI id, in the canonical display order used by usage
/// reports.
pub(crate) const KNOWN_IDS: [&str; 4] = ["claude", "codex", "antigravity", "opencode"];

pub(crate) struct ToolCapabilities {
    /// Codex reports cached input inside `input_tokens`, so its denominator is
    /// the reported input. Every other source reports cache reads separately.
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
        let input_tokens_include_cache = match self {
            Self::Codex => true,
            Self::Claude | Self::OpenCode | Self::Antigravity | Self::Unknown(_) => false,
        };
        ToolCapabilities {
            input_tokens_include_cache,
        }
    }
}
