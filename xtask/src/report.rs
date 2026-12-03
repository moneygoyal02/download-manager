//! Collects the outcome of every check, so that one run reports all problems instead of the first.

/// The result of one check: what it looked at, and anything it found wrong.
pub struct Check {
    name: String,
    notes: Vec<String>,
    problems: Vec<String>,
}

impl Check {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            notes: Vec::new(),
            problems: Vec::new(),
        }
    }

    /// Records what was examined. Shown whether or not the check passes.
    pub fn note(&mut self, text: impl Into<String>) {
        self.notes.push(text.into());
    }

    /// Records a violation. Any problem makes the check fail.
    pub fn problem(&mut self, text: impl Into<String>) {
        self.problems.push(text.into());
    }

    pub fn passed(&self) -> bool {
        self.problems.is_empty()
    }

    #[cfg(test)]
    pub fn problems(&self) -> &[String] {
        &self.problems
    }
}

#[derive(Default)]
pub struct Report {
    checks: Vec<Check>,
}

impl Report {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, check: Check) {
        self.checks.push(check);
    }

    /// Prints every check and fails if any of them found a problem. The failure names the
    /// checks that failed, so that the end of a long log says where to look.
    pub fn finish(self, what: &str) -> Result<(), String> {
        let mut failed = 0;
        for check in &self.checks {
            let verdict = if check.passed() { "ok  " } else { "FAIL" };
            println!("{verdict}  {}", check.name);
            for note in &check.notes {
                println!("        {note}");
            }
            for problem in &check.problems {
                println!("      ! {problem}");
            }
            if !check.passed() {
                failed += 1;
            }
        }
        if failed == 0 {
            let count = self.checks.len();
            let noun = if count == 1 { "check" } else { "checks" };
            println!("{what}: passed ({count} {noun})");
            Ok(())
        } else {
            let names: Vec<&str> = self
                .checks
                .iter()
                .filter(|check| !check.passed())
                .map(|check| check.name.as_str())
                .collect();
            Err(format!(
                "{what}: {failed} of {} checks failed: {}",
                self.checks.len(),
                names.join("; ")
            ))
        }
    }
}
