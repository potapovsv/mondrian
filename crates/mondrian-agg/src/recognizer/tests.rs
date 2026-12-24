use super::*;
use crate::{
    ColumnType, DimensionModel, ExplicitRuleSet, HierarchyModel, TableColumn, TableMetadata,
};

fn level(hierarchy: &str, name: &str, column: &str, depth: usize, unique: bool) -> LevelModel {
    LevelModel {
        dimension_name: hierarchy.into(),
        hierarchy_name: hierarchy.into(),
        name: name.into(),
        column: column.into(),
        depth,
        unique_members: unique,
        name_column: None,
        ordinal_column: None,
        caption_column: None,
        properties: BTreeMap::new(),
    }
}

fn dimension(name: &str, foreign_key: &str, levels: Vec<LevelModel>) -> DimensionModel {
    DimensionModel {
        name: name.into(),
        foreign_key: foreign_key.into(),
        hierarchies: vec![HierarchyModel {
            name: name.into(),
            usage_prefix: None,
            levels,
        }],
    }
}

fn fact() -> FactModel {
    FactModel {
        cube_name: "Sales".into(),
        fact_table_name: "sales_fact".into(),
        fact_table_alias: None,
        measures: vec![
            FactMeasure {
                name: "Unit Sales".into(),
                column: Some("unit_sales".into()),
                aggregator: Aggregator::Sum,
            },
            FactMeasure {
                name: "Avg Unit Sales".into(),
                column: Some("unit_sales".into()),
                aggregator: Aggregator::Average,
            },
            FactMeasure {
                name: "Customer Count".into(),
                column: Some("customer_id".into()),
                aggregator: Aggregator::DistinctCount,
            },
        ],
        dimensions: vec![
            dimension(
                "Time",
                "time_id",
                vec![
                    level("Time", "Year", "the_year", 1, true),
                    level("Time", "Quarter", "quarter", 2, false),
                    level("Time", "Month", "month_of_year", 3, false),
                ],
            ),
            dimension(
                "Store",
                "store_id",
                vec![
                    level("Store", "Country", "store_country", 1, true),
                    level("Store", "Name", "store_name", 2, true),
                ],
            ),
            dimension(
                "Customer",
                "customer_id",
                vec![level("Customer", "Gender", "gender", 1, true)],
            ),
        ],
    }
}

fn column(name: &str) -> TableColumn {
    TableColumn::new(name, ColumnType::Integer)
}

fn default_candidate() -> TableMetadata {
    TableMetadata::new(
        "agg_c_10_sales_fact",
        vec![
            column("fact_count"),
            column("unit_sales_sum"),
            column("customer_count"),
            column("the_year"),
            column("quarter"),
            column("month_of_year"),
            column("store_id"),
            column("gender"),
        ],
    )
}

fn recognizer(fact: FactModel) -> AggregateRecognizer {
    AggregateRecognizer::new(fact, RuleSet::default_rules().unwrap())
}

#[test]
fn default_recognizer_matches_measures_foreign_keys_and_collapsed_levels() {
    let recognition = recognizer(fact()).recognize(&default_candidate()).unwrap();
    assert!(
        recognition.errors().next().is_none(),
        "{:?}",
        recognition.diagnostics
    );
    let aggregate = recognition.aggregate.unwrap();
    assert!(!aggregate.explicit);
    assert_eq!(aggregate.fact_count_column, "fact_count");
    assert_eq!(aggregate.measures.len(), 3);
    assert!(aggregate.measure("Unit Sales").is_some());
    assert_eq!(
        aggregate.measure("Avg Unit Sales").unwrap().rollup,
        Rollup::AverageFromSum
    );
    assert_eq!(aggregate.foreign_keys.len(), 1);
    assert_eq!(aggregate.foreign_keys[0].fact_column, "store_id");
    assert_eq!(aggregate.levels.len(), 4);
    assert!(aggregate.levels.iter().all(|level| level.collapsed));
    assert!(aggregate.available_levels.contains("[Store].[Country]"));
    assert!(aggregate.available_levels.contains("[Store].[Name]"));
    assert!(aggregate.available_levels.contains("[Customer].[Gender]"));
}

#[test]
fn default_recognizer_uses_physical_fact_name_when_alias_exists() {
    let source = r#"<Schema name="FoodMart">
      <Dimension name="Time"><Hierarchy hasAll="false"><Table name="time"/>
        <Level name="Year" column="the_year" uniqueMembers="true"/>
      </Hierarchy></Dimension>
      <Cube name="Sales"><Table name="sales_fact" alias="foobar"/>
        <DimensionUsage name="Time" source="Time" foreignKey="time_id"/>
        <Measure name="Unit Sales" column="unit_sales" aggregator="sum"/>
      </Cube></Schema>"#;
    let schema = mondrian_schema::Schema::parse(source).unwrap();
    let fact = FactModel::from_schema(&schema, "Sales").unwrap();
    assert_eq!(fact.fact_table_name, "sales_fact");
    assert_eq!(fact.fact_table_alias.as_deref(), Some("foobar"));
    let candidate = TableMetadata::new(
        "agg_c_10_sales_fact",
        vec![
            column("fact_count"),
            column("unit_sales_sum"),
            column("the_year"),
        ],
    );
    assert!(recognizer(fact).recognize(&candidate).unwrap().is_match());
}

