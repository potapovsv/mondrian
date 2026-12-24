use crate::WorkbenchLanguage;
use crate::config::unescape_java_property;
use std::sync::atomic::{AtomicU8, Ordering};

const TEXT_RESOURCES: &str =
    include_str!("../../../workbench/src/main/resources/mondrian/gui/resources/text.properties");
const TEXT_RESOURCES_JA: &str =
    include_str!("../../../workbench/src/main/resources/mondrian/gui/resources/text_ja.properties");
static LANGUAGE: AtomicU8 = AtomicU8::new(0);

pub fn set_language(language: WorkbenchLanguage) {
    LANGUAGE.store(
        match language {
            WorkbenchLanguage::English => 0,
            WorkbenchLanguage::Japanese => 1,
        },
        Ordering::Relaxed,
    );
}

pub fn text(key: &str, fallback: &'static str) -> String {
    let language = if LANGUAGE.load(Ordering::Relaxed) == 1 {
        WorkbenchLanguage::Japanese
    } else {
        WorkbenchLanguage::English
    };
    text_for(language, key, fallback)
}

pub fn text_for(language: WorkbenchLanguage, key: &str, fallback: &'static str) -> String {
    let localized = match language {
        WorkbenchLanguage::English => None,
        WorkbenchLanguage::Japanese => resource_value(TEXT_RESOURCES_JA, key),
    };
    localized
        .or_else(|| resource_value(TEXT_RESOURCES, key))
        .unwrap_or_else(|| fallback.to_owned())
}

fn resource_value(resources: &str, key: &str) -> Option<String> {
    resources
        .lines()
        .filter_map(|line| line.trim().split_once('='))
        .find_map(|(candidate, value)| (candidate == key).then_some(value))
        .and_then(|value| unescape_java_property(value).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_switches_with_english_fallback() {
        assert_eq!(
            text_for(WorkbenchLanguage::English, "workbench.toolbar.open", "Open"),
            "Open"
        );
        assert_eq!(
            text_for(
                WorkbenchLanguage::Japanese,
                "workbench.toolbar.open",
                "Open"
            ),
            "開く"
        );
        assert_eq!(
            text_for(WorkbenchLanguage::Japanese, "common.schema.title", "Schema"),
            "Schema"
        );
        assert_eq!(
            text_for(WorkbenchLanguage::Japanese, "missing.key", "Fallback"),
            "Fallback"
        );
    }
}
