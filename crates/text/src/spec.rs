use std::str;

use forgecrade_domain::{
    PlanSource, TextOperation, TextSelection, WorkFile, WorkTask, format_example,
};

use crate::{Result, TextError};

pub(crate) const MAX_FILE_BYTES: usize = 8192;
const STANDARD_MODULE: &str = "export function format(value) { return value }\n";
const STANDARD_SUITE: &str = "// Add regression tests here.\n";

pub(crate) fn names(selection: &TextSelection) -> Result<[&'static str; 2]> {
    match selection.files.as_slice() {
        [WorkFile::Index, WorkFile::IndexTest] => Ok(["index.mjs", "index.test.mjs"]),
        [WorkFile::Label, WorkFile::LabelTest] => Ok(["label.mjs", "label.test.mjs"]),
        _ => Err(TextError::Source),
    }
}

pub(crate) const fn output(task: WorkTask, names: [&str; 2]) -> Option<&str> {
    match task {
        WorkTask::Trim | WorkTask::Spaces | WorkTask::Upper | WorkTask::Lower => Some(names[0]),
        WorkTask::Examples => Some(names[1]),
        WorkTask::Qa | WorkTask::Review => None,
    }
}

pub(crate) fn checked_text(bytes: &[u8]) -> Result<&str> {
    if bytes.is_empty() || bytes.len() > MAX_FILE_BYTES || bytes.contains(&0) {
        return Err(TextError::Source);
    }
    str::from_utf8(bytes).map_err(|_| TextError::Source)
}

/// JS treats BOM as whitespace but does not recognize all Unicode whitespace.
fn whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{9}'..='\u{d}' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}'
            | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}'
    )
}

fn identifier(value: &str) -> Option<(&str, &str)> {
    let count = value.bytes().take_while(u8::is_ascii_alphabetic).count();
    (1..=16).contains(&count).then(|| value.split_at(count))
}

fn function_identity(value: &str) -> Option<()> {
    let argument = value.strip_prefix("export function format(")?;
    let (name, body) = identifier(argument)?;
    let body = body
        .strip_prefix(')')?
        .trim_start_matches(whitespace)
        .strip_prefix('{')?
        .trim_start_matches(whitespace)
        .strip_prefix("return ")?
        .strip_prefix(name)?;
    let body = body
        .strip_prefix(';')
        .unwrap_or(body)
        .trim_start_matches(whitespace);
    let tail = body.strip_prefix('}')?;
    matches!(tail, "" | ";").then_some(())
}

fn arrow_identity(value: &str) -> Option<()> {
    let argument = value
        .strip_prefix("export const format")?
        .trim_start_matches(whitespace)
        .strip_prefix('=')?
        .trim_start_matches(whitespace);
    let (name, expression) = identifier(argument)?;
    let tail = expression
        .trim_start_matches(whitespace)
        .strip_prefix("=>")?
        .trim_start_matches(whitespace)
        .strip_prefix(name)?;
    matches!(tail, "" | ";").then_some(())
}

pub(crate) fn source_kind(names: [&str; 2], module: &[u8], suite: &[u8]) -> Result<PlanSource> {
    let (module, suite) = (checked_text(module)?, checked_text(suite)?);
    let source = module.trim_matches(whitespace);
    let placeholder = suite.trim_matches(whitespace).strip_prefix("//");
    if (function_identity(source).is_none() && arrow_identity(source).is_none())
        || !placeholder.is_some_and(|text| {
            (1..=160).contains(&text.len())
                && text
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b" ._-".contains(&c))
        })
    {
        return Err(TextError::Source);
    }

    if names == ["index.mjs", "index.test.mjs"]
        && module == STANDARD_MODULE
        && suite == STANDARD_SUITE
    {
        Ok(PlanSource::Standard)
    } else {
        Ok(PlanSource::Local)
    }
}

