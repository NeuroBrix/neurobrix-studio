use semver::{Version, VersionReq};

/// The tested engine range — the single source of truth (README points
/// here); changing it is deliberate, never a drive-by. NeuroBrix Studio
/// targets the stable 0.7.x engine series (`neurobrix serve --http`,
/// `neurobrix.info/2`, container v0.2).
pub const SUPPORTED_ENGINE_RANGE: &str = ">=0.7.0,<0.8";

#[derive(Debug, PartialEq)]
pub enum VersionCheck {
    Compatible,
    Incompatible,
}

#[derive(Debug, PartialEq)]
pub enum VersionError {
    Malformed,
}

pub fn check_supported(engine_version: &str) -> Result<VersionCheck, VersionError> {
    let version: Version = engine_version
        .parse()
        .map_err(|_| VersionError::Malformed)?;
    let requirement: VersionReq = VersionReq::parse(SUPPORTED_ENGINE_RANGE)
        .expect("SUPPORTED_ENGINE_RANGE must be a valid requirement");
    if requirement.matches(&version) {
        Ok(VersionCheck::Compatible)
    } else {
        Ok(VersionCheck::Incompatible)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_inside_the_range_are_compatible() {
        for version in ["0.7.0", "0.7.1", "0.7.9"] {
            assert_eq!(
                check_supported(version),
                Ok(VersionCheck::Compatible),
                "{version}"
            );
        }
    }

    #[test]
    fn versions_outside_the_range_are_incompatible() {
        // Older 0.5.x / 0.6.x series and untested 0.8.x+ releases are outside
        // the tested Studio engine contract.
        for version in ["0.5.4", "0.6.16", "0.7.0-rc.1", "0.8.0", "1.0.0"] {
            assert_eq!(
                check_supported(version),
                Ok(VersionCheck::Incompatible),
                "{version}"
            );
        }
    }

    #[test]
    fn non_semver_versions_are_malformed() {
        for version in ["", "0.5", "v0.5.4", "not.a.version"] {
            assert_eq!(
                check_supported(version),
                Err(VersionError::Malformed),
                "{version}"
            );
        }
    }
}
