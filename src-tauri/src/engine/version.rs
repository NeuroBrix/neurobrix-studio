//! Engine versions, read as Python packaging versions (PEP 440).
//!
//! The engine is a Python package: its version, as `neurobrix info` stamps it
//! and as PyPI lists it, follows PEP 440 (`0.7.11rc1`, `0.7.11.post1`,
//! `0.8.0.dev2`, `0.7.10+local`), which semver does not read. This module
//! parses such a version, orders two of them as the packaging standard does, and checks one
//! against the tested range.

use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

/// The tested engine range - the single source of truth (README points
/// here); changing it is deliberate, never a drive-by. NeuroBrix Studio
/// targets the stable 0.8.x engine series (`neurobrix serve --http`,
/// `neurobrix.info/2`, container v0.2) from 0.8.3 on: an older 0.8 engine is
/// outside the range, so the start-up check upgrades it. A PEP 440 specifier set.
pub const SUPPORTED_ENGINE_RANGE: &str = ">=0.8.3,<0.9";

#[derive(Debug, PartialEq)]
pub enum VersionCheck {
    Compatible,
    Incompatible,
}

#[derive(Debug, PartialEq)]
pub enum VersionError {
    Malformed,
}

/// A pre-release phase, in PEP 440 order: alpha < beta < release candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Phase {
    Alpha,
    Beta,
    Candidate,
}

/// A local-version segment: a number sorts after any word (PEP 440).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum LocalPart {
    Word(String),
    Number(u64),
}

/// One side of a sort key: below every value, a value, or above every value.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Bound<T> {
    Below,
    Value(T),
    Above,
}

/// A parsed PEP 440 version.
#[derive(Debug, Clone)]
pub struct EngineVersion {
    epoch: u64,
    release: Vec<u64>,
    pre: Option<(Phase, u64)>,
    post: Option<u64>,
    dev: Option<u64>,
    local: Vec<LocalPart>,
    text: String,
}

impl EngineVersion {
    pub fn is_prerelease(&self) -> bool {
        self.pre.is_some() || self.dev.is_some()
    }

    /// The release numbers without their trailing zeros: `1.0` equals `1.0.0`.
    fn trimmed_release(&self) -> &[u64] {
        let end = self
            .release
            .iter()
            .rposition(|part| *part != 0)
            .map_or(0, |last| last + 1);
        &self.release[..end]
    }

    /// The sort key of PEP 440's ordering.
    #[allow(clippy::type_complexity)]
    fn key(
        &self,
    ) -> (
        u64,
        &[u64],
        Bound<(Phase, u64)>,
        Bound<u64>,
        Bound<u64>,
        &[LocalPart],
    ) {
        // A development release with no pre or post part comes before the
        // pre-releases of its release (1.0.dev1 < 1.0a1); a final release
        // comes after them.
        let pre = match (self.pre, self.post, self.dev) {
            (None, None, Some(_)) => Bound::Below,
            (None, _, _) => Bound::Above,
            (Some(pre), _, _) => Bound::Value(pre),
        };
        let post = self.post.map_or(Bound::Below, Bound::Value);
        let dev = self.dev.map_or(Bound::Above, Bound::Value);
        (
            self.epoch,
            self.trimmed_release(),
            pre,
            post,
            dev,
            &self.local,
        )
    }

    /// The same version without its local part, as specifiers compare it.
    fn public(&self) -> EngineVersion {
        EngineVersion {
            local: Vec::new(),
            ..self.clone()
        }
    }

    fn same_release(&self, other: &EngineVersion) -> bool {
        self.epoch == other.epoch && self.trimmed_release() == other.trimmed_release()
    }
}

impl PartialEq for EngineVersion {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for EngineVersion {}

impl PartialOrd for EngineVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for EngineVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        self.key().cmp(&other.key())
    }
}

impl fmt::Display for EngineVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

/// A cursor over the lower-cased text of a version.
struct Reader<'a> {
    rest: &'a str,
}