#[test]
fn recognizer_reports_fact_count_and_multiple_measure_errors() {
    let no_count = TableMetadata::new("agg_c_10_sales_fact", vec![column("unit_sales_sum")]);
    let recognition = recognizer(fact()).recognize(&no_count).unwrap();
    assert!(!recognition.is_match());
    assert!(
        recognition
            .errors()
            .any(|error| error.code == "fact-count-cardinality")
    );

    let mut non_numeric = default_candidate();
    non_numeric.columns[0].data_type = ColumnType::String;
    let recognition = recognizer(fact()).recognize(&non_numeric).unwrap();
    assert!(
        recognition
            .errors()
            .any(|error| error.code == "non-numeric-fact-count")
    );

    let duplicate = TableMetadata::new(
        "agg_c_10_sales_fact",
        vec![
            column("fact_count"),
            column("unit_sales"),
            column("unit_sales_sum"),
        ],
    );
    let recognition = recognizer(fact()).recognize(&duplicate).unwrap();
    assert!(
        recognition
            .errors()
            .any(|error| error.code == "multiple-measure-columns")
    );
}

#[test]
fn default_levels_require_parent_chain_and_unique_non_collapsed_level() {
    let gapped = TableMetadata::new(
        "agg_c_10_sales_fact",
        vec![
            column("fact_count"),
            column("unit_sales_sum"),
            column("the_year"),
            column("month_of_year"),
        ],
    );
    let recognition = recognizer(fact()).recognize(&gapped).unwrap();
    assert!(
        recognition
            .errors()
            .any(|error| error.code == "missing-parent-level")
    );

    let month_only = TableMetadata::new(
        "agg_c_10_sales_fact",
        vec![
            column("fact_count"),
            column("unit_sales_sum"),
            column("month_of_year"),
        ],
    );
    let recognition = recognizer(fact()).recognize(&month_only).unwrap();
    assert!(
        recognition
            .errors()
            .any(|error| error.code == "non-collapsed-not-unique")
    );

    let mut unique_fact = fact();
    unique_fact.dimensions[0].hierarchies[0].levels[2].unique_members = true;
    let recognition = recognizer(unique_fact).recognize(&month_only).unwrap();
    let aggregate = recognition.aggregate.unwrap();
    let month = aggregate
        .levels
        .iter()
        .find(|level| level.level_name == "Month")
        .unwrap();
    assert!(!month.collapsed);
    assert!(aggregate.available_levels.contains("[Time].[Year]"));
}

const EXPLICIT_XML: &str = r#"<Schema name="FoodMart"><Cube name="Sales"><Table name="sales_fact">
  <AggExclude name="agg_excluded"/>
  <AggName name="agg_explicit">
    <AggFactCount column="FACT_COUNT"/><AggIgnoreColumn column="foo"/>
    <AggForeignKey factColumn="store_id" aggColumn="STORE_ID"/>
    <AggMeasure name="[Measures].[Unit Sales]" column="UNIT_SALES"/>
    <AggMeasure name="[Measures].[Customer Count]" column="CUST_CNT"/>
    <AggLevel name="[Time].[Year]" column="YEAR"/>
    <AggLevel name="[Time].[Quarter]" column="QTR"/>
    <AggLevel name="[Time].[Month]" column="MONTH_NAME" collapsed="false" ordinalColumn="MONTH_ORD" captionColumn="MONTH_CAP" nameColumn="MONTH_CAP">
      <AggLevelProperty name="Fiscal" column="FISCAL"/>
    </AggLevel>
  </AggName>
</Table><Measure name="Unit Sales" column="unit_sales" aggregator="sum"/></Cube></Schema>"#;

fn explicit_candidate() -> TableMetadata {
    TableMetadata::new(
        "agg_explicit",
        vec![
            column("FACT_COUNT"),
            column("UNIT_SALES"),
            column("CUST_CNT"),
            column("STORE_ID"),
            column("YEAR"),
            column("QTR"),
            column("MONTH_NAME"),
            column("MONTH_ORD"),
            column("MONTH_CAP"),
            column("FISCAL"),
            column("foo"),
        ],
    )
}

