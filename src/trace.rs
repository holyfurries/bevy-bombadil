//! Portable failure artifacts. A versioned RON file contains the discovery seed, concrete
//! actions and expected first failure. Supply the app and its properties separately.

use crate::{CheckedExplorer, Counterexample, PendingResponse, Verdict};
use bevy::prelude::App;
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{self, Read, Write},
    path::Path,
};
use tempfile::NamedTempFile;

const MAX_TRACE_BYTES: usize = 8 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
enum TraceFile<T> {
    V1(T),
    V3(T),
}

impl Counterexample {
    pub(crate) fn same_violation(&self, other: &Self) -> bool {
        self.invariant == other.invariant
            && self.message == other.message
            && self.phase == other.phase
    }

    fn requires_v3(&self) -> bool {
        self.trace
            .iter()
            .any(|action| matches!(action, crate::Action::KeyPress { .. }))
    }

    /// Publish a complete trace without overwriting an existing artifact. The parent
    /// directory must exist. Both reading and writing support files up to 8 MiB.
    pub fn save(&self, path: impl AsRef<Path>) -> io::Result<()> {
        let path = path.as_ref();
        let artifact = if self.requires_v3() {
            TraceFile::V3(self)
        } else {
            TraceFile::V1(self)
        };
        let data = ron::ser::to_string_pretty(&artifact, ron::ser::PrettyConfig::default())
            .map_err(io::Error::other)?;
        if data.len() > MAX_TRACE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "trace exceeds 8 MiB",
            ));
        }
        let directory = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut file = NamedTempFile::new_in(directory)?;
        file.write_all(data.as_bytes())?;
        file.persist_noclobber(path)?;
        Ok(())
    }

    /// Load a V1 or V3 failure. V2 used the retired menu-key format. Unknown versions and malformed or oversized files are rejected.
    pub fn load(path: impl AsRef<Path>) -> io::Result<Self> {
        let mut data = Vec::new();
        File::open(path)?
            .take(MAX_TRACE_BYTES as u64 + 1)
            .read_to_end(&mut data)?;
        if data.len() > MAX_TRACE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "trace exceeds 8 MiB",
            ));
        }
        match ron::de::from_bytes::<TraceFile<Self>>(&data)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?
        {
            TraceFile::V1(failure) if failure.requires_v3() => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "keyboard input requires a V3 trace",
            )),
            TraceFile::V1(failure) | TraceFile::V3(failure) => Ok(failure),
        }
    }
}

#[derive(Debug)]
pub enum Reproduction {
    Reproduced,
    /// A different property, diagnostic, phase, or failing step was observed.
    DifferentViolation(Counterexample),
    /// No failure on this prefix. Outstanding deadlines, if any, are retained.
    NoViolation {
        pending: Vec<PendingResponse>,
    },
}

impl CheckedExplorer<'_> {
    /// Execute only the saved inputs. An error means an action could not be executed,
    /// not that the app passed. Use `explorer.checking(&[])` for snapshot-only runs.
    pub fn reproduce(
        &self,
        build_app: impl Fn() -> App,
        expected: &Counterexample,
    ) -> Result<Reproduction, String> {
        Ok(match self.replay(build_app, &expected.trace)? {
            Verdict::Violated(actual)
                if actual.same_violation(expected)
                    && actual.trace.len() == expected.trace.len() =>
            {
                Reproduction::Reproduced
            }
            Verdict::Violated(actual) => Reproduction::DifferentViolation(actual),
            Verdict::Passed => Reproduction::NoViolation {
                pending: Vec::new(),
            },
            Verdict::Pending(pending) => Reproduction::NoViolation { pending },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Action, Explorer};

    #[test]
    fn v1_artifact_distinguishes_changed_failure_from_unreachable_input() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("button.ron");
        let v1 = r#"V1((seed:42,phase:Press,invariant:"saved",message:"old failure",trace:[ClickButton(index:0,label:"Save")]))"#;
        std::fs::write(&path, v1).unwrap();
        let expected = Counterexample::load(&path).unwrap();
        assert!(
            matches!(&expected.trace[..], [Action::ClickButton { label, .. }] if label == "Save")
        );
        assert_eq!(
            expected.save(&path).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), v1);
        let explorer = Explorer::new(42);
        let error = explorer
            .checking(&[])
            .reproduce(App::new, &expected)
            .unwrap_err();
        assert!(error.contains("missing button"));
        let explorer = explorer.with_invariant("other", |_| Err("new failure".into()));
        assert!(
            matches!(explorer.checking(&[]).reproduce(App::new, &expected).unwrap(), Reproduction::DifferentViolation(actual) if actual.invariant == "other")
        );
        std::fs::write(&path, v1.replace("V1", "V2")).unwrap();
        assert_eq!(
            Counterexample::load(&path).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}
