//! Step results: one PASS/FAIL/SKIP line per step and a final summary.

use std::time::Instant;

/// Result of one proof step.
pub enum Outcome {
    /// The server behaved as zauth promises; the text is evidence.
    Pass(String),
    /// The server misbehaved or a prerequisite broke; the text says how.
    Fail(String),
    /// The step could not run here (missing config or an earlier failure).
    Skip(String),
}

/// Running tally of step outcomes, printed as they happen.
#[derive(Default)]
pub struct Report {
    passed: usize,
    failed: Vec<String>,
    skipped: usize,
}

impl Report {
    /// Print a section heading.
    pub fn section(&self, title: &str) {
        println!("\n== {title} ==");
    }

    /// Record `outcome` for `step` and print it.
    pub fn record(&mut self, step: &str, outcome: Outcome) {
        match outcome {
            Outcome::Pass(detail) => {
                self.passed += 1;
                println!("PASS  {step}{}", suffix(&detail));
            }
            Outcome::Fail(detail) => {
                self.failed.push(step.to_string());
                println!("FAIL  {step}{}", suffix(&detail));
            }
            Outcome::Skip(detail) => {
                self.skipped += 1;
                println!("SKIP  {step}{}", suffix(&detail));
            }
        }
    }

    /// Record a step that returned evidence or an error; true on a pass.
    pub fn check(&mut self, step: &str, result: anyhow::Result<String>) -> bool {
        match result {
            Ok(detail) => {
                self.record(step, Outcome::Pass(detail));
                true
            }
            Err(error) => {
                self.record(step, Outcome::Fail(format!("{error:#}")));
                false
            }
        }
    }

    /// Like [`Self::check`], but keeps the step's value for later steps.
    pub fn keep<T>(&mut self, step: &str, result: anyhow::Result<(T, String)>) -> Option<T> {
        match result {
            Ok((value, detail)) => {
                self.record(step, Outcome::Pass(detail));
                Some(value)
            }
            Err(error) => {
                self.record(step, Outcome::Fail(format!("{error:#}")));
                None
            }
        }
    }

    /// Record a step that could not run.
    pub fn skip(&mut self, step: &str, why: &str) {
        self.record(step, Outcome::Skip(why.to_string()));
    }

    /// Print the summary; true when no step failed.
    pub fn finish(&self, started: Instant) -> bool {
        println!(
            "\n== Summary: {} passed, {} failed, {} skipped in {:.1}s ==",
            self.passed,
            self.failed.len(),
            self.skipped,
            started.elapsed().as_secs_f64()
        );
        for step in &self.failed {
            println!("  failed: {step}");
        }
        self.failed.is_empty()
    }
}

fn suffix(detail: &str) -> String {
    if detail.is_empty() {
        String::new()
    } else {
        format!(" - {detail}")
    }
}
