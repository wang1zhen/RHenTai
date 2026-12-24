//! Chinese names for the site's tags, from the EhTagTranslation database the user downloaded.
use crate::failure::{Failure, Outcome};
use crate::i18n::tr;
use serde::Deserialize;
use std::collections::HashMap;

#[derive(Deserialize)]
struct Database {
    data: Vec<Section>,
}

#[derive(Deserialize)]
struct Section {
    namespace: String,
    data: HashMap<String, Entry>,
}

#[derive(Deserialize)]
struct Entry {
    name: String,
}

pub struct Translations {
    names: HashMap<String, HashMap<String, String>>,
    pub count: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Suggestion {
    pub namespace: String,
    pub tag: String,
    pub name: String,
}

impl Translations {
    pub fn parse(bytes: &[u8]) -> Outcome<Self> {
        let bad = || Failure::new(tr("标签翻译数据无法识别，没有保存。"));
        let database: Database = serde_json::from_slice(bytes).map_err(|_| bad())?;
        let mut names = HashMap::new();
        for section in database.data {
            // These describe namespaces and categories, not tags.
            if matches!(section.namespace.as_str(), "rows" | "reclass") {
                continue;
            }
            let tags: HashMap<_, _> = section
                .data
                .into_iter()
                .filter(|(_, entry)| !entry.name.trim().is_empty())
                .map(|(tag, entry)| (tag, entry.name.trim().to_owned()))
                .collect();
            names.insert(section.namespace, tags);
        }
        let count = names.values().map(HashMap::len).sum();
        if count == 0 {
            return Err(bad());
        }
        Ok(Self { names, count })
    }

    pub fn name(&self, namespace: &str, tag: &str) -> Option<&str> {
        let namespace = match namespace {
            "" | "misc" | "temp" => "other",
            other => other,
        };
        self.names.get(namespace)?.get(tag).map(String::as_str)
    }

    /// Tags for the last word of a search, best match first.
    pub fn suggest(&self, search: &str) -> Vec<Suggestion> {
        let word = last_word(search).to_lowercase();
        if word.contains(['"', ':', '$']) || (word.is_ascii() && word.len() < 2) || word.is_empty()
        {
            return Vec::new();
        }
        let mut found = Vec::new();
        for (namespace, tags) in &self.names {
            for (tag, name) in tags {
                let lower = name.to_lowercase();
                let rank = if lower == word || *tag == word {
                    0
                } else if lower.starts_with(&word) {
                    1
                } else if tag.starts_with(&word) {
                    2
                } else if lower.contains(&word) {
                    3
                } else {
                    continue;
                };
                found.push((rank, name.chars().count(), namespace, tag, name));
            }
        }
        found.sort_unstable();
        found
            .into_iter()
            .take(8)
            .map(|(_, _, namespace, tag, name)| Suggestion {
                namespace: namespace.clone(),
                tag: tag.clone(),
                name: name.clone(),
            })
            .collect()
    }
}

fn last_word(search: &str) -> &str {
    search.rsplit(char::is_whitespace).next().unwrap_or("")
}

/// Search text for exactly this tag.
pub fn tag_query(namespace: &str, tag: &str) -> String {
    match namespace {
        "" | "misc" | "temp" => format!("\"{tag}$\""),
        _ => format!("{namespace}:\"{tag}$\""),
    }
}

/// The search with its last word replaced by the suggested tag.
pub fn complete(search: &str, suggestion: &Suggestion) -> String {
    let kept = &search[..search.len() - last_word(search).len()];
    format!(
        "{kept}{} ",
        tag_query(&suggestion.namespace, &suggestion.tag)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const DATA: &str = r#"{"data":[
        {"namespace":"rows","data":{"female":{"name":"女性"}}},
        {"namespace":"female","data":{"big hat":{"name":"大帽子"},"hat":{"name":"帽子"},"empty":{"name":" "}}},
        {"namespace":"other","data":{"full color":{"name":"全彩"}}}]}"#;

    #[test]
    fn names_are_found_and_searches_completed() {
        let tags = Translations::parse(DATA.as_bytes()).unwrap();
        assert_eq!(tags.count, 3);
        assert_eq!(tags.name("female", "big hat"), Some("大帽子"));
        assert_eq!(tags.name("misc", "full color"), Some("全彩"));
        assert_eq!(tags.name("female", "unknown"), None);

        let found = tags.suggest("abc 帽子");
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].tag, "hat");
        assert_eq!(complete("abc 帽子", &found[0]), "abc female:\"hat$\" ");
        assert_eq!(tags.suggest("full")[0].name, "全彩");
        for nothing in ["", "f", "female:\"hat$\"", "帽子 "] {
            assert!(tags.suggest(nothing).is_empty(), "{nothing}");
        }
    }

    #[test]
    fn unusable_data_is_refused() {
        assert!(Translations::parse(b"{}").is_err());
        assert!(Translations::parse(br#"{"data":[]}"#).is_err());
    }

    #[test]
    fn tag_searches_are_exact() {
        assert_eq!(tag_query("female", "big hat"), "female:\"big hat$\"");
        assert_eq!(tag_query("misc", "full color"), "\"full color$\"");
    }
}
