use mondrian_config::{PropertyDefinitions, PropertyType, PropertyValue};
use std::path::Path;

fn definitions() -> PropertyDefinitions {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../mondrian/src/main/java/mondrian/olap/MondrianProperties.xml");
    PropertyDefinitions::from_file(path).unwrap()
}

#[test]
fn loads_every_real_definition_with_typed_defaults() {
    let definitions = definitions();
    assert_eq!(definitions.len(), 95);
    assert_eq!(
        definitions
            .iter()
            .filter(|definition| definition.core)
            .count(),
        92
    );

    let query = definitions.by_path("mondrian.query.limit").unwrap();
    assert_eq!(query.name, "QueryLimit");
    assert_eq!(query.property_type, PropertyType::Integer);
    assert_eq!(query.default, Some(PropertyValue::Integer(40)));
    assert!(
        query
            .description
            .contains("Maximum number of simultaneous queries")
    );

    assert_eq!(
        definitions.by_name("querylimit").unwrap().path,
        "mondrian.query.limit"
    );
    assert_eq!(
        definitions
            .by_path("mondrian.rolap.SparseSegmentDensityThreshold")
            .unwrap()
            .default,
        Some(PropertyValue::Double(0.5))
    );
    assert_eq!(
        definitions
            .by_path("mondrian.foodmart.jdbcPassword")
            .unwrap()
            .default,
        None
    );
    assert_eq!(
        definitions
            .by_path("mondrian.native.crossjoin.enable")
            .unwrap()
            .default,
        Some(PropertyValue::Boolean(true))
    );
}

#[test]
fn template_contains_all_properties_as_commented_examples() {
    let definitions = definitions();
    let template = definitions.generate_template();
    for definition in definitions.iter() {
        assert!(template.contains(&format!("#{}=", definition.path)));
    }
    assert!(template.contains("#mondrian.query.limit=40"));
    assert!(template.contains("#mondrian.foodmart.jdbcPassword="));
    assert!(
        mondrian_config::parse_java_properties_str(&template)
            .values
            .is_empty()
    );
}

#[test]
fn malformed_definitions_have_specific_errors() {
    let error = PropertyDefinitions::parse(
        "<PropertyDefinitions><PropertyDefinition><Name>X</Name><Path>x</Path><Type>uuid</Type></PropertyDefinition></PropertyDefinitions>",
    )
    .unwrap_err();
    assert!(error.to_string().contains("unknown type `uuid`"));

    let duplicate = "<PropertyDefinitions><PropertyDefinition><Name>A</Name><Path>x</Path><Type>String</Type></PropertyDefinition><PropertyDefinition><Name>B</Name><Path>x</Path><Type>String</Type></PropertyDefinition></PropertyDefinitions>";
    assert!(
        PropertyDefinitions::parse(duplicate)
            .unwrap_err()
            .to_string()
            .contains("duplicate property path")
    );
}
