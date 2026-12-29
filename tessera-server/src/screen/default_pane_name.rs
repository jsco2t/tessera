use chrono::NaiveDate;
use std::fmt::Write;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct RenderedPaneName {
    pub name: String,
    pub number: Option<u64>,
}

pub(super) fn render(
    template: &str,
    last_number: u64,
    date: NaiveDate,
) -> Result<RenderedPaneName, &'static str> {
    if template.chars().any(char::is_control) {
        return Err("remove control characters from the template");
    }

    let mut name = String::new();
    let mut number = None;
    let mut remaining = template;
    while let Some(index) = remaining.find(['{', '}']) {
        name.push_str(&remaining[..index]);
        let brace = &remaining[index..index + 1];
        let after_brace = &remaining[index + 1..];
        if let Some(rest) = after_brace.strip_prefix(brace) {
            name.push_str(brace);
            remaining = rest;
            continue;
        }
        if brace == "}" {
            return Err("escape a literal closing brace as }}");
        }
        let (field, rest) = after_brace
            .split_once('}')
            .ok_or("close the placeholder with }")?;
        if field == "date" {
            write!(name, "{}", date.format("%Y-%m-%d")).expect("writing to a String cannot fail");
        } else {
            let width = field_width(field)?;
            let next = last_number
                .checked_add(1)
                .ok_or("the pane number is exhausted")?;
            number = Some(next);
            write!(name, "{next:0width$}").expect("writing to a String cannot fail");
        }
        remaining = rest;
    }
    name.push_str(remaining);
    if name.trim().is_empty() {
        return Err("use a nonempty template");
    }
    Ok(RenderedPaneName { name, number })
}

fn field_width(field: &str) -> Result<usize, &'static str> {
    if field == "n" {
        return Ok(0);
    }
    let width = field
        .strip_prefix("n:0")
        .ok_or("use {n}, {n:02}, or {date}")?;
    if width.starts_with('0') || !width.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("use a zero-padded width from 1 to 64, such as {n:02}");
    }
    width
        .parse::<usize>()
        .ok()
        .filter(|width| (1..=64).contains(width))
        .ok_or("use a zero-padded width from 1 to 64, such as {n:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 29).unwrap()
    }

    #[test]
    fn pane_name_renders_rust_style_fields_and_literal_braces() {
        let rendered = render("{{café}}-{date}-{n:02}-{n}", 8, date()).unwrap();
        assert_eq!(rendered.name, "{café}-2026-12-29-09-9");
        assert_eq!(rendered.number, Some(9));
        assert_eq!(render("shell{n:02}", 99, date()).unwrap().name, "shell100");
        assert_eq!(
            render("{{date}}", u64::MAX, date()).unwrap(),
            RenderedPaneName {
                name: "{date}".to_owned(),
                number: None
            }
        );
    }

    #[test]
    fn pane_name_rejects_unsupported_fields_and_malformed_templates() {
        for template in [
            "",
            " ",
            "{user}",
            "{date:%F}",
            "{n:0}",
            "{n:065}",
            "{n:0+2}",
            "{n",
            "}",
            "shell\u{1b}",
        ] {
            assert!(
                render(template, 0, date()).is_err(),
                "accepted {template:?}"
            );
        }
        assert!(render("{n}", u64::MAX, date()).is_err());
    }
}
