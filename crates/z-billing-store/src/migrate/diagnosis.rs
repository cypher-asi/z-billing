//! What the database held when an upgrade refused, so a refusal in a release
//! log says what is there instead of only what is wrong.
//!
//! Built in memory from what the upgrade already read in its transaction:
//! the rows of `_sqlx_migrations` and the live and reference schemas. Nothing
//! extra is queried and nothing is changed.
//!
//! It prints migration records (version, description, date, whether the SQL
//! ran, and which of this build's files the checksum matches) and which of
//! the tables this build's migrations create are present. Tables the
//! migrations do not create are only counted, never named: the release log
//! of a public repository is not the place for another application's schema.

use std::collections::BTreeSet;
use std::fmt;

use super::catalog::Fact;

/// Which of this build's migration files a recorded checksum equals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChecksumMatch {
    /// The file of the same version.
    SameVersion,
    /// The file of another version (the record was renumbered or reused).
    OtherVersion(i64),
    /// No file of this build.
    NoFile,
}

/// One row of `_sqlx_migrations`, without its checksum bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordSummary {
    /// Version.
    pub version: i64,
    /// Description as recorded.
    pub description: String,
    /// When it was recorded, UTC, as `YYYY-MM-DD HH:MMZ`.
    pub installed_on: String,
    /// Whether it is recorded as successful.
    pub success: bool,
    /// `execution_time` in nanoseconds; negative when recorded without running the SQL.
    pub execution_time: i64,
    /// Which file of this build its checksum equals.
    pub checksum: ChecksumMatch,
    /// Description of this build's migration with the same version, if any.
    pub expected_description: Option<String>,
}

impl fmt::Display for RecordSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:04} \"{}\", recorded {}",
            self.version, self.description, self.installed_on
        )?;
        if !self.success {
            write!(f, ", FAILED")?;
        }
        if self.execution_time < 0 {
            write!(f, ", written without running its SQL")?;
        } else {
            write!(f, ", its SQL ran")?;
        }
        match (&self.checksum, &self.expected_description) {
            (ChecksumMatch::SameVersion, _) => write!(f, "; checksum matches this build's file"),
            (ChecksumMatch::OtherVersion(other), _) => {
                write!(
                    f,
                    "; checksum matches this build's {other:04}, not its own version"
                )
            }
            (ChecksumMatch::NoFile, Some(expected)) => write!(
                f,
                "; checksum matches no file of this build (this build's {:04} is \"{expected}\")",
                self.version
            ),
            (ChecksumMatch::NoFile, None) => {
                write!(
                    f,
                    "; checksum matches no file of this build, version unknown to it"
                )
            }
        }
    }
}

/// The state of the database at a refusal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnosis {
    /// The schema the upgrade read.
    pub schema: String,
    /// Every row of `_sqlx_migrations`, by version.
    pub records: Vec<RecordSummary>,
    /// Tables this build's migrations create that the schema has.
    pub tables_present: Vec<String>,
    /// Tables this build's migrations create that the schema lacks.
    pub tables_missing: Vec<String>,
    /// How many other tables the schema has (not named).
    pub other_tables: usize,
}

impl Diagnosis {
    /// Compare the live schema with the reference schema after every migration.
    #[must_use]
    pub fn new(
        schema: &str,
        records: Vec<RecordSummary>,
        expected: &BTreeSet<Fact>,
        live: &BTreeSet<Fact>,
    ) -> Self {
        let tables = |facts: &BTreeSet<Fact>| -> BTreeSet<String> {
            facts
                .iter()
                .filter_map(|fact| match fact {
                    Fact::Table { table } => Some(table.clone()),
                    _ => None,
                })
                .collect()
        };
        let expected_tables = tables(expected);
        let live_tables = tables(live);
        let (tables_present, tables_missing) = expected_tables
            .iter()
            .cloned()
            .partition(|table| live_tables.contains(table));
        Self {
            schema: schema.to_owned(),
            records,
            tables_present,
            tables_missing,
            other_tables: live_tables.difference(&expected_tables).count(),
        }
    }
}

