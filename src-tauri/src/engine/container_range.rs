//! The container versions the engine runs, and where an installed model stands against them.
//!
//! The engine publishes its range in `info --json` (`supported_container_versions`, from
//! engine 0.7.11); this module is the one place Studio reads it. Studio refuses to serve
//! only outside that range and names the update that fixes it: the model's (older than
//! `min`) or the engine's (newer than `max`). An engine without the key gets no pre-check:
//! the model is served and the engine's own refusal speaks.

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

/// The `info --json` key carrying the range.
pub const RANGE_KEY: &str = "supported_container_versions";

/// The lowest and highest container versions the engine runs, both inclusive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerRange {
    pub min: String,
    pub max: String,
}

/// Why an installed model is not served, and which update fixes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ContainerFit {
    /// The model's container is older than the engine runs: update the model.
    ModelOlder { local: String, min: String },
    /// The model's container is newer than the engine runs: update the engine.
    EngineOlder { local: String, max: String },
    /// A version could not be read as one: refused by name, nothing guessed.
    Refused { reason: String },
}

/// Reads the key's value from the info record. `None` (key absent) is an engine that does
/// not publish its range: `Ok(None)`. Anything else that is not `{"min": "<v>", "max": "<v>"}`
/// with `min <= max` is refused by name.
pub fn parse_range(value: Option<&serde_json::Value>) -> Result<Option<ContainerRange>, String> {
    let Some(value) = value else {
        return Ok(None);
    };
    let bound = |name: &str| {
        let text = value
            .get(name)
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| format!("{RANGE_KEY}: no `{name}` version in {value}"))?;
        parse_components(text).map_err(|reason| format!("{RANGE_KEY}: `{name}` {reason}"))?;
        Ok::<_, String>(text.to_owned())
    };
    let (min, max) = (bound("min")?, bound("max")?);
    if compare(&min, &max)? == Ordering::Greater {
        return Err(format!("{RANGE_KEY}: `min` {min} is above `max` {max}"));
    }
    Ok(Some(ContainerRange { min, max }))
}

/// A container version's numeric components; refused unless it is dot-separated digits.
fn parse_components(version: &str) -> Result<Vec<u64>, String> {
    version
        .split('.')
        .map(|part| {
            if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                return Err(format!(
                    "{version:?} is not a container version (digits and dots)"
                ));
            }
            part.parse::<u64>().map_err(|_| {
                format!("{version:?} is not a container version (component too large)")
            })
        })
        .collect()
}

/// Compares two container versions component by component as numbers ("0.10" > "0.2");
/// a missing component counts as 0. A version that is not dot-separated digits is refused.
pub fn compare(a: &str, b: &str) -> Result<Ordering, String> {
    let (a, b) = (parse_components(a)?, parse_components(b)?);
    let at = |parts: &[u64], i: usize| parts.get(i).copied().unwrap_or(0);
    Ok((0..a.len().max(b.len()))
        .map(|i| at(&a, i).cmp(&at(&b, i)))
        .find(|order| order.is_ne())
        .unwrap_or(Ordering::Equal))
}