impl Reader<'_> {
    fn number(&mut self) -> Option<u64> {
        let end = self
            .rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(self.rest.len());
        if end == 0 {
            return None;
        }
        let value = self.rest[..end].parse().ok()?;
        self.rest = &self.rest[end..];
        Some(value)
    }

    fn eat(&mut self, prefix: &str) -> bool {
        match self.rest.strip_prefix(prefix) {
            Some(rest) => {
                self.rest = rest;
                true
            }
            None => false,
        }
    }

    /// An optional separator (`.`, `-` or `_`).
    fn separator(&mut self) -> bool {
        self.eat(".") || self.eat("-") || self.eat("_")
    }

    /// Try `parse`; leave the cursor where it was when it gives nothing.
    fn attempt<T>(&mut self, parse: impl FnOnce(&mut Self) -> Option<T>) -> Option<T> {
        let saved = self.rest;
        let value = parse(self);
        if value.is_none() {
            self.rest = saved;
        }
        value
    }

    /// One of `words`, longest first, then an optional separator and number.
    fn labelled(&mut self, words: &[&str]) -> Option<(String, Option<u64>)> {
        self.separator();
        let word = words.iter().find(|word| self.eat(word))?;
        let number = self.attempt(|r| {
            r.separator();
            r.number()
        });
        Some(((*word).to_owned(), number))
    }
}

impl FromStr for EngineVersion {
    type Err = VersionError;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        let text = input.trim();
        let lowered = text.to_ascii_lowercase();
        let mut r = Reader {
            rest: lowered.strip_prefix('v').unwrap_or(&lowered),
        };

        let epoch = r
            .attempt(|r| {
                let epoch = r.number()?;
                r.eat("!").then_some(epoch)
            })
            .unwrap_or(0);

        let mut release = vec![r.number().ok_or(VersionError::Malformed)?];
        while let Some(part) = r.attempt(|r| {
            r.eat(".").then_some(())?;
            r.number()
        }) {
            release.push(part);
        }

        let pre = r.attempt(|r| {
            let (word, number) =
                r.labelled(&["preview", "alpha", "beta", "pre", "rc", "a", "b", "c"])?;
            let phase = match word.as_str() {
                "a" | "alpha" => Phase::Alpha,
                "b" | "beta" => Phase::Beta,
                _ => Phase::Candidate,
            };
            Some((phase, number.unwrap_or(0)))
        });

        let post = r
            .attempt(|r| {
                r.eat("-").then_some(())?;
                r.number()
            })
            .or_else(|| {
                r.attempt(|r| {
                    let (_, number) = r.labelled(&["post", "rev", "r"])?;
                    Some(number.unwrap_or(0))
                })
            });

        let dev = r.attempt(|r| {
            let (_, number) = r.labelled(&["dev"])?;
            Some(number.unwrap_or(0))
        });

        let mut local = Vec::new();
        if r.eat("+") {
            for segment in r.rest.split(['.', '-', '_']) {
                if segment.is_empty() || !segment.chars().all(|c| c.is_ascii_alphanumeric()) {
                    return Err(VersionError::Malformed);
                }
                local.push(match segment.parse::<u64>() {
                    Ok(number) if segment.chars().all(|c| c.is_ascii_digit()) => {
                        LocalPart::Number(number)
                    }
                    _ => LocalPart::Word(segment.to_owned()),
                });
            }
            r.rest = "";
        }

        if !r.rest.is_empty() {
            return Err(VersionError::Malformed);
        }
        Ok(EngineVersion {
            epoch,
            release,
            pre,
            post,
            dev,
            local,
            text: text.to_owned(),
        })
    }
}

/// One clause of a specifier set (`>=0.7.0`).
#[derive(Debug, Clone, Copy, PartialEq)]
enum Operator {
    AtLeast,
    Above,
    AtMost,
    Below,
    Equal,
    NotEqual,
}

