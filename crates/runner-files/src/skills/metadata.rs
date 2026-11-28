//! Read skill front matter and selected descriptive fields.

use serde::Serialize;
use serde_yaml_ng::{Mapping, Value};

pub(super) struct FrontMatter<'a> {
    pub(super) fields: Mapping,
    pub(super) body: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "kebab-case")]
pub(super) struct Description {
    pub(super) name: String,
    pub(super) description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) disable_model_invocation: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) user_invocable: Option<bool>,
}

impl<'a> FrontMatter<'a> {
    pub(super) fn parse(source: &'a str) -> Self {
        let source = source.trim_start_matches('\u{feff}');
        let mut lines = source.split_inclusive('\n');
        if let Some(first) = lines.next().filter(|line| line.trim_end() == "---") {
            let mut end = first.len();
            for line in lines {
                if matches!(line.trim_end(), "---" | "...") {
                    let fields =
                        serde_yaml_ng::from_str(&source[first.len()..end]).unwrap_or_default();
                    return Self {
                        fields,
                        body: &source[end + line.len()..],
                    };
                }
                end += line.len();
            }
        }
        Self {
            fields: Mapping::new(),
            body: source,
        }
    }

    pub(super) fn describe(&self, folder: &str, fallback_line: bool) -> Description {
        let name = scalar(&self.fields, "name").unwrap_or(folder).to_owned();
        let description = scalar(&self.fields, "description")
            .unwrap_or_else(|| {
                if fallback_line {
                    self.body
                        .lines()
                        .map(str::trim)
                        .find(|line| !line.is_empty())
                        .map_or("", heading)
                } else {
                    ""
                }
            })
            .to_owned();
        Description {
            name,
            description,
            disable_model_invocation: self.fields.get("disable-model-invocation").map(is_true),
            user_invocable: self.fields.get("user-invocable").map(is_true),
        }
    }
}

fn heading(line: &str) -> &str {
    let text = line.trim_start_matches('#');
    if text.len() < line.len() && text.starts_with(char::is_whitespace) {
        text.trim_start()
    } else {
        line
    }
}

fn scalar<'a>(fields: &'a Mapping, key: &str) -> Option<&'a str> {
    let text = fields.get(key)?.as_str()?.trim();
    (!text.is_empty()).then_some(text)
}

fn is_true(value: &Value) -> bool {
    value == &Value::Bool(true)
        || value.as_u64() == Some(1)
        || value.as_str().is_some_and(|text| {
            ["true", "yes", "on", "1"]
                .iter()
                .any(|yes| yes.eq_ignore_ascii_case(text.trim()))
        })
}
