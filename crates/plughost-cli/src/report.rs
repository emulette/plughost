//! The check report, as a table for people and as JSON for tools.

use std::io::{self, Write};

use serde::Serialize;

/// The JSON report's schema. Version 2 is not stable yet: fields may still change.
pub const SCHEMA: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Passed,
    /// Past a limit some correct plugins pass too; it does not fail the check.
    Warning,
    Failed,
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
pub struct Item {
    pub name: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample_rate: Option<f64>,
    pub status: Status,
    pub detail: String,
}

#[derive(Debug, Serialize)]
pub struct ClassReport {
    pub id: String,
    pub format: &'static str,
    pub name: String,
    pub vendor: String,
    pub version: String,
    pub kind: &'static str,
    pub items: Vec<Item>,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub schema: u32,
    pub stable: bool,
    pub target: String,
    pub scan: Item,
    pub classes: Vec<ClassReport>,
    pub passed: bool,
}

impl Report {
    pub fn new(target: String, scan: Item, classes: Vec<ClassReport>) -> Report {
        let passed = scan.status != Status::Failed
            && classes
                .iter()
                .flat_map(|class| &class.items)
                .all(|item| item.status != Status::Failed);
        Report {
            schema: SCHEMA,
            stable: false,
            target,
            scan,
            classes,
            passed,
        }
    }
}

pub fn write_json(report: &Report, out: &mut dyn Write) -> io::Result<()> {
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

pub fn write_table(report: &Report, out: &mut dyn Write) -> io::Result<()> {
    writeln!(out, "{}", report.target)?;
    write_item(&report.scan, out)?;
    for class in &report.classes {
        writeln!(
            out,
            "{} | {} | {} {} | {} | {}",
            class.name, class.vendor, class.format, class.version, class.kind, class.id
        )?;
        for item in &class.items {
            write_item(item, out)?;
        }
    }
    writeln!(
        out,
        "result: {}",
        if report.passed { "passed" } else { "FAILED" }
    )
}