/// Where the installed container `local` stands against the engine's range. `None`: serve it
/// (inside the range, or nothing to check against: no range published, no local version read).
pub fn fit(
    local: Option<&str>,
    range: &Result<Option<ContainerRange>, String>,
) -> Option<ContainerFit> {
    let local = local?;
    let range = match range {
        Ok(Some(range)) => range,
        Ok(None) => return None,
        Err(reason) => {
            return Some(ContainerFit::Refused {
                reason: reason.clone(),
            });
        }
    };
    let refused = |reason: String| ContainerFit::Refused {
        reason: format!("the installed container version: {reason}"),
    };
    match compare(local, &range.min) {
        Err(reason) => return Some(refused(reason)),
        Ok(Ordering::Less) => {
            return Some(ContainerFit::ModelOlder {
                local: local.to_owned(),
                min: range.min.clone(),
            });
        }
        Ok(_) => {}
    }
    match compare(local, &range.max) {
        Err(reason) => Some(refused(reason)),
        Ok(Ordering::Greater) => Some(ContainerFit::EngineOlder {
            local: local.to_owned(),
            max: range.max.clone(),
        }),
        Ok(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn range(min: &str, max: &str) -> Result<Option<ContainerRange>, String> {
        Ok(Some(ContainerRange {
            min: min.into(),
            max: max.into(),
        }))
    }

    #[test]
    fn the_engine_range_is_read_from_its_key() {
        let value = json!({"min": "0.2", "max": "0.3"});
        assert_eq!(parse_range(Some(&value)), range("0.2", "0.3"));
    }

    #[test]
    fn an_engine_without_the_key_publishes_no_range() {
        assert_eq!(parse_range(None), Ok(None));
    }

    #[test]
    fn a_malformed_range_is_refused_by_name() {
        for value in [
            json!("0.2"),
            json!({"min": "0.2"}),
            json!({"min": 0.2, "max": "0.2"}),
            json!({"min": "0.x", "max": "0.2"}),
            json!({"min": "0.3", "max": "0.2"}),
            json!({"min": "", "max": "0.2"}),
        ] {
            let refusal = parse_range(Some(&value)).expect_err(&value.to_string());
            assert!(refusal.contains(RANGE_KEY), "{refusal}");
        }
    }

    #[test]
    fn versions_compare_numerically_per_component() {
        assert_eq!(compare("0.10", "0.2"), Ok(Ordering::Greater));
        assert_eq!(compare("0.2", "0.2.0"), Ok(Ordering::Equal));
        assert_eq!(compare("0.1", "0.2"), Ok(Ordering::Less));
        assert_eq!(compare("1.0", "0.99"), Ok(Ordering::Greater));
        for bad in ["", "0..2", "v0.2", "0.2-rc", " 0.2"] {
            assert!(compare(bad, "0.2").is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_container_inside_the_range_is_served_even_when_the_hub_has_a_newer_one() {
        assert_eq!(fit(Some("0.2"), &range("0.2", "0.2")), None);
        assert_eq!(fit(Some("0.3"), &range("0.2", "0.10")), None);
    }

    #[test]
    fn a_container_below_the_range_asks_for_the_model_update() {
        assert_eq!(
            fit(Some("0.1"), &range("0.2", "0.2")),
            Some(ContainerFit::ModelOlder {
                local: "0.1".into(),
                min: "0.2".into()
            })
        );
    }

    #[test]
    fn a_container_above_the_range_asks_for_the_engine_update() {
        assert_eq!(
            fit(Some("0.10"), &range("0.2", "0.2")),
            Some(ContainerFit::EngineOlder {
                local: "0.10".into(),
                max: "0.2".into()
            })
        );
    }

    #[test]
    fn without_a_published_range_or_a_local_version_nothing_is_checked() {
        assert_eq!(fit(Some("0.1"), &Ok(None)), None);
        assert_eq!(fit(None, &range("0.2", "0.2")), None);
    }

    #[test]
    fn a_malformed_range_or_local_version_is_refused_by_name() {
        let refused = fit(Some("0.2"), &Err(format!("{RANGE_KEY}: not an object")));
        assert!(
            matches!(&refused, Some(ContainerFit::Refused { reason }) if reason.contains(RANGE_KEY)),
            "{refused:?}"
        );
        let refused = fit(Some("zero.two"), &range("0.2", "0.2"));
        assert!(
            matches!(&refused, Some(ContainerFit::Refused { reason }) if reason.contains("zero.two")),
            "{refused:?}"
        );
    }

    #[test]
    fn the_fit_reaches_the_frontend_tagged_by_kind() {
        let fit = ContainerFit::EngineOlder {
            local: "0.3".into(),
            max: "0.2".into(),
        };
        assert_eq!(
            serde_json::to_value(&fit).unwrap(),
            json!({"kind": "engineOlder", "local": "0.3", "max": "0.2"})
        );
    }
}
