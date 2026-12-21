//! The check report, as a table for people and as JSON for tools.

use std::io::{self, Write};

use serde::Serialize;

use crate::json::{Class, Output};

/// The JSON report's schema. Within one schema the report only gains fields and statuses, which
/// tools that do not know them ignore. Removing or renaming a field, or changing a field's type or
/// what a value means, takes a new schema, in a release of plughost-cli that Semantic Versioning
/// counts as breaking. Item names are values: a release that adds, removes or renames one says so
/// in the changelog.
pub(crate) const SCHEMA: u32 = 2;

/// The report's frame: [`SCHEMA`], and stable, keeping to it.
pub(crate) const OUTPUT: Output = Output {
    schema: SCHEMA,
    stable: true,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub(crate) enum Status {
    /// Behaved as the item checks.
    Passed,
    /// Past a limit some correct plugins pass too; it fails the check only with `--strict`.
    Warning,
    /// Did not behave as the item checks: it fails the check.
    Failed,
    /// Not checked, as for a plugin without the behavior.
    Skipped,
}

impl Status {
    fn label(self) -> &'static str {
        match self {
            Status::Passed => "passed",
            Status::Warning => "warning",
            Status::Failed => "FAILED",
            Status::Skipped => "skipped",
        }
    }
}

/// One checked behavior: what it is, how it went, and what it saw.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(crate) struct Item {
    /// The item's name, as the check's table of items names it. Names are values: a release
    /// that adds, removes or renames one says so in the changelog.
    pub name: &'static str,
    /// The rate it processed at, in Hz, on `process` items.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(transform = crate::schema::never_null))]
    pub sample_rate: Option<f64>,
    pub status: Status,
    /// What the item saw, as a text for people that any release may word differently.
    pub detail: String,
}

#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
/// A class checked, with its items.
pub(crate) struct ClassReport {
    #[serde(flatten)]
    pub class: Class,
    /// The items checked, in the order they ran.
    pub items: Vec<Item>,
}

#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(crate) struct Report {
    pub schema: u32,
    pub stable: bool,
    /// The target as given.
    pub target: String,
    /// The item for finding the target's classes, named `scan`.
    pub scan: Item,
    /// One for each class checked; empty when the scan failed.
    pub classes: Vec<ClassReport>,
    /// Whether no item failed (or, with `--strict`, warned), as exit code 0 says.
    pub passed: bool,
}

impl Report {
    /// A report that passes when no item failed, and with `strict` when no item warned either.
    pub(crate) fn new(
        target: String,
        scan: Item,
        classes: Vec<ClassReport>,
        strict: bool,
    ) -> Report {
        let fails = |item: &Item| {
            item.status == Status::Failed || (strict && item.status == Status::Warning)
        };
        let passed = !fails(&scan) && !classes.iter().flat_map(|class| &class.items).any(fails);
        Report {
            schema: OUTPUT.schema,
            stable: OUTPUT.stable,
            target,
            scan,
            classes,
            passed,
        }
    }
}

pub(crate) fn write_json(report: &Report, out: &mut dyn Write) -> io::Result<()> {
    serde_json::to_writer_pretty(&mut *out, report)?;
    writeln!(out)
}

fn write_item(item: &Item, out: &mut dyn Write) -> io::Result<()> {
    let name = match item.sample_rate {
        Some(rate) => format!("{} {rate} Hz", item.name),
        None => item.name.to_owned(),
    };
    writeln!(
        out,
        "  {name:<20} {:<8} {}",
        item.status.label(),
        item.detail
    )
}

pub(crate) fn write_table(report: &Report, out: &mut dyn Write) -> io::Result<()> {
    writeln!(out, "{}", report.target)?;
    write_item(&report.scan, out)?;
    for ClassReport { class, items } in &report.classes {
        writeln!(
            out,
            "{} | {} | {} {} | {} | {}",
            class.name, class.vendor, class.format, class.version, class.kind, class.id
        )?;
        for item in items {
            write_item(item, out)?;
        }
    }
    writeln!(
        out,
        "result: {}",
        if report.passed { "passed" } else { "FAILED" }
    )
}
