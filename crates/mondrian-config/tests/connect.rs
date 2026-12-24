use mondrian_config::{PropertyList, parse_connect_string};

#[test]
fn parses_java_connect_string_quoting_and_case_insensitive_lookup() {
    let input = "Provider=mondrian;Jdbc='mysql://u:p@host/db;param=x';Catalog=demo/FoodMart.xml;Role='California manager';Weird==Name=value;Password='a'';b';";
    let properties = parse_connect_string(input).unwrap();
    assert_eq!(properties.get("provider"), Some("mondrian"));
    assert_eq!(properties.get("JDBC"), Some("mysql://u:p@host/db;param=x"));
    assert_eq!(properties.get("catalog"), Some("demo/FoodMart.xml"));
    assert_eq!(properties.get("role"), Some("California manager"));
    assert_eq!(properties.get("Weird=Name"), Some("value"));
    assert_eq!(properties.get("password"), Some("a';b"));
}

#[test]
fn duplicate_provider_is_special_and_other_values_are_replaced() {
    let properties =
        parse_connect_string("Provider=mondrian;Role=first;Provider=other;role=second").unwrap();
    assert_eq!(properties.get("Provider"), Some("mondrian"));
    assert_eq!(properties.get("Role"), Some("second"));
    assert_eq!(properties.len(), 2);
}

#[test]
fn connect_string_roundtrip_preserves_order_names_quotes_and_separators() {
    let mut properties = PropertyList::new();
    properties.put("Provider", "mondrian");
    properties.put("Jdbc", "mysql://host/db;user=test");
    properties.put("Role", " California manager ");
    properties.put("Odd=Name", "it's;quoted");

    let encoded = properties.to_connect_string();
    let decoded = parse_connect_string(&encoded).unwrap();
    assert_eq!(decoded, properties);
    assert_eq!(
        decoded.iter().map(|(key, _)| key).collect::<Vec<_>>(),
        ["Provider", "Jdbc", "Role", "Odd=Name"]
    );
}

#[test]
fn display_and_debug_redact_passwords_and_jdbc_urls() {
    let properties = parse_connect_string(
        "Provider=mondrian;Jdbc='mysql://admin:supersecret@host/db';Password=supersecret;Role=test",
    )
    .unwrap();
    let display = properties.to_string();
    let debug = format!("{properties:?}");
    assert!(!display.contains("supersecret"));
    assert!(!debug.contains("supersecret"));
    assert!(display.contains("<redacted>"));
    assert!(properties.to_connect_string().contains("supersecret"));
}

#[test]
fn malformed_connect_string_errors_do_not_echo_secret_values() {
    let error = parse_connect_string("Password='unterminated-supersecret").unwrap_err();
    assert!(error.to_string().contains("unterminated quoted value"));
    assert!(!error.to_string().contains("unterminated-supersecret"));

    let error = parse_connect_string("Password='secret'unexpected").unwrap_err();
    assert!(
        error
            .to_string()
            .contains("unexpected text after quoted value")
    );
    assert!(!error.to_string().contains("secret"));
}
