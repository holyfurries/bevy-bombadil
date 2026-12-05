//! Offline rendering of Bevy discovery states in Bombadil's binary trace container.
use crate::{Action, Phase};
use bombadil_trace::{TraceDriver, open_trace, tag, write_envelope, write_record};
use serde::{Deserialize, Serialize};
use std::{
    fmt::Write as _,
    io::{self, Write},
    path::Path,
};

// Local extension code, not an upstream-assigned browser or terminal driver.
const BEVY: TraceDriver = TraceDriver::Unknown(0x4245);

#[derive(Serialize, Deserialize)]
pub(crate) struct Change {
    pub name: String,
    pub previous: Option<String>,
    pub value: String,
}
#[derive(Serialize, Deserialize)]
pub(crate) struct Violation {
    pub property: String,
    pub message: String,
}
#[derive(Serialize, Deserialize)]
pub(crate) struct State {
    pub seed: u64,
    pub step: usize,
    pub phase: Phase,
    pub action: Option<Action>,
    pub changes: Vec<Change>,
    pub violation: Option<Violation>,
}

impl State {
    pub(crate) fn line(&self, line: &mut String) {
        if let Some(action) = &self.action {
            write!(line, "{} {action} {:?}", self.step, self.phase).unwrap();
        } else {
            line.push_str("Startup");
        }
        for change in &self.changes {
            write!(line, " | {}: ", change.name.escape_debug()).unwrap();
            if let Some(old) = &change.previous {
                write!(line, "{} -> ", old.escape_debug()).unwrap();
            }
            write!(line, "{}", change.value.escape_debug()).unwrap();
        }
    }
}

pub(crate) struct DiscoveryReport<'a> {
    file: tempfile::NamedTempFile,
    path: &'a Path,
}
impl<'a> DiscoveryReport<'a> {
    pub(crate) fn new(path: &'a Path) -> io::Result<Self> {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        write_envelope(&mut file, BEVY)?;
        Ok(Self { file, path })
    }
    pub(crate) fn flush(
        &mut self,
        states: &mut Vec<State>,
        failure: Option<&crate::Counterexample>,
    ) -> io::Result<()> {
        if let Some(failure) = failure {
            states
                .last_mut()
                .expect("a failing update was sampled")
                .violation = Some(Violation {
                property: failure.invariant.clone(),
                message: failure.message.clone(),
            });
        }
        for state in states.drain(..) {
            write_record(&mut self.file, tag::STATE, &[&serde_json::to_vec(&state)?])?;
        }
        Ok(())
    }
    pub(crate) fn publish(mut self) -> io::Result<()> {
        write_record(&mut self.file, tag::END, &[])?;
        self.file.persist_noclobber(self.path).map_err(|e| {
            io::Error::new(
                e.error.kind(),
                format!("{}: {}", self.path.display(), e.error),
            )
        })?;
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub enum TraceFormat {
    Text,
    Json,
}

/// Stream text or one JSON object per completed update. No app or property registration required.
pub fn render_trace(
    path: impl AsRef<Path>,
    format: TraceFormat,
    mut output: impl Write,
) -> io::Result<()> {
    let mut reader = open_trace::<State>(path.as_ref())
        .map_err(io::Error::other)?
        .without_payloads();
    if reader.driver != BEVY {
        return Err(io::Error::other("not a Bevy discovery trace"));
    }
    let mut line = String::new();
    for state in &mut reader {
        let state = state.map_err(io::Error::other)?;
        let data = state.metadata;
        match format {
            TraceFormat::Json => {
                serde_json::to_writer(&mut output, &data)?;
                writeln!(output)?;
            }
            TraceFormat::Text => {
                if state.index == 0 {
                    writeln!(output, "Original discovery (seed {})", data.seed)?;
                }
                line.clear();
                data.line(&mut line);
                writeln!(output, "{line}")?;
                if let Some(v) = data.violation {
                    writeln!(
                        output,
                        "Violation at step {} ({:?}): {:?}: {}",
                        data.step,
                        data.phase,
                        v.property,
                        v.message.escape_debug()
                    )?;
                }
            }
        }
    }
    if !reader.finished() {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "incomplete discovery trace",
        ));
    }
    Ok(())
}
