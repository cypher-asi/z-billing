//! Decide, migration by migration, what the upgrade does. Pure: no database.
//!
//! The reference holds the schema after each migration (`reference[0]` is the
//! empty schema, `reference[k]` the schema after the first `k`). The live
//! schema is what the database has now. A migration's fingerprint is what it
//! adds or changes: `reference[k]` minus `reference[k - 1]`.

use std::collections::BTreeSet;

use super::catalog::Fact;

/// What `_sqlx_migrations` says about one migration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Record {
    /// Recorded as applied with the checksum of the file on main.
    Matching,
    /// Recorded as applied with another checksum: an earlier version of the file.
    Stale,
}

/// What the upgrade does with one migration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Recorded and present: nothing to do.
    Keep,
    /// Present but not recorded: write the record, do not run the SQL.
    Adopt,
    /// Present, recorded with an earlier checksum: update the record.
    Rerecord,
    /// Absent: run the SQL and write the record.
    Apply,
    /// Partly present, and the rest is columns or indexes on existing tables:
    /// add those, then record.
    Repair {
        /// The facts to add.
        missing: Vec<Fact>,
    },
}

/// Why the upgrade stops instead of guessing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// Recorded, but none of its schema is present.
    RecordedButAbsent {
        /// What the migration should have created.
        missing: Vec<Fact>,
    },
    /// Recorded with an earlier checksum and its schema cannot confirm it.
    StaleUnconfirmed,
    /// Some of its schema is present and the rest cannot be added safely.
    Partial {
        /// Present facts of the migration.
        present: Vec<Fact>,
        /// Missing facts of the migration.
        missing: Vec<Fact>,
    },
}

/// Everything known about one migration when deciding.
#[derive(Debug, Clone, Copy)]
pub struct Step<'a> {
    /// Position of the migration, from 1.
    pub position: usize,
    /// How many migrations the live schema is known to contain (see [`level`]).
    pub level: usize,
    /// Its record, if any.
    pub record: Option<Record>,
    /// What it adds or changes.
    pub fingerprint: &'a BTreeSet<Fact>,
    /// The live schema.
    pub live: &'a BTreeSet<Fact>,
    /// Whether its SQL only defines schema (no INSERT, UPDATE, DELETE, ...).
    pub ddl_only: bool,
}

/// What migration `position` adds or changes.
#[must_use]
pub fn fingerprint(reference: &[BTreeSet<Fact>], position: usize) -> BTreeSet<Fact> {
    match (
        reference.get(position),
        position.checked_sub(1).and_then(|p| reference.get(p)),
    ) {
        (Some(after), Some(before)) => after.difference(before).cloned().collect(),
        _ => BTreeSet::new(),
    }
}

/// The most migrations whose combined schema the live schema contains.
///
/// Checked against the whole schema after `k` migrations, not migration by
/// migration, so a fact a later migration changed (a column that lost its
/// NOT NULL) does not count against the earlier one. Trailing migrations that
/// change no schema are not counted: the schema cannot show they ran.
#[must_use]
pub fn level(reference: &[BTreeSet<Fact>], live: &BTreeSet<Fact>) -> usize {
    let mut level = (0..reference.len())
        .rev()
        .find(|&k| reference[k].is_subset(live))
        .unwrap_or(0);
    while level > 0 && fingerprint(reference, level).is_empty() {
        level -= 1;
    }
    level
}

/// Decide what to do with one migration.
///
/// # Errors
///
/// Returns a [`Refusal`] when the database's state cannot be explained safely.
pub fn decide(step: Step<'_>) -> Result<Decision, Refusal> {
    if step.position <= step.level {
        return Ok(present(step.record));
    }
    if step.fingerprint.is_empty() {
        // Changes data only: the record is the only evidence.
        return match step.record {
            Some(Record::Matching) => Ok(Decision::Keep),
            Some(Record::Stale) => Err(Refusal::StaleUnconfirmed),
            None => Ok(Decision::Apply),
        };
    }
    let (present_facts, missing): (Vec<Fact>, Vec<Fact>) = step
        .fingerprint
        .iter()
        .cloned()
        .partition(|fact| step.live.contains(fact));
    if missing.is_empty() {
        return Ok(present(step.record));
    }
    if present_facts.is_empty() {
        return match step.record {
            None => Ok(Decision::Apply),
            Some(Record::Matching) => Err(Refusal::RecordedButAbsent { missing }),
            Some(Record::Stale) => Err(Refusal::StaleUnconfirmed),
        };
    }
    if step.ddl_only && missing.iter().all(|fact| can_add(fact, step.live)) {
        return Ok(Decision::Repair { missing });
    }
    Err(Refusal::Partial {
        present: present_facts,
        missing,
    })
}

