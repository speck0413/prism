//! Drift fingerprint of the CLI behind a backend: how many input tokens a fixed tiny call sends.
//! A new CLI version that sends more (or less) shows up as drift. Records live in the user cache.

use crate::backend::{Backend, Probe};
use crate::catalogue;
use crate::models::Models;
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::PathBuf;

/// How many candidate models the probe tries when some are refused.
const MAX_CANDIDATES: usize = 3;

/// One fingerprint: the probe's input total for a CLI version on a model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    /// Display name of the runtime (`Claude Code`).
    #[serde(default)]
    pub label: String,
    pub cli_version: String,
    pub model: String,
    /// input + cache read + cache creation tokens.
    pub input_total: u64,
    pub ts: String,
}

/// A change in the per-call input between two CLI versions (same probe model).
#[derive(Debug, Clone, PartialEq)]
pub struct Drift {
    pub label: String,
    pub from: String,
    pub to: String,
    pub delta: i64,
}

impl Drift {
    pub fn message(&self) -> String {
        let (label, to, from) = (&self.label, &self.to, &self.from);
        match self.delta {
            0 => format!("{label} {to} sends the same input per call as {from}"),
            d if d > 0 => {
                format!("{label} {to} sends +{d} tokens per call compared with {from}")
            }
            d => format!("{label} {to} sends {d} tokens per call compared with {from}"),
        }
    }
}

pub fn log_path() -> PathBuf {
    catalogue::cache_dir().join("cli-fingerprints.jsonl")
}

/// All records, oldest first.
pub fn read() -> Vec<Record> {
    std::fs::read_to_string(log_path())
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

fn append(r: &Record) -> Result<()> {
    std::fs::create_dir_all(catalogue::cache_dir())?;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path())?;
    writeln!(f, "{}", serde_json::to_string(r)?)?;
    Ok(())
}

/// Compare the last record with the latest one of another version on the same model.
pub fn drift(records: &[Record], label: &str) -> Option<Drift> {
    let last = records.last()?;
    let before = records
        .iter()
        .rev()
        .find(|r| r.cli_version != last.cli_version && r.model == last.model)?;
    Some(Drift {
        label: label.to_string(),
        from: before.cli_version.clone(),
        to: last.cli_version.clone(),
        delta: last.input_total as i64 - before.input_total as i64,
    })
}

/// Run the probe on the cheapest available model (trying the next when one is refused), append
/// the record and return it with the drift against the previous version.
pub fn run(
    backend: &dyn Backend,
    models: &Models,
    tools: &[String],
) -> Result<(Record, Option<Drift>)> {
    let (Some(rt), Some(provider)) = (backend.runtime(), backend.provider()) else {
        bail!("backend {} has no CLI to fingerprint", backend.name());
    };
    if models.cheapest_available(provider).is_none() {
        bail!("the model catalogue lists no priced model to probe with");
    }
    for _ in 0..MAX_CANDIDATES {
        // Asked again after each refusal: the refused model is now marked unavailable.
        let Some(id) = models.cheapest_available(provider).map(|m| m.id.clone()) else {
            break;
        };
        match backend.probe(&id, tools) {
            Probe::Done { input_total } => {
                catalogue::mark(&id, true);
                let record = Record {
                    label: rt.label.clone(),
                    cli_version: rt.version.clone(),
                    model: id,
                    input_total,
                    ts: crate::engine::now_iso(),
                };
                append(&record)?;
                let d = drift(&read(), &rt.label);
                return Ok((record, d));
            }
            Probe::ModelRejected => catalogue::mark(&id, false),
            Probe::Failed(e) => bail!("fingerprint probe failed: {e}"),
            Probe::Unsupported => bail!("backend {} cannot be fingerprinted", backend.name()),
        }
    }
    bail!("every probe model was refused")
}

/// Once per CLI version: when the version differs from the last fingerprint, run the probe and
/// print what changed. Silent when the backend has no CLI or the catalogue has no model.
pub fn ensure(backend: &dyn Backend, models: &Models, tools: &[String]) {
    // Cheap checks first: asking the CLI for its version starts a process.
    let Some(provider) = backend.provider() else {
        return;
    };
    if models.cheapest_available(provider).is_none() {
        return;
    }
    let Some(rt) = backend.runtime() else { return };
    if read().last().is_some_and(|r| r.cli_version == rt.version) {
        return;
    }
    println!(
        "{} {} differs from the last fingerprint; running the fingerprint probe",
        rt.label, rt.version
    );
    match run(backend, models, tools) {
        Ok((r, d)) => {
            println!("fingerprint: {} input tokens on {}", r.input_total, r.model);
            if let Some(d) = d {
                println!("{}", d.message());
            }
        }
        Err(e) => println!("warning: {e:#}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(v: &str, m: &str, n: u64) -> Record {
        Record {
            label: String::new(),
            cli_version: v.into(),
            model: m.into(),
            input_total: n,
            ts: String::new(),
        }
    }

    #[test]
    fn drift_compares_with_the_last_other_version_on_the_same_model() {
        let rs = [rec("1", "a", 100), rec("2", "b", 50), rec("3", "a", 160)];
        let d = drift(&rs, "Claude Code").unwrap();
        assert_eq!(
            d.message(),
            "Claude Code 3 sends +60 tokens per call compared with 1"
        );
        assert!(drift(&[rec("1", "a", 1), rec("1", "a", 2)], "x").is_none());
        let d = drift(&[rec("1", "a", 100), rec("2", "a", 90)], "x").unwrap();
        assert!(d.message().contains("-10 tokens"));
    }
}
