use mondrian_test_support::{CanonicalValue, load_query_fixtures};
use rust_decimal::Decimal;
use std::str::FromStr;

#[test]
fn parses_every_query_fixture() {
    let fixtures = load_query_fixtures().expect("all repository fixtures should parse");

    assert!(fixtures.len() > 170, "parsed {} fixtures", fixtures.len());
    assert!(fixtures.iter().all(|fixture| fixture.path.is_some()));
    assert!(fixtures.iter().all(|fixture| !fixture.mdx_query.is_empty()));
    assert!(
        fixtures
            .iter()
            .all(|fixture| fixture.expected_result.columns.is_some())
    );

    let cell_count = fixtures
        .iter()
        .flat_map(|fixture| &fixture.expected_result.data)
        .map(|row| row.cells.len())
        .sum::<usize>();
    assert!(cell_count > 10_000, "parsed only {cell_count} cells");
}

#[test]
fn preserves_value_types_and_decodes_legacy_mdx_entities() {
    let fixtures = load_query_fixtures().expect("all repository fixtures should parse");
    let fixture = |name: &str| {
        fixtures
            .iter()
            .find(|fixture| {
                fixture
                    .path
                    .as_ref()
                    .and_then(|path| path.file_name())
                    .is_some_and(|file_name| file_name == name)
            })
            .unwrap_or_else(|| panic!("missing fixture {name}"))
    };

    let comparison = fixture("queryTest_39a23182cd8ea07a.xml");
    assert!(
        comparison.mdx_query.contains("> 1000"),
        "decoded MDX: {:?}",
        comparison.mdx_query
    );
    assert!(!comparison.mdx_query.contains("&gt;"));
    assert!(
        fixtures
            .iter()
            .any(|fixture| fixture.expected_result.slicer.is_none())
    );

    let missing = fixture("queryTest_1662791d39c739_cj_modified.xml");
    assert_eq!(
        missing.expected_result.data[0].cells[0].value,
        CanonicalValue::Null
    );
    assert_eq!(
        missing.expected_result.data[0].cells[0].formatted_value,
        "#Missing"
    );

    let string = fixture("queryTest_f273544cf94f_Name.xml");
    assert_eq!(
        string.expected_result.data[0].cells[0].value,
        CanonicalValue::String("Customers".to_owned())
    );

    let scientific = fixture("queryTest_33f161ca6d98519_VarianceP.xml");
    let first_cell = scientific
        .expected_result
        .data
        .iter()
        .flat_map(|row| &row.cells)
        .find(|cell| cell.formatted_value.contains('E'))
        .expect("scientific numeric value");
    assert_eq!(
        first_cell.value,
        CanonicalValue::Number(Decimal::from_str("873905900.3251688").unwrap())
    );
}
