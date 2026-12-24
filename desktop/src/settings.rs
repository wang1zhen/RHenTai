use crate::i18n::Language;
use rhentai_core::site::{Proxy, SiteKind};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fit {
    #[default]
    Height,
    Width,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub appearance: Appearance,
    pub site: SiteKind,
    /// All pages in one scrolling column; takes precedence over `double_page`.
    pub continuous: bool,
    pub double_page: bool,
    /// In double-page mode, show the cover by itself so later spreads match the printed book.
    pub cover_alone: bool,
    pub right_to_left: bool,
    pub fit: Fit,
    pub proxy: Proxy,
    pub language: Language,
    pub record_history: bool,
    pub translate_tags: bool,
    /// Asks GitHub for a newer version at every start.
    pub check_updates: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            appearance: Appearance::System,
            site: SiteKind::Eh,
            continuous: false,
            double_page: false,
            cover_alone: true,
            right_to_left: false,
            fit: Fit::Height,
            proxy: Proxy::System,
            language: Language::System,
            record_history: true,
            translate_tags: true,
            check_updates: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_and_unknown_fields_keep_the_rest_usable() {
        let settings: Settings =
            serde_json::from_str(r#"{"double_page":true,"from_the_future":1}"#).unwrap();
        assert!(settings.double_page && settings.cover_alone);
        let text = serde_json::to_string(&settings).unwrap();
        assert_eq!(serde_json::from_str::<Settings>(&text).unwrap(), settings);
    }
}
