//! The execution branches Studio can ask `neurobrix` for: the only list of them in Rust.

/// One way to run a model, as an engine command-line flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    /// The engine chooses.
    Auto,
    Triton,
    TritonSequential,
    Compiled,
    Sequential,
}

impl Backend {
    /// Read a setting value. An absent or empty value lets the engine choose.
    pub fn parse(raw: Option<&str>) -> Result<Self, String> {
        match raw.map(str::trim).unwrap_or_default() {
            "" | "auto" => Ok(Self::Auto),
            "triton" => Ok(Self::Triton),
            "triton_sequential" | "triton-sequential" => Ok(Self::TritonSequential),
            "compiled" | "pytorch" => Ok(Self::Compiled),
            "sequential" => Ok(Self::Sequential),
            other => Err(format!(
                "Unsupported execution mode '{other}'. Expected 'auto', 'triton', 'triton_sequential', 'compiled', or 'sequential'."
            )),
        }
    }

    pub fn cli_flag(self) -> Option<&'static str> {
        match self {
            Self::Auto => None,
            Self::Triton => Some("--triton"),
            Self::TritonSequential => Some("--triton-sequential"),
            Self::Compiled => Some("--compiled"),
            Self::Sequential => Some("--sequential"),
        }
    }

    pub fn is_triton(self) -> bool {
        matches!(self, Self::Triton | Self::TritonSequential)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_spelling_gives_one_branch() {
        for (raw, flag, triton) in [
            (None, None, false),
            (Some(" "), None, false),
            (Some("auto"), None, false),
            (Some("triton"), Some("--triton"), true),
            (Some("triton_sequential"), Some("--triton-sequential"), true),
            (Some("triton-sequential"), Some("--triton-sequential"), true),
            (Some("compiled"), Some("--compiled"), false),
            (Some("pytorch"), Some("--compiled"), false),
            (Some("sequential"), Some("--sequential"), false),
        ] {
            let backend = Backend::parse(raw).expect("known branch");
            assert_eq!(backend.cli_flag(), flag, "{raw:?}");
            assert_eq!(backend.is_triton(), triton, "{raw:?}");
        }
        assert!(Backend::parse(Some("vulkan")).is_err());
    }
}