fn present(record: Option<Record>) -> Decision {
    match record {
        Some(Record::Matching) => Decision::Keep,
        Some(Record::Stale) => Decision::Rerecord,
        None => Decision::Adopt,
    }
}

/// Whether a missing fact can be added on its own without touching existing
/// data: a plain column or a standalone index, on a table that exists, whose
/// name is free.
fn can_add(fact: &Fact, live: &BTreeSet<Fact>) -> bool {
    let table_exists = |table: &str| {
        live.contains(&Fact::Table {
            table: table.to_owned(),
        })
    };
    match fact {
        Fact::Column {
            table,
            column,
            identity,
            ..
        } => {
            identity.is_empty()
                && table_exists(table)
                && !live.iter().any(|other| {
                    matches!(other, Fact::Column { table: t, column: c, .. } if t == table && c == column)
                })
        }
        Fact::Index { table, name, .. } => {
            table_exists(table)
                && !live.iter().any(|other| {
                    matches!(other, Fact::Index { name: n, .. } if n == name)
                })
        }
        _ => false,
    }
}

/// Whether migration SQL only defines schema. Comments are ignored; any data
/// statement keyword, even inside a trigger definition, counts against it.
#[must_use]
pub fn is_ddl_only(sql: &str) -> bool {
    const DATA_KEYWORDS: [&str; 6] = ["insert", "update", "delete", "copy", "truncate", "merge"];
    let code: String = sql
        .lines()
        .map(|line| line.split("--").next().unwrap_or_default())
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    !code
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|word| DATA_KEYWORDS.contains(&word))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(name: &str) -> Fact {
        Fact::Table { table: name.into() }
    }

    fn column(table: &str, name: &str, not_null: bool) -> Fact {
        Fact::Column {
            table: table.into(),
            column: name.into(),
            data_type: "text".into(),
            not_null,
            default: None,
            identity: String::new(),
        }
    }

    fn index(table: &str, name: &str) -> Fact {
        Fact::Index {
            table: table.into(),
            name: name.into(),
            definition: format!("CREATE INDEX {name} ON {table} USING btree (a)"),
        }
    }

    fn set(facts: &[Fact]) -> BTreeSet<Fact> {
        facts.iter().cloned().collect()
    }

    /// 1: table a with a NOT NULL column x. 2: table b. 3: x loses NOT NULL.
    /// 4: data only. 5: column `a.y` and index `a_y`.
    fn reference() -> Vec<BTreeSet<Fact>> {
        let one = set(&[table("a"), column("a", "x", true)]);
        let two = set(&[table("a"), column("a", "x", true), table("b")]);
        let three = set(&[table("a"), column("a", "x", false), table("b")]);
        let four = three.clone();
        let mut five = four.clone();
        five.extend([column("a", "y", false), index("a", "a_y")]);
        vec![BTreeSet::new(), one, two, three, four, five]
    }

    #[test]
    fn level_counts_the_longest_contained_prefix() {
        let reference = reference();
        let cases = [
            (BTreeSet::new(), 0),
            (reference[1].clone(), 1),
            (reference[2].clone(), 2),
            // After 3, the NOT NULL fact of 1 is gone, yet the level is 3.
            (reference[3].clone(), 3),
            // 4 changes no schema, so the schema cannot show it ran.
            (reference[4].clone(), 3),
            (reference[5].clone(), 5),
            // Extra live facts do not matter.
            (set(&[table("a"), column("a", "x", true), table("z")]), 1),
        ];
        for (live, expected) in cases {
            assert_eq!(level(&reference, &live), expected, "live: {live:?}");
        }
    }

    fn decide_at(
        position: usize,
        record: Option<Record>,
        live: &BTreeSet<Fact>,
    ) -> Result<Decision, Refusal> {
        let reference = reference();
        let print = fingerprint(&reference, position);
        decide(Step {
            position,
            level: level(&reference, live),
            record,
            fingerprint: &print,
            live,
            ddl_only: true,
        })
    }

    #[test]
    fn decisions_follow_records_and_schema() {
        let reference = reference();
        let at_three = reference[3].clone();
        let mut half_of_five = at_three.clone();
        half_of_five.insert(column("a", "y", false));
        let cases = [
            (1, Some(Record::Matching), &at_three, Ok(Decision::Keep)),
            (1, None, &at_three, Ok(Decision::Adopt)),
            (2, Some(Record::Stale), &at_three, Ok(Decision::Rerecord)),
            (4, None, &at_three, Ok(Decision::Apply)),
            (4, Some(Record::Matching), &at_three, Ok(Decision::Keep)),
            (
                4,
                Some(Record::Stale),
                &at_three,
                Err(Refusal::StaleUnconfirmed),
            ),
            (5, None, &at_three, Ok(Decision::Apply)),
            (
                5,
                Some(Record::Matching),
                &at_three,
                Err(Refusal::RecordedButAbsent {
                    missing: vec![column("a", "y", false), index("a", "a_y")],
                }),
            ),
            (
                5,
                None,
                &half_of_five,
                Ok(Decision::Repair {
                    missing: vec![index("a", "a_y")],
                }),
            ),
        ];
        for (position, record, live, expected) in cases {
            assert_eq!(
                decide_at(position, record, live),
                expected,
                "migration {position}"
            );
        }
    }

    #[test]
    fn a_partial_migration_is_refused_unless_only_columns_or_indexes_are_missing() {
        // 2 adds table b; with b absent and nothing else of 2 present it is
        // simply applied, but a missing table next to present facts is refused.
        let reference = reference();
        let print = set(&[table("b"), column("b", "k", true)]);
        let live = set(&[table("a"), column("a", "x", true), column("b", "k", true)]);
        let decision = decide(Step {
            position: 2,
            level: level(&reference, &live),
            record: None,
            fingerprint: &print,
            live: &live,
            ddl_only: true,
        });
        assert_eq!(
            decision,
            Err(Refusal::Partial {
                present: vec![column("b", "k", true)],
                missing: vec![table("b")],
            })
        );
    }

    #[test]
    fn a_column_that_exists_with_another_definition_is_not_repaired() {
        let print = set(&[index("a", "a_y"), column("a", "y", true)]);
        let live = set(&[table("a"), index("a", "a_y"), column("a", "y", false)]);
        let decision = decide(Step {
            position: 5,
            level: 0,
            record: None,
            fingerprint: &print,
            live: &live,
            ddl_only: true,
        });
        assert!(
            matches!(decision, Err(Refusal::Partial { .. })),
            "{decision:?}"
        );
    }

    #[test]
    fn data_statements_block_repair() {
        let print = set(&[index("a", "a_y"), column("a", "y", false)]);
        let live = set(&[table("a"), index("a", "a_y")]);
        let step = Step {
            position: 5,
            level: 0,
            record: None,
            fingerprint: &print,
            live: &live,
            ddl_only: false,
        };
        assert!(matches!(decide(step), Err(Refusal::Partial { .. })));
    }

    #[test]
    fn recognizes_data_statements() {
        let cases = [
            ("ALTER TABLE accounts ADD COLUMN referred_by TEXT;", true),
            ("-- update the comment only\nCREATE TABLE t (a int);", true),
            ("CREATE TABLE updates_log (a int);", true),
            ("UPDATE t SET a = 1;", false),
            ("INSERT INTO t VALUES (1) ON CONFLICT DO NOTHING;", false),
            (
                "CREATE TRIGGER x BEFORE UPDATE ON t FOR EACH ROW EXECUTE FUNCTION f();",
                false,
            ),
        ];
        for (sql, expected) in cases {
            assert_eq!(is_ddl_only(sql), expected, "{sql}");
        }
    }
}
