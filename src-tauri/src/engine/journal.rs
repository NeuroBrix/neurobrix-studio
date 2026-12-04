//! Studio's first-run journal: what the engine install did, step by step.
//!
//! Contract
//! - Input: lines the installer bricks write as each step ends (who, step,
//!   outcome, duration, reason), and the final outcome.
//! - Output: the lines appended to `first-run.log` in Studio's data folder, each
//!   prefixed with the unix time, so a slow or failed first run says where its
//!   time went.
//! - Refusal: a line that cannot be written is an `Err` naming the file; the
//!   caller reports it and the install goes on (the journal is a witness, not a
//!   step).
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const FILE_NAME: &str = "first-run.log";

pub struct Journal {
    path: PathBuf,
}

impl Journal {
    pub fn in_dir(dir: &Path) -> Self {
        Self {
            path: dir.join(FILE_NAME),
        }
    }

    #[cfg(test)]
    fn path(&self) -> &Path {
        &self.path
    }

    /// Appends `line`, prefixed with the unix time in seconds.
    pub fn write(&self, line: &str) -> Result<(), String> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let named = |e: std::io::Error| format!("{}: {e}", self.path.display());
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(named)?;
        }
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .map_err(named)?;
        writeln!(file, "{now} {line}").map_err(named)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_appended_with_their_time() {
        let dir = std::env::temp_dir().join(format!(
            "nbx_studio_journal_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let journal = Journal::in_dir(&dir);
        journal.write("start").unwrap();
        journal.write("end outcome=failed").unwrap();
        let text = std::fs::read_to_string(journal.path()).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].ends_with(" start"), "{text}");
        assert!(
            lines[1].split_once(' ').unwrap().0.parse::<u64>().is_ok(),
            "{text}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
