use std::error::Error as StdError;

use plughost::{Error, Failure, FailureKind, InputError, PresetSearchError, RenderError};

fn messages(error: &dyn StdError) -> Vec<String> {
    let mut messages = vec![error.to_string()];
    let mut cause = error.source();
    while let Some(error) = cause {
        messages.push(error.to_string());
        cause = error.source();
    }
    messages
}

/// Asserts that `error` reports its context and then `cause`, which the context does not repeat.
fn reports_once(error: &dyn StdError, cause: &str) {
    let messages = messages(error);
    assert_eq!(messages.len(), 2, "{messages:?}");
    assert_eq!(messages[1], cause);
    assert!(!messages[0].contains(cause), "{messages:?}");
}

#[test]
fn error_chains_keep_context_and_report_each_cause_once() {
    for error in [
        Error::HelperStart(std::io::Error::other("fixture I/O cause")),
        Error::Cache(std::io::Error::other("fixture I/O cause")),
    ] {
        reports_once(&error, "fixture I/O cause");
        assert!(
            error
                .source()
                .unwrap()
                .downcast_ref::<std::io::Error>()
                .is_some()
        );
    }
    let error = Error::Operation {
        slot: Some(2),
        failure: Failure::new(FailureKind::Load, "fixture native cause"),
    };
    reports_once(&error, "fixture native cause");
    assert_eq!(
        error
            .source()
            .unwrap()
            .downcast_ref::<Failure>()
            .unwrap()
            .kind,
        FailureKind::Load
    );
    let error = Error::Input {
        slot: Some(3),
        error: InputError::ParameterValue,
    };
    reports_once(&error, &InputError::ParameterValue.to_string());
    reports_once(
        &Error::Render(RenderError::TailDuration),
        &RenderError::TailDuration.to_string(),
    );
}

#[test]
fn preset_search_context_names_the_path_and_keeps_the_io_cause() {
    let error = PresetSearchError::Io {
        path: "fixture-presets".into(),
        source: std::io::Error::other("fixture I/O cause"),
    };
    reports_once(&error, "fixture I/O cause");
    assert!(error.to_string().contains("fixture-presets"));
    assert!(
        error
            .source()
            .unwrap()
            .downcast_ref::<std::io::Error>()
            .is_some()
    );
}