fn clause_matches(version: &EngineVersion, operator: Operator, bound: &EngineVersion) -> bool {
    let candidate = version.public();
    match operator {
        Operator::AtLeast => candidate >= *bound,
        Operator::AtMost => candidate <= *bound,
        Operator::Equal => candidate == *bound,
        Operator::NotEqual => candidate != *bound,
        // `<V` admits no pre-release of V itself unless V is one (PEP 440):
        // `<0.8` refuses 0.8.0rc1.
        Operator::Below => {
            candidate < *bound
                && !(candidate.is_prerelease()
                    && !bound.is_prerelease()
                    && candidate.same_release(bound))
        }
        // `>V` admits no post-release of V unless V is one.
        Operator::Above => {
            candidate > *bound
                && !(candidate.post.is_some()
                    && bound.post.is_none()
                    && candidate.same_release(bound)
                    && candidate.pre == bound.pre)
        }
    }
}

fn parse_clause(clause: &str) -> Option<(Operator, EngineVersion)> {
    let clause = clause.trim();
    let (operator, rest) = [
        (">=", Operator::AtLeast),
        ("<=", Operator::AtMost),
        ("==", Operator::Equal),
        ("!=", Operator::NotEqual),
        (">", Operator::Above),
        ("<", Operator::Below),
    ]
    .into_iter()
    .find_map(|(symbol, operator)| clause.strip_prefix(symbol).map(|rest| (operator, rest)))?;
    Some((operator, rest.parse().ok()?))
}

/// Whether `version` falls inside the PEP 440 specifier set `range`.
pub fn in_range(version: &EngineVersion, range: &str) -> bool {
    range.split(',').all(|clause| {
        let (operator, bound) =
            parse_clause(clause).expect("an engine range must be a valid specifier set");
        clause_matches(version, operator, &bound)
    })
}

/// Whether `version` falls inside the specifier set `range` read from outside
/// (a package's interpreter requirement): `None` when a clause is not one this parser
/// reads (such as `~=`), so the caller lets the package tool decide.
pub fn try_in_range(version: &EngineVersion, range: &str) -> Option<bool> {
    let mut inside = true;
    for clause in range.split(',').map(str::trim).filter(|c| !c.is_empty()) {
        let (operator, bound) = parse_clause(clause)?;
        inside &= clause_matches(version, operator, &bound);
    }
    Some(inside)
}

pub fn check_supported(engine_version: &str) -> Result<VersionCheck, VersionError> {
    let version: EngineVersion = engine_version.parse()?;
    if in_range(&version, SUPPORTED_ENGINE_RANGE) {
        Ok(VersionCheck::Compatible)
    } else {
        Ok(VersionCheck::Incompatible)
    }
}

