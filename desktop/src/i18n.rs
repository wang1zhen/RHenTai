//! Interface languages. The Chinese text in the source is the key; `english.rs` translates it.
use crate::english::TABLE;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt::Display;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    #[default]
    System,
    Chinese,
    English,
}

static ENGLISH: AtomicBool = AtomicBool::new(false);
static TRANSLATED: LazyLock<HashMap<&str, &str>> =
    LazyLock::new(|| TABLE.iter().copied().collect());

pub fn select(language: Language) {
    let english = match language {
        Language::English => true,
        Language::Chinese => false,
        Language::System => {
            !sys_locale::get_locale().is_some_and(|locale| locale.to_lowercase().starts_with("zh"))
        }
    };
    ENGLISH.store(english, Ordering::Relaxed);
}

pub fn is_english() -> bool {
    ENGLISH.load(Ordering::Relaxed)
}

pub fn tr(text: &'static str) -> &'static str {
    if is_english() {
        TRANSLATED.get(text).copied().unwrap_or(text)
    } else {
        text
    }
}

/// Fills the `{}` of a translated template in order.
pub fn fill(template: &str, values: &[&dyn Display]) -> String {
    let mut parts = template.split("{}");
    let mut out = parts.next().unwrap_or_default().to_owned();
    for (index, part) in parts.enumerate() {
        if let Some(value) = values.get(index) {
            out.push_str(&value.to_string());
        }
        out.push_str(part);
    }
    out
}

/// `format!` for translated text; only plain `{}` is supported.
macro_rules! trf {
    ($template:literal $(, $value:expr)* $(,)?) => {
        $crate::i18n::fill($crate::i18n::tr($template), &[$(&$value),*])
    };
}
pub(crate) use trf;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::path::Path;

    fn chinese(text: &str) -> bool {
        text.chars().any(|c| {
            ('\u{3000}'..='\u{9fff}').contains(&c) || ('\u{ff00}'..='\u{ffef}').contains(&c)
        })
    }

    /// String literals containing Chinese and whether they are passed to `tr` or `trf!`.
    fn literals(source: &str) -> Vec<(String, bool)> {
        let code = source.split("#[cfg(test)]\nmod tests").next().unwrap();
        let mut found = Vec::new();
        for line in code.lines() {
            let line = line.trim_start();
            if line.starts_with("//") {
                continue;
            }
            let mut rest = line;
            let mut before = String::new();
            while let Some(start) = rest.find('"') {
                before.push_str(&rest[..start]);
                let body = &rest[start + 1..];
                let mut end = None;
                let mut escaped = false;
                for (index, c) in body.char_indices() {
                    match c {
                        _ if escaped => escaped = false,
                        '\\' => escaped = true,
                        '"' => {
                            end = Some(index);
                            break;
                        }
                        _ => {}
                    }
                }
                let Some(end) = end else { break };
                let text = body[..end].replace("\\\"", "\"").replace("\\n", "\n");
                if chinese(&text) {
                    found.push((
                        text,
                        ["tr(", "trf!("]
                            .iter()
                            .any(|call| before.trim_end().ends_with(call)),
                    ));
                }
                before.push('"');
                rest = &body[end + 1..];
            }
        }
        found
    }

    #[test]
    fn every_text_in_the_interface_has_an_english_translation() {
        let known: HashMap<_, _> = TABLE.iter().copied().collect();
        assert_eq!(known.len(), TABLE.len(), "a text is translated twice");
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut used = HashSet::new();
        let mut problems = Vec::new();
        for directory in [source.clone(), source.join("ui")] {
            for entry in std::fs::read_dir(directory).unwrap().flatten() {
                let path = entry.path();
                let name = path.file_name().unwrap().to_str().unwrap().to_owned();
                if !name.ends_with(".rs") || name == "english.rs" || name == "i18n.rs" {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                // `tr(` and its text may be on separate lines.
                let mut joined = String::new();
                for line in text.lines() {
                    joined.push_str(line);
                    if !joined.ends_with('(') {
                        joined.push('\n');
                    }
                }
                for (text, wrapped) in literals(&joined) {
                    if !wrapped {
                        problems.push(format!("{name}: not translatable: {text}"));
                    }
                    match known.get(text.as_str()) {
                        None => problems.push(format!("{name}: no translation: {text}")),
                        Some(english) => {
                            if english.matches("{}").count() != text.matches("{}").count() {
                                problems.push(format!("{name}: different values: {text}"));
                            }
                        }
                    }
                    used.insert(text);
                }
            }
        }
        for text in known.keys().filter(|text| !used.contains(**text)) {
            problems.push(format!("english.rs: unused: {text}"));
        }
        assert!(problems.is_empty(), "\n{}", problems.join("\n"));
        assert!(TABLE.iter().all(|(_, english)| !chinese(english)));
    }

    #[test]
    fn values_fill_a_template_in_order() {
        assert_eq!(fill("{} of {}", &[&1, &"x"]), "1 of x");
        assert_eq!(fill("plain", &[]), "plain");
    }
}