/// Generate only closed-vocabulary operations. The output is a target project artifact.
pub(crate) fn implementation(
    selection: &TextSelection,
    task: WorkTask,
    number: u8,
) -> Result<String> {
    let mut source = String::from("export function format(value) { return value");
    for &op in &selection.operations {
        source.push_str(match op {
            TextOperation::Spaces if number == 1 => ".trim()",
            TextOperation::Spaces => r".trim().replace(/\s+/g, ' ')",
            TextOperation::Trim => ".trim()",
            TextOperation::Upper => ".toUpperCase()",
            TextOperation::Lower => ".toLowerCase()",
        });
        if WorkTask::from(op) == task {
            source.push_str(" }\n");
            return Ok(source);
        }
    }
    Err(TextError::State)
}

pub(crate) fn example_suite(selection: &TextSelection) -> Result<String> {
    use std::fmt::Write as _;

    let [module, _] = names(selection)?;
    let mut suite = format!(
        "import test from 'node:test'\nimport assert from 'node:assert/strict'\nimport {{format}} from './{module}'\n"
    );
    let examples = [
        (selection.input.as_str(), selection.expected.clone()),
        (
            "  Alba  ",
            format_example(&selection.operations, "  Alba  "),
        ),
        ("", format_example(&selection.operations, "")),
    ];
    for (index, (input, expected)) in examples.into_iter().enumerate() {
        let input = serde_json::to_string(input)?;
        let expected = serde_json::to_string(&expected)?;
        writeln!(
            suite,
            "test('case {index}',()=>assert.equal(format({input}),{expected}))"
        )
        .map_err(|_| TextError::State)?;
    }
    Ok(suite)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognized_sources_are_inert_and_keep_original_classification() {
        assert_eq!(
            source_kind(
                ["index.mjs", "index.test.mjs"],
                STANDARD_MODULE.as_bytes(),
                STANDARD_SUITE.as_bytes()
            )
            .ok(),
            Some(PlanSource::Standard)
        );
        assert_eq!(
            source_kind(
                ["label.mjs", "label.test.mjs"],
                b"export const format = ab => ab;",
                b"// tests go here\n"
            )
            .ok(),
            Some(PlanSource::Local)
        );
        for altered in [
            "export function format(value) { return value.toString() }",
            "export function format(value) { return nope }",
            "export function format(value) { return value }\nconsole.log(value)",
            "export const format = alpha => alphaX",
            "export function format(value) { return value;\u{85}}",
        ] {
            assert!(
                source_kind(
                    ["index.mjs", "index.test.mjs"],
                    altered.as_bytes(),
                    STANDARD_SUITE.as_bytes()
                )
                .is_err()
            );
        }
        assert!(
            source_kind(
                ["index.mjs", "index.test.mjs"],
                STANDARD_MODULE.as_bytes(),
                b"// pass\nfalse;"
            )
            .is_err()
        );
    }

    #[test]
    fn deterministic_peer_replays_whitespace_regression_and_correction() -> Result<()> {
        let selection = TextSelection {
            operations: vec![TextOperation::Spaces, TextOperation::Upper],
            files: vec![WorkFile::Index, WorkFile::IndexTest],
            input: " a  b ".to_owned(),
            expected: "A B".to_owned(),
        };
        assert_eq!(
            implementation(&selection, WorkTask::Spaces, 1)?,
            "export function format(value) { return value.trim() }\n"
        );
        assert_eq!(
            implementation(&selection, WorkTask::Upper, 1)?,
            "export function format(value) { return value.trim().toUpperCase() }\n"
        );
        assert_eq!(
            implementation(&selection, WorkTask::Upper, 2)?,
            "export function format(value) { return value.trim().replace(/\\s+/g, ' ').toUpperCase() }\n"
        );
        let suite = example_suite(&selection)?;
        assert!(suite.contains(r#"assert.equal(format(" a  b "),"A B")"#));
        assert!(suite.contains(r#"assert.equal(format("  Alba  "),"ALBA")"#));
        assert!(suite.contains(r#"assert.equal(format(""),"")"#));
        Ok(())
    }
}