/// Whether `latest` is a newer engine than `installed`, both read as PEP 440.
pub fn is_newer(latest: &str, installed: &str) -> Result<bool, VersionError> {
    let latest: EngineVersion = latest.parse()?;
    let installed: EngineVersion = installed.parse()?;
    Ok(latest > installed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(text: &str) -> EngineVersion {
        text.parse()
            .unwrap_or_else(|_| panic!("{text} is a PEP 440 version"))
    }

    #[test]
    fn versions_inside_the_range_are_compatible() {
        for version in [
            "0.8.3",
            "0.8.4",
            "0.8.9",
            "0.8.11rc1",
            "0.8.11.post1",
            "0.8.12.dev3",
            "0.8.10+local.7",
        ] {
            assert_eq!(
                check_supported(version),
                Ok(VersionCheck::Compatible),
                "{version}"
            );
        }
    }

    #[test]
    fn versions_outside_the_range_are_incompatible() {
        // Older 0.5.x / 0.6.x / 0.7.x series, the 0.8 engines before 0.8.3 and
        // untested 0.9.x+ releases are outside the tested Studio engine
        // contract, and so are the pre-releases of the bounds themselves
        // (0.8.3rc1 comes before 0.8.3; `<0.9` admits no 0.9 pre-release).
        for version in [
            "0.5",
            "0.5.4",
            "v0.5.4",
            "0.6.16",
            "0.7.11",
            "0.8.0",
            "0.8.1",
            "0.8.2",
            "0.8.2.post1",
            "0.8.3-rc.1",
            "0.8.3rc1",
            "0.9.0rc1",
            "0.9.0.dev1",
            "0.9.0",
            "1.0.0",
            "1!0.8.1",
        ] {
            assert_eq!(
                check_supported(version),
                Ok(VersionCheck::Incompatible),
                "{version}"
            );
        }
    }

    #[test]
    fn text_that_is_not_a_version_is_malformed() {
        for version in [
            "",
            "v",
            "not.a.version",
            "0.7.",
            "0.7.1rc1rc2",
            "0.7.1+",
            "0.7.1+a..b",
            "0.7 1",
        ] {
            assert_eq!(
                check_supported(version),
                Err(VersionError::Malformed),
                "{version}"
            );
        }
    }

    #[test]
    fn versions_sort_as_pep_440_orders_them() {
        // Each version is newer than the one before it.
        let ordered = [
            "0.7.10",
            "0.7.11.dev1",
            "0.7.11a1.dev1",
            "0.7.11a1",
            "0.7.11b2",
            "0.7.11rc1.dev4",
            "0.7.11rc1",
            "0.7.11rc1.post1",
            "0.7.11rc2",
            "0.7.11",
            "0.7.11+build.1",
            "0.7.11+build.2",
            "0.7.11+build.2.x",
            "0.7.11.post1.dev1",
            "0.7.11.post1",
            "0.7.11.post2",
            "0.7.12",
            "0.8",
            "1!0.1",
        ];
        for pair in ordered.windows(2) {
            assert!(v(pair[0]) < v(pair[1]), "{} < {}", pair[0], pair[1]);
        }
    }

    #[test]
    fn spellings_of_one_version_are_equal() {
        for (left, right) in [
            ("0.7.11rc1", "0.7.11-RC.1"),
            ("0.7.11rc1", "0.7.11c1"),
            ("0.7.11rc1", "0.7.11pre1"),
            ("0.7.11a0", "0.7.11alpha"),
            ("0.7.11.post1", "0.7.11-1"),
            ("0.7.11.post1", "0.7.11_rev1"),
            ("0.7.11.dev0", "0.7.11dev"),
            ("0.7", "0.7.0"),
            ("0.7.0", "v0.7.0"),
            ("0.7.0", "0!0.7.0"),
        ] {
            assert_eq!(v(left), v(right), "{left} == {right}");
        }
    }

    #[test]
    fn a_local_number_sorts_after_a_local_word() {
        assert!(v("0.7.11+abc") < v("0.7.11+5"));
    }

    #[test]
    fn newer_compares_release_candidates_post_and_dev_releases() {
        assert_eq!(is_newer("0.7.11rc1", "0.7.10"), Ok(true));
        assert_eq!(is_newer("0.7.11", "0.7.11rc1"), Ok(true));
        assert_eq!(is_newer("0.7.11.post1", "0.7.11"), Ok(true));
        assert_eq!(is_newer("0.7.11", "0.7.11.dev2"), Ok(true));
        assert_eq!(is_newer("0.7.10", "0.7.10+local"), Ok(false));
        assert_eq!(is_newer("0.7.10", "0.7.10"), Ok(false));
        assert_eq!(is_newer("0.7.10", "0.7.11rc1"), Ok(false));
        assert_eq!(is_newer("latest", "0.7.10"), Err(VersionError::Malformed));
    }

    #[test]
    fn the_range_admits_no_pre_release_of_its_upper_bound() {
        let range = ">=0.7.0,<0.8";
        assert!(in_range(&v("0.7.99rc1"), range));
        assert!(!in_range(&v("0.8.0a1"), range));
        assert!(!in_range(&v("0.8.0"), range));
    }

    #[test]
    fn a_strictly_greater_bound_admits_no_post_release_of_itself() {
        assert!(!in_range(&v("0.7.0.post1"), ">0.7.0"));
        assert!(in_range(&v("0.7.1"), ">0.7.0"));
        assert!(in_range(&v("0.7.0.post2"), ">0.7.0.post1"));
    }

    #[test]
    fn the_supported_range_is_a_valid_specifier_set() {
        assert!(SUPPORTED_ENGINE_RANGE
            .split(',')
            .all(|c| parse_clause(c).is_some()));
    }
}