#[test]
fn explicit_recognizer_matches_extras_forces_collapse_and_ignores_columns() {
    let mut fact = fact();
    fact.dimensions[0].hierarchies[0].levels[2].unique_members = true;
    let explicit = ExplicitRuleSet::from_xml(EXPLICIT_XML, "Sales").unwrap();
    let recognition = recognizer(fact)
        .with_explicit(explicit)
        .recognize(&explicit_candidate())
        .unwrap();
    assert!(
        recognition.errors().next().is_none(),
        "{:?}",
        recognition.diagnostics
    );
    assert!(
        recognition
            .warnings()
            .any(|warning| warning.code == "forced-collapse")
    );
    let aggregate = recognition.aggregate.unwrap();
    assert!(aggregate.explicit);
    assert_eq!(aggregate.measures.len(), 3);
    let month = aggregate
        .levels
        .iter()
        .find(|level| level.level_name == "Month")
        .unwrap();
    assert!(month.collapsed);
    assert_eq!(month.ordinal_column.as_deref(), Some("MONTH_ORD"));
    assert_eq!(month.caption_column.as_deref(), Some("MONTH_CAP"));
    assert_eq!(month.properties["Fiscal"], "FISCAL");
    assert_eq!(month.properties["$name"], "MONTH_CAP");
    assert_eq!(aggregate.ignored_columns, vec!["foo"]);
}

#[test]
fn explicit_exclusion_wins_over_default_matching() {
    let explicit = ExplicitRuleSet::from_xml(EXPLICIT_XML, "Sales").unwrap();
    let candidate = TableMetadata::new(
        "agg_excluded",
        vec![column("fact_count"), column("unit_sales_sum")],
    );
    let recognition = recognizer(fact())
        .with_explicit(explicit)
        .recognize(&candidate)
        .unwrap();
    assert!(!recognition.is_match());
    assert!(
        recognition
            .warnings()
            .any(|warning| warning.code == "excluded-table")
    );
}

#[test]
fn unknown_columns_become_sorted_warnings() {
    let mut candidate = default_candidate();
    candidate.columns.push(column("zzz"));
    candidate.columns.push(column("aaa"));
    let recognition = recognizer(fact()).recognize(&candidate).unwrap();
    assert!(recognition.is_match());
    let warnings = recognition
        .warnings()
        .filter(|warning| warning.code == "unused-column")
        .map(|warning| warning.message.clone())
        .collect::<Vec<_>>();
    assert_eq!(warnings.len(), 2);
    assert!(warnings[0].contains("aaa"));
    assert!(warnings[1].contains("zzz"));
}

fn selection_match(
    name: &str,
    rows: u64,
    levels: &[&str],
    rollable_levels: &[&str],
) -> AggregateMatch {
    AggregateMatch {
        table_name: name.into(),
        fact_count_column: "fact_count".into(),
        measures: vec![
            MeasureMatch {
                measure_name: "Unit Sales".into(),
                source_column: Some("unit_sales".into()),
                aggregate_column: "sales".into(),
                fact_count_column: "fact_count".into(),
                rollup: Rollup::Sum,
                rollable_levels: BTreeSet::new(),
            },
            MeasureMatch {
                measure_name: "Customer Count".into(),
                source_column: Some("customer_id".into()),
                aggregate_column: "customers".into(),
                fact_count_column: "fact_count".into(),
                rollup: Rollup::DistinctCount,
                rollable_levels: rollable_levels
                    .iter()
                    .map(|level| (*level).to_owned())
                    .collect(),
            },
        ],
        foreign_keys: Vec::new(),
        levels: Vec::new(),
        ignored_columns: Vec::new(),
        available_levels: levels.iter().map(|level| (*level).to_owned()).collect(),
        approximate_row_count: Some(rows),
        explicit: false,
    }
}

#[test]
fn distinct_count_rollup_allows_only_orthogonal_dropped_levels() {
    let aggregate = selection_match(
        "agg",
        100,
        &["[Customer].[Gender]", "[Store].[Country]"],
        &["[Customer].[Gender]"],
    );
    assert!(aggregate.supports(&AggregateRequirement::new(
        &["Customer Count"],
        &["[Store].[Country]"],
    )));
    assert!(!aggregate.supports(&AggregateRequirement::new(
        &["Customer Count"],
        &["[Customer].[Gender]"],
    )));
    assert!(aggregate.supports(&AggregateRequirement::new(
        &["Unit Sales"],
        &["[Customer].[Gender]"],
    )));
}

#[test]
fn selects_smallest_then_least_rolled_up_candidate() {
    let large = selection_match("large", 1000, &["[Time].[Year]"], &[]);
    let small = selection_match("small", 10, &["[Time].[Year]"], &[]);
    let requirement = AggregateRequirement::new(&["Unit Sales"], &["[Time].[Year]"]);
    assert_eq!(
        AggregateMatch::select_best(&[large.clone(), small.clone()], &requirement)
            .unwrap()
            .table_name,
        "small"
    );

    let extra = selection_match("extra", 10, &["[Time].[Year]", "[Store].[Country]"], &[]);
    assert_eq!(
        AggregateMatch::select_best(&[extra, small], &requirement)
            .unwrap()
            .table_name,
        "small"
    );
    assert!(
        AggregateMatch::select_best(&[large], &AggregateRequirement::new(&["Missing"], &[]))
            .is_none()
    );
}
