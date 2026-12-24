use super::*;

const XML: &str = r#"
<Schema name="FoodMart">
  <Cube name="Sales">
    <Table name="sales_fact">
      <AggExclude name="agg_bad"/>
      <AggExclude pattern="tmp_.*" ignoreCase="false"/>
      <AggPattern pattern="agg_p_.*" ignoreCase="true">
        <AggExclude name="agg_p_skip"/>
        <AggFactCount column="FACT_COUNT"/>
        <AggMeasure name="[Measures].[Unit Sales]" column="SALES"/>
      </AggPattern>
      <AggName name="agg_c_sales" approxRowCount="1200">
        <AggFactCount column="FACT_COUNT"/>
        <AggMeasureFactCount factColumn="SALES" column="SALES_COUNT"/>
        <AggIgnoreColumn column="foo"/>
        <AggForeignKey factColumn="store_id" aggColumn="STORE_ID"/>
        <AggMeasure name="[Measures].[Unit Sales]" column="SALES" rollupType="AvgFromSum"/>
        <AggLevel name="[Time].[Month]" column="MONTH" collapsed="false" ordinalColumn="MONTH_ORD" captionColumn="MONTH_CAP" nameColumn="MONTH_NAME">
          <AggLevelProperty name="Fiscal period" column="FISCAL"/>
        </AggLevel>
      </AggName>
    </Table>
    <Measure name="Unit Sales" column="unit_sales" aggregator="sum"/>
  </Cube>
</Schema>
"#;

#[test]
fn parses_explicit_names_patterns_excludes_and_column_mappings() {
    let rules = ExplicitRuleSet::from_xml(XML, "Sales").unwrap();
    assert_eq!(rules.aggregates.len(), 2);
    assert_eq!(rules.excludes.len(), 2);
    assert!(rules.is_excluded("AGG_BAD").unwrap());
    assert!(rules.is_excluded("tmp_01").unwrap());
    assert!(!rules.is_excluded("TMP_01").unwrap());
    assert!(rules.definition_for("agg_p_skip").unwrap().is_none());
    assert!(matches!(
        rules.definition_for("AGG_P_01").unwrap().unwrap().selector,
        TableSelector::Pattern { .. }
    ));

    let aggregate = rules.definition_for("AGG_C_SALES").unwrap().unwrap();
    assert!(matches!(aggregate.selector, TableSelector::Name { .. }));
    assert_eq!(aggregate.selector.approximate_row_count(), Some(1200));
    assert_eq!(aggregate.fact_count_column, "FACT_COUNT");
    assert_eq!(aggregate.measure_fact_counts["SALES"], "SALES_COUNT");
    assert_eq!(aggregate.foreign_keys["store_id"], "STORE_ID");
    assert_eq!(aggregate.measures[0].measure_name(), "Unit Sales");
    assert_eq!(
        aggregate.measures[0].rollup_type,
        Some(RollupType::AverageFromSum)
    );
    assert_eq!(aggregate.levels[0].properties["$name"], "MONTH_NAME");
    assert_eq!(aggregate.levels[0].properties["Fiscal period"], "FISCAL");
    assert!(!aggregate.levels[0].collapsed);
}

#[test]
fn exact_name_has_precedence_over_pattern() {
    let rules = ExplicitRuleSet::from_xml(XML, "Sales").unwrap();
    assert!(rules.definition_for("agg_c_sales").unwrap().is_some());
    assert!(rules.definition_for("agg_bad").unwrap().is_none());
}

#[test]
fn real_foodmart_dom_retains_explicit_aggregate_metadata() {
    let schema = Schema::parse(include_str!("../../../../demo/FoodMart.xml")).unwrap();
    let rules = ExplicitRuleSet::from_schema(&schema, "Sales").unwrap();
    assert!(rules.is_excluded("agg_c_special_sales_fact_1997").unwrap());
    assert!(rules.is_excluded("agg_lc_100_sales_fact_1997").unwrap());
    assert!(
        rules
            .definition_for("agg_c_special_sales_fact_1997")
            .unwrap()
            .is_none()
    );
    let aggregate = rules
        .aggregates
        .iter()
        .find(|aggregate| matches!(&aggregate.selector, TableSelector::Name { name, .. } if name == "agg_c_special_sales_fact_1997"))
        .unwrap();
    assert_eq!(aggregate.measures.len(), 3);
    assert_eq!(aggregate.levels.len(), 3);
    assert_eq!(aggregate.foreign_keys.len(), 4);
}

#[test]
fn invalid_explicit_rollup_and_missing_attributes_are_errors() {
    let source = XML.replace("AvgFromSum", "UnknownRollup");
    assert!(ExplicitRuleSet::from_xml(&source, "Sales").is_err());
    let source = XML.replace("column=\"SALES\" rollupType", "rollupType");
    assert!(ExplicitRuleSet::from_xml(&source, "Sales").is_err());
}
