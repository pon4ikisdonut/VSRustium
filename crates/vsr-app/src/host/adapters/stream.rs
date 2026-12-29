//! One replaceable preview per serial request. A snapshot only indexes the
//! original immutable include list. It cannot supply paths or add test IDs.
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use serde_json::Value;
use std::sync::{Arc, Mutex};

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub(crate) struct Progress {
    seq: u64,
    pub(super) serial: u32,
    pub generation: u32,
    pub profile: u32,
    pub states: String,
    pub output: String,
}

struct Run {
    serial: u64,
    generation: u64,
    profile: u64,
    previous: Vec<u8>,
    count: usize,
    latest: Option<Progress>,
}

#[derive(Default, Clone)]
pub(crate) struct Mailbox(Arc<Mutex<Option<Run>>>);

impl Mailbox {
    pub fn begin(&self, test: Option<&Value>) {
        let run = test.and_then(|test| {
            let count = test["include"].as_array()?.len();
            if !(1..=2048).contains(&count)
                || !matches!(test["action"].as_str(), Some("run" | "coverage"))
            {
                return None;
            }
            Some(Run {
                serial: test["serial"].as_u64()?,
                generation: test["generation"].as_u64()?,
                profile: test["profile"].as_u64()?,
                previous: vec![b'q'; count],
                count: 0,
                latest: None,
            })
        });
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = run;
    }

    pub fn publish(&self, update: Progress, expected: u64, bytes: usize) -> Result<()> {
        let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let run = slot.as_mut().context("No test run in progress")?;
        ensure!(
            bytes <= 8192 && run.count < 1024 && update.output.len() <= 2048,
            "Test progress limit exceeded"
        );
        ensure!(
            update.seq == expected
                && u64::from(update.serial) == run.serial
                && u64::from(update.generation) == run.generation
                && u64::from(update.profile) == run.profile,
            "Unexpected test progress"
        );
        // q = queued, r = running, p/f/s = immutable terminal states.
        ensure!(
            run.previous.len() == update.states.len()
                && run.previous.iter().copied().zip(update.states.bytes()).all(|(from, to)| {
                    from == to
                        || matches!((from, to), (b'q', b'r') | (b'q' | b'r', b'p' | b'f' | b's'))
                }),
            "Invalid test progress"
        );
        run.previous.copy_from_slice(update.states.as_bytes());
        run.count += 1;
        run.latest = Some(update);
        Ok(())
    }

    pub fn take(&self) -> Option<Progress> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).as_mut()?.latest.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn previews_are_bounded_monotone_and_owned_by_the_active_request() -> Result<()> {
        let stream = Mailbox::default();
        let test = json!({"action":"coverage","serial":2,"generation":3,"profile":4,"include":[["a","x"],["b","x"]]});
        let update = |s: &str| Progress {
            seq: 5,
            serial: 2,
            generation: 3,
            profile: 4,
            states: s.into(),
            output: String::new(),
        };
        assert!(stream.publish(update("qq"), 5, 80).is_err());
        stream.begin(Some(&test));
        for record in [
            Progress { serial: 1, ..update("rr") },
            Progress { profile: 6, ..update("rr") },
            Progress { generation: 7, ..update("rr") },
            Progress { output: "a".repeat(2049), ..update("rr") },
            update("r"),
            update("rrr"),
            update("xx"),
        ] {
            assert!(stream.publish(record, 5, 80).is_err());
        }
        assert!(stream.publish(update("qq"), 6, 80).is_err());
        assert!(stream.publish(update("qq"), 5, 8193).is_err());
        stream.publish(update("rq"), 5, 80)?;
        stream.publish(update("fr"), 5, 80)?;
        assert_eq!(stream.take().unwrap().states, "fr");
        assert!(stream.take().is_none());
        for invalid in ["pr", "fq", "rr"] {
            assert!(stream.publish(update(invalid), 5, 80).is_err());
        }
        for _ in 2..1024 {
            stream.publish(update("fs"), 5, 80)?;
        }
        assert!(stream.publish(update("fs"), 5, 80).is_err());
        stream.begin(Some(&test));
        assert!(stream.take().is_none());
        Ok(())
    }
}
