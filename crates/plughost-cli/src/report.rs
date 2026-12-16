//! The check report, as a table for people and as JSON for tools.

use std::io::{self, Write};

use serde::Serialize;

use crate::json::{Class, Output};

/// The JSON report's schema. Within one schema the report only gains fields and statuses, which
/// tools that do not know them ignore. Removing or renaming a field, or changing a field's type or
/// what a value means, takes a new schema, in a release of plughost-cli that Semantic Versioning
/// counts as breaking. Item names are values: a release that adds, removes or renames one says so
/// in the changelog.
pub const SCHEMA: u32 = 2;

/// The report's frame: [`SCHEMA`], and stable, keeping to it.
pub const OUTPUT: Output = Output {
    schema: SCHEMA,
    stable: true,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Passed,
    /// Past a limit some correct plugins pass too; it fails the check only with `--strict`.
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
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Item {
    pub name: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(transform = crate::schema::never_null))]
    pub sample_rate: Option<f64>,
    pub status: Status,
    pub detail: String,
}

#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
/// A class checked, with its items.
pub struct ClassReport {
    #[serde(flatten)]
    pub class: Class,
    pub items: Vec<Item>,
}

#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Report {
    pub schema: u32,
    pub stable: bool,
    pub target: String,
    pub scan: Item,
    pub classes: Vec<ClassReport>,
    pub passed: bool,
}

impl Report {
    /// A report that passes when no item failed, and with `strict` when no item warned either.
    pub fn new(target: String, scan: Item, classes: Vec<ClassReport>, strict: bool) -> Report {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &'static str, sample_rate: Option<f64>, status: Status) -> Item {
        Item {
            name,
            sample_rate,
            status,
            detail: format!("{name} detail"),
        }
    }

    #[test]
    fn the_json_report_keeps_the_shape_of_its_schema() {
        let class = ClassReport {
            class: Class {
                id: "class".to_owned(),
                format: "clap",
                name: "Name".to_owned(),
                vendor: "Vendor".to_owned(),
                version: "1.0".to_owned(),
                kind: "effect",
                replaces: Vec::new(),
            },
            items: vec![
                item("process", Some(48_000.0), Status::Passed),
                item("editor", None, Status::Skipped),
                item("output", None, Status::Warning),
                item("reset", None, Status::Failed),
            ],
        };
        let report = Report::new(
            "plugin.clap".to_owned(),
            item("scan", None, Status::Passed),
            vec![class],
            false,
        );
        let mut written = Vec::new();
        write_json(&report, &mut written).unwrap();
        let written: serde_json::Value = serde_json::from_slice(&written).unwrap();
        assert_eq!(
            written,
            serde_json::json!({
                "schema": 2,
                "stable": true,
                "target": "plugin.clap",
                "scan": {"name": "scan", "status": "passed", "detail": "scan detail"},
                "classes": [{
                    "id": "class",
                    "format": "clap",
                    "name": "Name",
                    "vendor": "Vendor",
                    "version": "1.0",
                    "kind": "effect",
                    "replaces": [],
                    "items": [
                        {
                            "name": "process",
                            "sample_rate": 48000.0,
                            "status": "passed",
                            "detail": "process detail",
                        },
                        {"name": "editor", "status": "skipped", "detail": "editor detail"},
                        {"name": "output", "status": "warning", "detail": "output detail"},
                        {"name": "reset", "status": "failed", "detail": "reset detail"},
                    ],
                }],
                "passed": false,
            })
        );
    }
}
