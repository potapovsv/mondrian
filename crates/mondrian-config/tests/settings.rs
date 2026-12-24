use mondrian_config::{
    DiagnosticKind, MondrianSettings, PropertyValue, env_name, parse_java_properties,
    parse_java_properties_str,
};
use std::collections::BTreeMap;

#[test]
fn defaults_and_typed_rolap_views_are_available() {
    let settings = MondrianSettings::default();
    assert_eq!(settings.query().limit().unwrap(), 40);
    assert_eq!(settings.query().result_limit().unwrap(), 0);
    assert_eq!(settings.query().timeout_seconds().unwrap(), 0);
    assert_eq!(settings.cell().batch_size().unwrap(), -1);
    assert_eq!(
        settings.cell().sparse_segment_density_threshold().unwrap(),
        0.5
    );
    assert!(!settings.cache().disable_caching().unwrap());
    assert_eq!(settings.cache().max_sql_threads().unwrap(), 100);
    assert!(settings.native().crossjoin().unwrap());
    assert_eq!(settings.native().unsupported_alert().unwrap(), "OFF");
    assert!(!settings.sql().use_aggregates().unwrap());
    assert!(settings.sql().optimize_predicates().unwrap());
    assert_eq!(
        settings.foodmart().jdbc_url().unwrap(),
        "jdbc:odbc:MondrianFoodMart"
    );
    assert_eq!(settings.foodmart().jdbc_password().unwrap(), None);
}

#[test]
fn properties_map_and_opt_in_env_override_in_call_order() {
    let mut settings = MondrianSettings::default();
    settings.apply_properties("mondrian.query.limit=10\nmondrian.native.crossjoin.enable=false\n");
    assert_eq!(settings.query().limit().unwrap(), 10);
    assert!(!settings.native().crossjoin().unwrap());

    settings.apply_overrides([("mondrian.query.limit", "20")]);
    assert_eq!(settings.query().limit().unwrap(), 20);
    settings.apply_env([
        (env_name("mondrian.query.limit"), "30".to_owned()),
        (
            env_name("mondrian.rolap.star.disableCaching"),
            "true".to_owned(),
        ),
        ("PATH".to_owned(), "ignored".to_owned()),
    ]);
    assert_eq!(settings.query().limit().unwrap(), 30);
    assert!(settings.cache().disable_caching().unwrap());
    assert!(settings.diagnostics().is_empty());
}

#[test]
fn unknown_and_invalid_values_have_diagnostics_without_corrupting_defaults() {
    let mut settings = MondrianSettings::default();
    settings.apply_overrides([
        ("mondrian.query.limit", "not-an-int"),
        ("mondrian.native.crossjoin.enable", "yes"),
        ("unknown.property", "value"),
    ]);
    assert_eq!(settings.query().limit().unwrap(), 40);
    assert!(settings.native().crossjoin().unwrap());
    assert_eq!(settings.unknown().get("unknown.property").unwrap(), "value");
    assert_eq!(settings.diagnostics().len(), 3);
    assert!(settings.diagnostics().iter().any(|diagnostic| {
        diagnostic.kind == DiagnosticKind::InvalidValue
            && diagnostic.path.as_deref() == Some("mondrian.query.limit")
    }));
    assert!(
        settings
            .diagnostics()
            .iter()
            .any(|diagnostic| { diagnostic.kind == DiagnosticKind::UnknownProperty })
    );
}

#[test]
fn java_properties_support_latin1_unicode_continuations_and_roundtrip() {
    let parsed = parse_java_properties(b"mondrian.test.Name=caf\xe9\n");
    assert_eq!(parsed.values["mondrian.test.Name"], "café");

    let parsed = parse_java_properties_str(
        "key\\ with\\ spaces = first,\\\n   second\nunicode=\\uD83D\\uDE00\nescaped\\:key:value\\=x\n",
    );
    assert_eq!(parsed.values["key with spaces"], "first,second");
    assert_eq!(parsed.values["unicode"], "😀");
    assert_eq!(parsed.values["escaped:key"], "value=x");
    assert!(parsed.diagnostics.is_empty());

    let mut settings = MondrianSettings::default();
    settings.apply_overrides(BTreeMap::from([
        ("mondrian.test.Name", "😀 café\nnext"),
        ("mondrian.test.Class", " leading and trailing "),
        ("mondrian.query.limit", "77"),
    ]));
    let serialized = settings.to_java_properties();
    let mut restored = MondrianSettings::default();
    restored.apply_properties(&serialized);
    assert_eq!(restored.query().limit().unwrap(), 77);
    assert_eq!(
        restored.get_string("mondrian.test.Name").unwrap(),
        Some("😀 café\nnext")
    );
    assert_eq!(
        restored.get_string("mondrian.test.Class").unwrap(),
        Some(" leading and trailing ")
    );
}

#[test]
fn malformed_unicode_is_reported_without_source_values() {
    let parsed = parse_java_properties_str("good=1\nbad=\\u12XZ\nsecret=do-not-print\n");
    assert_eq!(parsed.values["good"], "1");
    assert_eq!(parsed.values["secret"], "do-not-print");
    assert_eq!(parsed.diagnostics.len(), 1);
    assert_eq!(parsed.diagnostics[0].line, Some(2));
    assert!(!parsed.diagnostics[0].message.contains("do-not-print"));
}

#[test]
fn settings_debug_and_redacted_values_hide_secrets() {
    let mut settings = MondrianSettings::default();
    settings.apply_overrides([
        ("mondrian.foodmart.jdbcPassword", "supersecret"),
        (
            "mondrian.foodmart.jdbcURL",
            "jdbc:mysql://admin:supersecret@localhost/foodmart",
        ),
    ]);
    let debug = format!("{settings:?}");
    assert!(!debug.contains("supersecret"));
    let redacted = settings.redacted_values();
    assert_eq!(redacted["mondrian.foodmart.jdbcPassword"], "<redacted>");
    assert_eq!(redacted["mondrian.foodmart.jdbcURL"], "<redacted>");
    assert_eq!(
        settings
            .get_string("mondrian.foodmart.jdbcPassword")
            .unwrap(),
        Some("supersecret")
    );
    assert!(matches!(
        settings.value("mondrian.query.limit").unwrap(),
        Some(PropertyValue::Integer(40))
    ));
}
