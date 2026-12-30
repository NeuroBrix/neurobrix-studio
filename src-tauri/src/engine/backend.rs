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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_spelling_gives_one_branch() {
        for (raw, flag) in [
            (None, None),
            (Some(" "), None),
            (Some("auto"), None),
            (Some("triton"), Some("--triton")),
            (Some("triton_sequential"), Some("--triton-sequential")),
            (Some("triton-sequential"), Some("--triton-sequential")),
            (Some("compiled"), Some("--compiled")),
            (Some("pytorch"), Some("--compiled")),
            (Some("sequential"), Some("--sequential")),
        ] {
            let backend = Backend::parse(raw).expect("known branch");
            assert_eq!(backend.cli_flag(), flag, "{raw:?}");
        }
        assert!(Backend::parse(Some("vulkan")).is_err());
    }
}