impl fmt::Display for Diagnosis {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "what schema {} holds (read in the same transaction):",
            self.schema
        )?;
        if self.records.is_empty() {
            writeln!(f, "  _sqlx_migrations: no records")?;
        } else {
            let foreign = self
                .records
                .iter()
                .filter(|r| r.checksum == ChecksumMatch::NoFile)
                .count();
            writeln!(
                f,
                "  _sqlx_migrations: {} records, {foreign} of them match no migration file of this build",
                self.records.len()
            )?;
            for record in &self.records {
                writeln!(f, "    {record}")?;
            }
        }
        let total = self.tables_present.len() + self.tables_missing.len();
        write!(
            f,
            "  tables this build's migrations create: {} of {total} present",
            self.tables_present.len()
        )?;
        if !self.tables_missing.is_empty() {
            write!(f, "; missing: {}", self.tables_missing.join(", "))?;
        }
        writeln!(f)?;
        write!(
            f,
            "  other tables in schema {}: {} (not named here)",
            self.schema, self.other_tables
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(name: &str) -> Fact {
        Fact::Table { table: name.into() }
    }

    fn record(version: i64, description: &str, checksum: ChecksumMatch) -> RecordSummary {
        RecordSummary {
            version,
            description: description.into(),
            installed_on: "2026-11-02 10:00Z".into(),
            success: true,
            execution_time: 1_000_000,
            checksum,
            expected_description: (version == 1).then(|| "create accounts".to_owned()),
        }
    }

    #[test]
    fn a_ledger_from_another_application_is_spelled_out() {
        let expected: BTreeSet<Fact> = [table("accounts"), table("credit_transactions")].into();
        let live: BTreeSet<Fact> = [table("users"), table("sessions")].into();
        let diagnosis = Diagnosis::new(
            "public",
            vec![
                record(1, "init", ChecksumMatch::NoFile),
                record(2, "create accounts", ChecksumMatch::OtherVersion(1)),
                record(7, "sessions", ChecksumMatch::NoFile),
            ],
            &expected,
            &live,
        );
        assert_eq!(diagnosis.other_tables, 2);
        assert_eq!(
            diagnosis.to_string(),
            "what schema public holds (read in the same transaction):\n\
             \x20 _sqlx_migrations: 3 records, 2 of them match no migration file of this build\n\
             \x20   0001 \"init\", recorded 2026-11-02 10:00Z, its SQL ran; checksum matches no file of this build (this build's 0001 is \"create accounts\")\n\
             \x20   0002 \"create accounts\", recorded 2026-11-02 10:00Z, its SQL ran; checksum matches this build's 0001, not its own version\n\
             \x20   0007 \"sessions\", recorded 2026-11-02 10:00Z, its SQL ran; checksum matches no file of this build, version unknown to it\n\
             \x20 tables this build's migrations create: 0 of 2 present; missing: accounts, credit_transactions\n\
             \x20 other tables in schema public: 2 (not named here)"
        );
        assert!(!diagnosis.to_string().contains("users"));
    }

    #[test]
    fn an_empty_ledger_and_a_complete_schema() {
        let expected: BTreeSet<Fact> = [table("accounts")].into();
        let mut adopted = record(1, "create accounts", ChecksumMatch::SameVersion);
        adopted.execution_time = -1;
        adopted.success = false;
        let text = Diagnosis::new("public", vec![adopted], &expected, &expected).to_string();
        assert!(
            text.contains(
                "FAILED, written without running its SQL; checksum matches this build's file"
            ),
            "{text}"
        );
        assert!(text.contains("1 of 1 present\n"), "{text}");
        let empty = Diagnosis::new("public", Vec::new(), &expected, &BTreeSet::new()).to_string();
        assert!(empty.contains("_sqlx_migrations: no records"), "{empty}");
    }
}
