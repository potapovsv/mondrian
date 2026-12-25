//! MDX semantics checked against Java Mondrian without a database.
//!
//! Members come from rows in the order the database would return them. The connection pool is
//! never used: a query that needs SQL fails instead of returning a value.

use super::*;
use sqlx::mysql::MySqlPoolOptions;
use std::path::Path;

type Rows<'a> = &'a [&'a [&'a str]];

fn connection() -> Connection {
    let catalog = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../demo/FoodMart.xml");
    let schema = Schema::from_file(&catalog).unwrap();
    let pool = MySqlPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(50))
        .connect_lazy("mysql://unused@127.0.0.1:1/unused")
        .unwrap();
    Connection {
        access: SchemaAccess::from_schema(&schema).unwrap(),
        schema: Arc::new(schema),
        database: Database::MySql(pool),
        hierarchy_cache: RwLock::new(HashMap::new()),
        cell_cache: RwLock::new(HashMap::new()),
        role: None,
    }
}

/// Fills the first hierarchy of a dimension; every row lists the keys and then the name.
async fn load(connection: &Connection, cube: &str, dimension: &str, levels: &[Rows<'_>]) {
    let schema = connection.schema.clone();
    let cube = schema.cube(cube).unwrap();
    let (dimension, foreign_key) = schema.resolve_dimension(cube, dimension).unwrap();
    let hierarchy = &dimension.hierarchies[0];
    let levels = levels
        .iter()
        .enumerate()
        .map(|(index, rows)| {
            let rows = rows
                .iter()
                .map(|row| row.iter().map(|text| Some((*text).to_owned())).collect())
                .collect();
            level_members(dimension, hierarchy, &foreign_key, index, rows)
        })
        .collect();
    let key = format!(
        "{}\0{}\0{}",
        cube.name,
        dimension.name,
        hierarchy.display_name(&dimension.name)
    );
    connection
        .hierarchy_cache
        .write()
        .await
        .insert(key, Arc::new(HierarchyData::new(levels)));
}

async fn sales() -> Connection {
    let connection = connection();
    load(
        &connection,
        "Sales",
        "Time",
        &[
            &[&["1997", "1997"], &["1998", "1998"]],
            &[
                &["1997", "Q1", "Q1"],
                &["1997", "Q4", "Q4"],
                &["1998", "Q1", "Q1"],
            ],
            &[
                &["1997", "Q1", "1", "1"],
                &["1997", "Q1", "2", "2"],
                &["1997", "Q4", "10", "10"],
                &["1998", "Q1", "1", "1"],
                &["1998", "Q1", "2", "2"],
            ],
        ],
    )
    .await;
    load(
        &connection,
        "Sales",
        "Store Type",
        &[&[
            &["Small Grocery", "Small Grocery"],
            &["Supermarket", "Supermarket"],
        ]],
    )
    .await;
    connection
}

async fn row_names(connection: &Connection, set: &str) -> Vec<String> {
    let result = connection
        .execute(&format!(
            "WITH MEMBER [Measures].[One] AS '1' \
             SELECT {{[Measures].[One]}} ON COLUMNS, {set} ON ROWS FROM [Sales]"
        ))
        .await
        .unwrap();
    result.axes[1]
        .positions
        .iter()
        .map(|position| position.members[0].unique_name.clone())
        .collect()
}

/// Value of `formula` as a measure for the given member of the row axis.
async fn value_at(connection: &Connection, formula: &str, member: &str) -> ScalarValue {
    let result = connection
        .execute(&format!(
            "WITH MEMBER [Measures].[F] AS '{formula}' \
             SELECT {{[Measures].[F]}} ON COLUMNS, {{{member}}} ON ROWS FROM [Sales]"
        ))
        .await
        .unwrap_or_else(|error| panic!("{formula}: {error}"));
    result.cells[0].value.clone()
}

async fn assert_number(connection: &Connection, formula: &str, expected: i64) {
    let value = value_at(connection, formula, "[Time].[1997]").await;
    assert_eq!(
        decimal_value(&value).unwrap(),
        Some(Decimal::from(expected)),
        "{formula}"
    );
}

async fn assert_text(connection: &Connection, formula: &str, member: &str, expected: &str) {
    assert_eq!(
        value_at(connection, formula, member).await,
        ScalarValue::String(expected.into()),
        "{formula} at {member}"
    );
}

#[tokio::test]
async fn member_path_is_resolved_through_its_parents() {
    let connection = sales().await;
    for name in [
        "[Time].[1998].[Q1]",
        "[Time].[1998].[Q1].[2]",
        "[Time].[1997].[Q1].[2]",
    ] {
        assert_eq!(row_names(&connection, &format!("{{{name}}}")).await, [name]);
    }
    assert_eq!(
        row_names(&connection, "{[Time].[Year].[1998].[Q1]}").await,
        ["[Time].[1998].[Q1]"]
    );
    assert_eq!(
        row_names(
            &connection,
            "{[Store Type].[All Store Types].[Supermarket]}"
        )
        .await,
        ["[Store Type].[Supermarket]"]
    );
    for name in [
        "[Time].[2050].[Q1]",
        "[Time].[1998].[Q4]",
        "[Time].[Q1]",
        "[Time].[1997].[2]",
    ] {
        let query = format!("SELECT {{{name}}} ON COLUMNS FROM [Sales]");
        let error = connection.execute(&query).await.unwrap_err();
        assert!(
            error.to_string().contains("not found"),
            "{name} must not resolve: {error}"
        );
    }
}

#[tokio::test]
async fn periods_to_date_stay_inside_their_own_year() {
    let connection = sales().await;
    assert_eq!(
        row_names(&connection, "QTD([Time].[1998].[Q1].[2])").await,
        ["[Time].[1998].[Q1].[1]", "[Time].[1998].[Q1].[2]"]
    );
}

#[tokio::test]
async fn ragged_names_may_skip_a_hidden_level() {
    let connection = connection();
    load(
        &connection,
        "Sales Ragged",
        "Store",
        &[
            &[&["Israel", "Israel"]],
            &[&["Israel", "Israel", "Israel"]],
            &[&["Israel", "Israel", "Haifa", "Haifa"]],
        ],
    )
    .await;
    let schema = connection.schema.clone();
    let cube = schema.cube("Sales Ragged").unwrap();
    let (dimension, _) = schema.resolve_dimension(cube, "Store").unwrap();
    let cache = connection.hierarchy_cache.read().await;
    let data = cache.values().next().unwrap();
    let path = ["Israel", "Haifa"].map(Segment::quoted);
    let found = data.find(&dimension.hierarchies[0], &path).unwrap();
    assert_eq!(
        found.public.unique_name,
        "[Store].[Israel].[Israel].[Haifa]"
    );
}

#[tokio::test]
async fn members_of_a_dimension_include_all_when_a_level_shares_its_name() {
    let connection = sales().await;
    let stored = ["[Store Type].[Small Grocery]", "[Store Type].[Supermarket]"];
    assert_eq!(
        row_names(&connection, "[Store Type].Members").await,
        ["[Store Type].[All Store Types]", stored[0], stored[1]]
    );
    // Named twice, Java reads the second name as the level.
    assert_eq!(
        row_names(&connection, "[Store Type].[Store Type].Members").await,
        stored
    );
}

#[tokio::test]
async fn null_is_neutral_in_addition_and_subtraction() {
    let connection = sales().await;
    assert_number(&connection, "5 + NULL", 5).await;
    assert_number(&connection, "NULL + 5", 5).await;
    assert_number(&connection, "5 - NULL", 5).await;
    assert_number(&connection, "NULL - 5", -5).await;
    for formula in ["NULL + NULL", "NULL - NULL", "5 * NULL", "NULL / 5"] {
        assert!(
            value_at(&connection, formula, "[Time].[1997]")
                .await
                .is_null(),
            "{formula}"
        );
    }
}

/// `Ratio` is 10 in the first quarter and 4 elsewhere; `Diff` subtracts two quarters.
async fn solve_order_value(ratio: &str, diff: &str) -> ScalarValue {
    let query = format!(
        "WITH MEMBER [Measures].[Ratio] AS \
           'IIF([Time].CurrentMember.UniqueName = \"[Time].[1997].[Q1]\", 10, 4)'{ratio} \
         MEMBER [Time].[Diff] AS '[Time].[1997].[Q1] - [Time].[1997].[Q4]'{diff} \
         SELECT {{[Measures].[Ratio]}} ON COLUMNS, {{[Time].[Diff]}} ON ROWS FROM [Sales]"
    );
    sales().await.execute(&query).await.unwrap().cells[0]
        .value
        .clone()
}

#[tokio::test]
async fn highest_solve_order_is_expanded_first() {
    let number = |value: i64| ScalarValue::Number(Decimal::from(value));
    // Diff first: the ratio of each quarter is computed and then subtracted.
    let diff_first = solve_order_value(", SOLVE_ORDER = 1", ", SOLVE_ORDER = 2").await;
    assert_eq!(diff_first, number(6));
    // Ratio first: the current period is neither quarter.
    let ratio_first = solve_order_value(", SOLVE_ORDER = 2", ", SOLVE_ORDER = 1").await;
    assert_eq!(ratio_first, number(4));
    // On a tie the hierarchy that comes first in the cube wins, and Measures is always first.
    assert_eq!(solve_order_value("", "").await, number(4));
    assert_eq!(solve_order_value(", SOLVE_ORDER = -1", "").await, number(6));
}

#[tokio::test]
async fn self_referencing_members_report_recursion() {
    let connection = sales().await;
    // The second formula nests the longest chain of evaluation steps on every level.
    for formula in [
        "[Measures].[A] + 1",
        "IIF(1 = 1, Sum({[Time].[1997]}, [Measures].[A] + 1), 0)",
    ] {
        let query = format!(
            "WITH MEMBER [Measures].[A] AS '{formula}' \
             SELECT {{[Measures].[A]}} ON COLUMNS FROM [Sales]"
        );
        let error = connection.execute(&query).await.unwrap_err();
        assert!(error.to_string().contains("recursion"), "{error}");
    }
}

#[tokio::test]
async fn level_hierarchy_and_dimension_names_are_not_member_names() {
    let connection = sales().await;
    let quarter = "[Time].[1997].[Q1]";
    let all_types = "[Store Type].[All Store Types]";
    for (formula, member, expected) in [
        ("[Time].CurrentMember.Level.Name", quarter, "Quarter"),
        ("[Time].CurrentMember.Name", quarter, "Q1"),
        (
            "[Time].CurrentMember.Level.UniqueName",
            quarter,
            "[Time].[Quarter]",
        ),
        ("[Time].CurrentMember.Hierarchy.Name", quarter, "Time"),
        ("[Time].CurrentMember.Dimension.Name", quarter, "Time"),
        ("[Store Type].CurrentMember.Level.Name", all_types, "(All)"),
        ("[Store Type].Levels(0).Name", quarter, "(All)"),
        ("[Store Type].Levels(1).Name", quarter, "Store Type"),
        ("[Time].Levels(0).Name", quarter, "Year"),
        ("[Time].[Month].Name", quarter, "Month"),
        ("[Measures].Name", quarter, "Measures"),
        (
            "[Measures].CurrentMember.Level.Name",
            quarter,
            "MeasuresLevel",
        ),
    ] {
        assert_text(&connection, formula, member, expected).await;
    }
    // Ordinals count from the top level, which is the all level when there is one.
    let is_level =
        |ordinal: i64| format!("IIF([Time].CurrentMember.Level.Ordinal = {ordinal}, 1, 0)");
    let at_quarter = value_at(&connection, &is_level(1), quarter).await;
    assert_eq!(decimal_value(&at_quarter).unwrap(), Some(Decimal::ONE));
}

#[tokio::test]
async fn hierarchize_and_navigation_follow_the_loaded_order() {
    let connection = connection();
    load(
        &connection,
        "Sales",
        "Time",
        &[
            &[&["1997", "1997"]],
            &[&["1997", "Q1", "Q1"]],
            &[
                &["1997", "Q1", "1", "1"],
                &["1997", "Q1", "2", "2"],
                &["1997", "Q1", "10", "10"],
            ],
        ],
    )
    .await;
    let month = |name: &str| format!("[Time].[1997].[Q1].[{name}]");
    assert_eq!(
        row_names(
            &connection,
            "Hierarchize({[Time].[1997].[Q1].[10], [Time].[1997].[Q1].[2], \
             [Time].[1997].[Q1], [Time].[1997]})"
        )
        .await,
        [
            "[Time].[1997]".to_owned(),
            "[Time].[1997].[Q1]".to_owned(),
            month("2"),
            month("10")
        ]
    );
    assert_eq!(
        row_names(&connection, "{[Time].[1997].[Q1].[10].PrevMember}").await,
        [month("2")]
    );
}

fn members_sql(cube: &str, dimension: &str, hierarchy: usize, level: usize) -> String {
    let connection = connection();
    let cube = connection.schema.cube(cube).unwrap();
    let (dimension, _) = connection
        .schema
        .resolve_dimension(cube, dimension)
        .unwrap();
    let hierarchy = &dimension.hierarchies[hierarchy];
    let relation = hierarchy.relation.as_ref().unwrap_or(&cube.fact);
    level_members_sql(
        &connection.database,
        &standalone_relation(&connection.database, relation, "h"),
        &hierarchy.levels[..=level],
    )
    .unwrap()
}

#[tokio::test]
async fn members_are_ordered_by_typed_keys_and_ordinals() {
    assert_eq!(
        members_sql("Sales", "Time", 0, 1),
        "SELECT CAST(`members`.`k0` AS CHAR), CAST(`members`.`k1` AS CHAR), \
         CAST(`members`.`name` AS CHAR) \
         FROM (SELECT DISTINCT `h`.`the_year` AS `k0`, `h`.`quarter` AS `k1`, \
         `h`.`quarter` AS `name` FROM `time_by_day` AS `h`) AS `members` \
         ORDER BY `members`.`k0` IS NULL, `members`.`k0`, \
         `members`.`k1` IS NULL, `members`.`k1`"
    );
    // ordinalColumn
    let position = members_sql("HR", "Position", 0, 1);
    assert!(position.contains("`h`.`position_id` AS `o1`"), "{position}");
    assert!(
        position.ends_with(
            "`members`.`o1` IS NULL, `members`.`o1`, `members`.`k1` IS NULL, `members`.`k1`"
        ),
        "{position}"
    );
    // OrdinalExpression
    let customers = members_sql("Sales", "Customers", 0, 3);
    assert!(
        customers.contains("CONCAT(`h`.`fname`, ' ', `h`.`lname`) AS `o3`"),
        "{customers}"
    );
}

#[tokio::test]
async fn previous_and_next_members_cross_parents() {
    let connection = sales().await;
    for (expression, expected) in [
        (
            "[Time].[1997].[Q4].[10].PrevMember",
            "[Time].[1997].[Q1].[2]",
        ),
        (
            "[Time].[1997].[Q4].[10].NextMember",
            "[Time].[1998].[Q1].[1]",
        ),
        ("[Time].[1998].[Q1].[2].Lag(3)", "[Time].[1997].[Q1].[2]"),
        ("[Time].[1997].[Q1].[1].Lead(4)", "[Time].[1998].[Q1].[2]"),
        ("[Time].[1998].[Q1].Lag(0)", "[Time].[1998].[Q1]"),
        // Siblings still share a parent.
        (
            "[Time].[1998].[Q1].[2].FirstSibling",
            "[Time].[1998].[Q1].[1]",
        ),
        (
            "[Time].[1997].[Q1].[1].LastSibling",
            "[Time].[1997].[Q1].[2]",
        ),
        ("[Time].[1997].[Q1].[1].PrevMember", ""),
        ("[Time].[1998].NextMember", ""),
    ] {
        assert_eq!(
            row_names(&connection, &format!("{{{expression}}}")).await,
            // A null member is no element of a set.
            Some(expected)
                .filter(|name| !name.is_empty())
                .into_iter()
                .collect::<Vec<_>>(),
            "{expression}"
        );
    }
}

/// A measure that is null in 1997 Q4 and grows with the other quarters.
const SCORE: &str = "CASE [Time].CurrentMember.UniqueName \
     WHEN \"[Time].[1997].[Q1]\" THEN 1 WHEN \"[Time].[1998].[Q1]\" THEN 2 ELSE NULL END";

#[tokio::test]
async fn empty_values_sort_below_all_others() {
    let connection = sales().await;
    let (low, high, empty) = (
        "[Time].[1997].[Q1]",
        "[Time].[1998].[Q1]",
        "[Time].[1997].[Q4]",
    );
    let set = "[Time].[Quarter].Members";
    for (expression, expected) in [
        (
            format!("Order({set}, {SCORE}, BDESC)"),
            vec![high, low, empty],
        ),
        (
            format!("Order({set}, {SCORE}, BASC)"),
            vec![empty, low, high],
        ),
        (format!("TopCount({set}, 2, {SCORE})"), vec![high, low]),
        (format!("BottomCount({set}, 2, {SCORE})"), vec![empty, low]),
        (format!("TopSum({set}, 3, {SCORE})"), vec![high, low]),
    ] {
        assert_eq!(row_names(&connection, &expression).await, expected);
    }
}

#[tokio::test]
async fn division_follows_floating_point_rules() {
    let connection = sales().await;
    // The first six cases are FunctionTest.testDivide.
    for (formula, expected) in [
        ("-2 / NULL", "Infinity"),
        ("1 / NULL", "Infinity"),
        ("0 / 0", "NaN"),
        ("-3 / (2 - 2)", "-Infinity"),
        ("NULL / 1", ""),
        ("NULL / NULL", ""),
        ("1 / 0 + 5", "Infinity"),
        ("1 / 0 - 1 / 0", "NaN"),
        ("-(1 / 0)", "-Infinity"),
        ("1 / (1 / 0)", "0"),
        ("Sum({[Time].[1997], [Time].[1998]}, 1 / 0)", "Infinity"),
        ("Max({[Time].[1997], [Time].[1998]}, 1 / 0)", "Infinity"),
        // FunctionTest.testNeInfinity
        ("IIF((1 / 0) <> (1 / 0), \"yes\", \"no\")", "no"),
        ("IIF((0 / 0) = (0 / 0), \"yes\", \"no\")", "no"),
        ("IIF(1 / 0 > 1000, \"yes\", \"no\")", "yes"),
        ("IIF(0 / 0 < 1, \"yes\", \"no\")", "no"),
    ] {
        let value = value_at(&connection, formula, "[Time].[1997]").await;
        assert_eq!(value.to_string(), expected, "{formula}");
    }
}

/// SQL that a cell needs, taken from the error of the unusable connection.
async fn cell_sql(measure: &str, formula: &str) -> String {
    let connection = connection();
    for (dimension, members) in [
        ("Gender", &[&["F", "F"][..], &["M", "M"]][..]),
        ("Marital Status", &[&["M", "M"], &["S", "S"]]),
    ] {
        load(&connection, "Sales", dimension, &[members]).await;
    }
    load(&connection, "Sales", "Time", &[&[&["1997", "1997"]]]).await;
    let query = format!(
        "WITH MEMBER [Gender].[X] AS '{formula}' \
         SELECT {{{measure}}} ON COLUMNS, {{[Gender].[X]}} ON ROWS FROM [Sales]"
    );
    let error = connection.execute(&query).await.unwrap_err().to_string();
    let (_, sql) = error.split_once("SQL: ").expect(&error);
    sql.to_owned()
}

#[tokio::test]
async fn aggregate_counts_the_union_of_its_members() {
    let genders = "Aggregate({[Gender].[F], [Gender].[M], [Gender].[F]})";
    let sql = cell_sql("[Measures].[Customer Count]", genders).await;
    assert!(sql.contains("COUNT(DISTINCT `f`.`customer_id`)"), "{sql}");
    assert!(
        sql.contains("((`d1`.`gender` = 'F') OR (`d1`.`gender` = 'M'))")
            || sql.contains("((`d2`.`gender` = 'F') OR (`d2`.`gender` = 'M'))"),
        "{sql}"
    );
    assert!(sql.contains("`the_year` = '1997'"), "{sql}");

    let pairs = "Aggregate({[Gender].[F]} * {[Marital Status].[M]})";
    let sql = cell_sql("[Measures].[Sales Count]", pairs).await;
    assert!(
        sql.contains("`gender` = 'F' AND ") && sql.contains("`marital_status` = 'M')"),
        "{sql}"
    );

    // The all member covers every fact, so no condition on gender is left.
    let all = "Aggregate({[Gender].[All Gender], [Gender].[F]})";
    let sql = cell_sql("[Measures].[Customer Count]", all).await;
    assert!(!sql.contains("`gender` ="), "{sql}");
}

#[tokio::test]
async fn cells_without_facts_are_empty_for_counts_too() {
    let sql = cell_sql("[Measures].[Sales Count]", "([Gender].[F])").await;
    assert!(sql.contains("COUNT(`f`.`product_id`)"), "{sql}");
    assert!(sql.ends_with(" HAVING COUNT(*) > 0"), "{sql}");
}

/// Expected values come from `AggregationOnDistinctCountMeasuresTest`.
#[tokio::test]
#[ignore = "requires a loaded FoodMart MySQL database in MONDRIAN_TEST_MYSQL_URL"]
async fn distinct_counts_match_java_on_foodmart() {
    let url = std::env::var("MONDRIAN_TEST_MYSQL_URL").expect("MONDRIAN_TEST_MYSQL_URL");
    let catalog = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../demo/FoodMart.xml");
    let connection = Connection::connect(ConnectionConfig::new(url, catalog))
        .await
        .unwrap();
    for (set, expected) in [
        ("{([Gender].DefaultMember, [Store].DefaultMember)}", 5581),
        ("{[Gender].[Gender].Members}", 5581),
        ("{[Gender].[Gender].Members} * {[Store].[USA].[CA]}", 2716),
        ("{[Gender].[M]} * {[Store].[USA].[CA]}", 1389),
        ("{[Store].[USA].[CA], [Store].[USA].[WA]}", 4544),
    ] {
        let result = connection
            .execute(&format!(
                "WITH MEMBER [Gender].[X] AS 'Aggregate({set})', SOLVE_ORDER = 100 \
                 SELECT {{[Gender].[X]}} ON COLUMNS, {{[Measures].[Customer Count]}} ON ROWS \
                 FROM [Sales]"
            ))
            .await
            .unwrap();
        assert_eq!(
            result.cells[0].value,
            ScalarValue::Integer(expected),
            "{set}"
        );
    }
    // Mexico and Canada have no sales in 1997.
    let countries = connection
        .execute(
            "SELECT {[Measures].[Sales Count]} ON COLUMNS, \
             NON EMPTY [Store].[Store Country].Members ON ROWS FROM [Sales]",
        )
        .await
        .unwrap();
    assert_eq!(countries.axes[1].positions.len(), 1);
}

/// Checks `Descendants(arguments)`; members are written without `[Time].`, separated by spaces.
async fn assert_descendants(connection: &Connection, arguments: &str, expected: &str) {
    let rows = row_names(connection, &format!("Descendants({arguments})")).await;
    let rows = rows
        .iter()
        .map(|name| name.replace("[Time].", "").replace(['[', ']'], ""))
        .collect::<Vec<_>>();
    assert_eq!(rows.join(" "), expected, "Descendants({arguments})");
}

const YEAR_1997: &str = "1997 1997.Q1 1997.Q1.1 1997.Q1.2 1997.Q4 1997.Q4.10";
const MONTHS_1997: &str = "1997.Q1.1 1997.Q1.2 1997.Q4.10";

#[tokio::test]
async fn descendants_support_every_flag_by_level() {
    let connection = sales().await;
    let quarters = "1997.Q1 1997.Q4";
    for (flag, expected) in [
        ("SELF", quarters.to_owned()),
        ("bEfOrE", "1997".to_owned()),
        ("AFTER", MONTHS_1997.to_owned()),
        ("Self_and_Before", format!("1997 {quarters}")),
        ("BEFORE_AND_AFTER", format!("1997 {MONTHS_1997}")),
        // Parents come before their children, not level by level.
        ("SELF_AND_AFTER", YEAR_1997["1997 ".len()..].to_owned()),
        ("SELF_BEFORE_AFTER", YEAR_1997.to_owned()),
        ("LEAVES", quarters.to_owned()),
    ] {
        let arguments = format!("[Time].[1997], [Time].[Quarter], {flag}");
        assert_descendants(&connection, &arguments, &expected).await;
    }
    for (arguments, expected) in [
        ("[Time].[1997], [Time].[Month]", MONTHS_1997),
        ("[Time].[1997], [Time].[Month], AFTER", ""),
        ("[Time].[1997], [Time].[Year], LEAVES", "1997"),
        ("[Time].[1997], [Time].[Month], LEAVES", MONTHS_1997),
        // The level lies above the member.
        ("[Time].[1997].[Q1], [Time].[Year]", ""),
        (
            "[Time].[1997].[Q1], [Time].[Year], AFTER",
            "1997.Q1 1997.Q1.1 1997.Q1.2",
        ),
        // Levels given by an expression.
        ("[Time].[1997], [Time].[1998].[Q1].Level", quarters),
        ("[Time].[1997], [Time].Levels(2)", MONTHS_1997),
    ] {
        assert_descendants(&connection, arguments, expected).await;
    }
}

#[tokio::test]
async fn descendants_without_a_level_return_the_whole_subtree() {
    let connection = sales().await;
    assert_descendants(&connection, "[Time].[1997]", YEAR_1997).await;
    assert_descendants(&connection, "[Time].[1998].[Q1].[2]", "1998.Q1.2").await;
    assert_eq!(
        row_names(&connection, "Descendants([Store Type].[All Store Types])").await,
        [
            "[Store Type].[All Store Types]",
            "[Store Type].[Small Grocery]",
            "[Store Type].[Supermarket]"
        ]
    );
}

#[tokio::test]
async fn descendants_take_a_number_as_depth_below_the_member() {
    let connection = sales().await;
    // The expectations follow FunctionTest.testDescendantsM* and testDescendantsMNLeaves.
    for (arguments, expected) in [
        ("[Time].[1997], 0", "1997"),
        ("[Time].[1997], 2", MONTHS_1997),
        ("[Time].[1997].[Q1], 1", "1997.Q1.1 1997.Q1.2"),
        ("[Time].[1997], 10000, SELF", ""),
        (
            "[Time].[1997], 1, BEFORE_AND_AFTER",
            "1997 1997.Q1.1 1997.Q1.2 1997.Q4.10",
        ),
        ("[Time].[1997], 2, LEAVES", MONTHS_1997),
        ("[Time].[1997], 10000, LEAVES", MONTHS_1997),
        ("[Time].[1997].[Q1].[2], 0, LEAVES", "1997.Q1.2"),
        ("[Time].[1997].[Q1].[2], 100, LEAVES", "1997.Q1.2"),
        ("[Time].[1997].[Q1], -1, LEAVES", "1997.Q1.1 1997.Q1.2"),
        ("[Time].[1997].[Q1], 0, LEAVES", "1997.Q1.1 1997.Q1.2"),
    ] {
        assert_descendants(&connection, arguments, expected).await;
    }
}

#[tokio::test]
async fn descendants_reject_unknown_flags_and_foreign_levels() {
    let connection = sales().await;
    for (arguments, message) in [
        ("[Time].[1997], [Time].[Month], SIDEWAYS", "flag"),
        ("[Time].[1997], [Store Type].[Store Type]", "not found"),
    ] {
        let query = format!("SELECT Descendants({arguments}) ON COLUMNS FROM [Sales]");
        let error = connection.execute(&query).await.unwrap_err();
        assert!(error.to_string().contains(message), "{arguments}: {error}");
    }
}

#[tokio::test]
async fn order_sorts_siblings_and_keeps_parents_first() {
    let connection = sales().await;
    // Values: 1997 = 10, 1998 = 20; within 1997 Q1 = 2, Q4 = 1; 1998.Q1 = 0.
    let value = "CASE [Time].CurrentMember.UniqueName \
        WHEN \"[Time].[1997]\" THEN 10 WHEN \"[Time].[1998]\" THEN 20 \
        WHEN \"[Time].[1997].[Q1]\" THEN 2 WHEN \"[Time].[1997].[Q4]\" THEN 1 ELSE 0 END";
    let set = "{[Time].[1997].[Q1], [Time].[1998].[Q1], [Time].[1998], [Time].[1997].[Q4], \
        [Time].[1997]}";
    let (y7, y8) = ("[Time].[1997]", "[Time].[1998]");
    let (q71, q74, q81) = (
        "[Time].[1997].[Q1]",
        "[Time].[1997].[Q4]",
        "[Time].[1998].[Q1]",
    );
    for (flag, expected) in [
        (", DESC", [y8, q81, y7, q71, q74]),
        (", ASC", [y7, q74, q71, y8, q81]),
        ("", [y7, q74, q71, y8, q81]),
        (", BDESC", [y8, y7, q71, q74, q81]),
    ] {
        let rows = row_names(&connection, &format!("Order({set}, {value}{flag})")).await;
        assert_eq!(rows, expected, "{flag}");
    }
    // The years are not in the set, but their values still order the quarters.
    let quarters = format!("Order([Time].[Quarter].Members, {value}, DESC)");
    assert_eq!(row_names(&connection, &quarters).await, [q81, q71, q74]);
    // Equal values keep the hierarchical order in both directions.
    let equal = "Order([Time].[Quarter].Members, 1, DESC)";
    assert_eq!(row_names(&connection, equal).await, [q71, q74, q81]);
}

#[tokio::test]
async fn parent_siblings_and_ancestor_reach_the_all_member() {
    let connection = sales().await;
    let all = "[Store Type].[All Store Types]";
    for (expression, expected) in [
        ("[Store Type].[Supermarket].Parent", all),
        ("[Store Type].[All Store Types].FirstSibling", all),
        ("[Store Type].[All Store Types].LastSibling", all),
        ("[Store Type].[All Store Types].Parent", ""),
        ("[Store Type].[All Store Types].PrevMember", ""),
        ("Ancestor([Store Type].[Supermarket], 1)", all),
        (
            "Ancestor([Store Type].[Supermarket], 0)",
            "[Store Type].[Supermarket]",
        ),
        ("Ancestor([Store Type].[Supermarket], 2)", ""),
        (
            "Ancestor([Store Type].[Supermarket], [Store Type].Levels(0))",
            all,
        ),
        (
            "Ancestor([Time].[1997].[Q1].[2], [Time].[Year])",
            "[Time].[1997]",
        ),
        ("Ancestor([Time].[1997].[Q1].[2], 1)", "[Time].[1997].[Q1]"),
        // Time has no all member.
        ("[Time].[1997].Parent", ""),
        ("Ancestor([Time].[1997], [Time].[Month])", ""),
    ] {
        assert_eq!(
            row_names(&connection, &format!("{{{expression}}}")).await,
            // A null member is no element of a set.
            Some(expected)
                .filter(|name| !name.is_empty())
                .into_iter()
                .collect::<Vec<_>>(),
            "{expression}"
        );
    }
}

/// Formatted value of `[Measures].[F]`, which the `with` clause must define.
async fn formatted(connection: &Connection, with: &str, row: &str) -> String {
    let query =
        format!("WITH {with} SELECT {{[Measures].[F]}} ON COLUMNS, {{{row}}} ON ROWS FROM [Sales]");
    let result = connection
        .execute(&query)
        .await
        .unwrap_or_else(|error| panic!("{with}: {error}"));
    result.cells[0].formatted_value.clone()
}

#[tokio::test]
async fn calculated_measures_inherit_formats() {
    let connection = sales().await;
    let year = "[Time].[1997]";
    let money = "MEMBER [Measures].[M] AS '1234.5', FORMAT_STRING = '$#,##0.00' ";
    for (with, expected) in [
        // Without any format the cell uses Standard.
        (
            "MEMBER [Measures].[F] AS '1234567.8'".to_owned(),
            "1,234,568",
        ),
        (
            format!("{money} MEMBER [Measures].[F] AS '[Measures].[M]'"),
            "$1,234.50",
        ),
        (
            format!("{money} MEMBER measures.f AS 'measures.m * 2'"),
            "$2,469.00",
        ),
        // BasicQueryTest.testFormatInheritanceUseSecondIfFirstHasNoFormat
        (
            "MEMBER [Measures].[A] AS '10' \
             MEMBER [Measures].[B] AS '20', FORMAT_STRING = '$##.###.00' \
             MEMBER [Measures].[F] AS '[Measures].[A] + [Measures].[B]'"
                .to_owned(),
            "$30.00",
        ),
        // The first measure in the formula decides, even in the condition.
        (
            format!(
                "{money} MEMBER [Measures].[F] AS 'IIF([Measures].[M] > 1, 7, [Measures].[Unit Sales])'"
            ),
            "$7.00",
        ),
        // BasicQueryTest.testFormatStringAppliedToStringValue
        (
            "MEMBER [Measures].[F] AS '23', FORMAT_STRING = '|<|arrow=\"up\"'".to_owned(),
            "|23|arrow=up",
        ),
        (
            "MEMBER [Measures].[F] AS '1 / 0', FORMAT_STRING = '0.00'".to_owned(),
            "Infinity",
        ),
        (
            "MEMBER [Measures].[F] AS 'NULL', FORMAT_STRING = '0;;;none'".to_owned(),
            "none",
        ),
    ] {
        assert_eq!(
            formatted(&connection, &with, year).await,
            expected,
            "{with}"
        );
    }
}

#[tokio::test]
async fn the_highest_solve_order_with_a_format_wins() {
    let connection = sales().await;
    let measure = "MEMBER [Measures].[F] AS '5', FORMAT_STRING = '0.0', SOLVE_ORDER = 1 ";
    let period = |properties: &str| format!("{measure} MEMBER [Time].[P] AS '7'{properties}");
    let row = "[Time].[P]";
    let higher = period(", SOLVE_ORDER = 2, FORMAT_STRING = '0.00'");
    assert_eq!(formatted(&connection, &higher, row).await, "7.00");
    // Without a format of its own the period does not hide that of the measure.
    let unformatted = period(", SOLVE_ORDER = 2");
    assert_eq!(formatted(&connection, &unformatted, row).await, "7.0");
    let lower = period(", SOLVE_ORDER = 0, FORMAT_STRING = '0.00'");
    assert_eq!(formatted(&connection, &lower, row).await, "5.0");
}

/// Expected values come from `BasicQueryTest`, `TestCalculatedMembers` and `FunctionTest`.
#[tokio::test]
#[ignore = "requires a loaded FoodMart MySQL database in MONDRIAN_TEST_MYSQL_URL"]
async fn formats_and_order_match_java_on_foodmart() {
    let url = std::env::var("MONDRIAN_TEST_MYSQL_URL").expect("MONDRIAN_TEST_MYSQL_URL");
    let catalog = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../demo/FoodMart.xml");
    let connection = Connection::connect(ConnectionConfig::new(url, catalog))
        .await
        .unwrap();
    for (query, expected) in [
        (
            "WITH MEMBER measures.foo AS 'measures.bar' MEMBER measures.bar AS 'measures.profit' \
             SELECT {measures.foo} ON 0 FROM sales",
            vec!["$339,610.90"],
        ),
        (
            "WITH MEMBER measures.foo AS 'measures.bar' MEMBER measures.bar AS \
             'iif(measures.profit > 3000, measures.[unit sales], measures.[Customer Count])' \
             SELECT {[Store].[All Stores].[USA].[WA].children} ON 0 FROM sales WHERE measures.foo",
            vec![
                "$190.00",
                "$24,576.00",
                "$25,011.00",
                "$23,591.00",
                "$35,257.00",
                "$96.00",
                "$11,491.00",
            ],
        ),
        (
            "WITH MEMBER measures.foo AS '13+31*measures.[Unit Sales]/iif(measures.profit>0,\
             measures.profit,measures.[Customer Count])' \
             SELECT {[Store].[All Stores].[USA].[CA].children} ON 0 FROM sales WHERE measures.foo",
            vec!["13", "37", "37", "37", "38"],
        ),
        (
            "WITH MEMBER [Customers].[Highly Profitable States] AS \
             'SUM(FILTER([Customers].[USA].children,([Measures].[Profit] > 90000)))' \
             MEMBER [Customers].[Plain States] AS 'SUM([Customers].[USA].children)', \
             SOLVE_ORDER = 5, FORMAT_STRING='#,###' \
             SELECT {[Measures].[Store Sales], [Measures].[Profit]} ON COLUMNS, \
             UNION([Customers].[USA].children,{[Customers].[Highly Profitable States],\
             [Customers].[Plain States]}) ON ROWS FROM [Sales]",
            vec![
                "159,167.84",
                "$95,637.41",
                "142,277.07",
                "$85,504.57",
                "263,793.22",
                "$158,468.91",
                "422,961.06",
                "$254,106.33",
                "565,238",
                "339,611",
            ],
        ),
    ] {
        let result = connection
            .execute(query)
            .await
            .unwrap_or_else(|error| panic!("{query}: {error}"));
        let cells = result
            .cells
            .iter()
            .map(|cell| cell.formatted_value.as_str());
        assert_eq!(cells.collect::<Vec<_>>(), expected, "{query}");
    }

    let products = "{[Product].[All Products], [Product].[Food], [Product].[Drink], \
        [Product].[Non-Consumable], [Product].[Food].[Eggs], [Product].[Drink].[Dairy]}";
    let sorted = "All Products|Food|Food.Eggs|Non-Consumable|Drink|Drink.Dairy";
    let single = row_names(
        &connection,
        &format!("Order({products}, [Measures].[Unit Sales], DESC)"),
    )
    .await;
    let strip = |name: &String| name.replace("[Product].", "").replace(['[', ']'], "");
    let single = single.iter().map(strip).collect::<Vec<_>>();
    assert_eq!(single.join("|"), sorted);
    let years = row_names(
        &connection,
        "Order({[Time].[Year].Members}, [Measures].[Unit Sales])",
    );
    assert_eq!(years.await, ["[Time].[1998]", "[Time].[1997]"]);
}

#[tokio::test]
async fn ranges_handle_the_all_member_null_ends_and_reversed_ends() {
    let connection = sales().await;
    for (set, expected) in [
        // The all level holds one member.
        (
            "{[Store Type] : [Store Type]}",
            vec!["[Store Type].[All Store Types]"],
        ),
        // A null end makes the range empty.
        ("{[Time].[1997] : [Time].[1998].NextMember}", vec![]),
        ("{[Time].[1997].PrevMember : [Time].[1998]}", vec![]),
        // Ends given backwards still list the members in hierarchy order.
        (
            "{[Time].[1997].[Q4] : [Time].[1997].[Q1]}",
            vec!["[Time].[1997].[Q1]", "[Time].[1997].[Q4]"],
        ),
    ] {
        assert_eq!(row_names(&connection, set).await, expected, "{set}");
    }
}

#[tokio::test]
async fn queries_reject_a_hierarchy_used_twice() {
    let connection = sales().await;
    for (mdx, message) in [
        (
            "SELECT {[Time].[1997]} ON COLUMNS, {[Time].[1998]} ON ROWS FROM [Sales]",
            "Hierarchy '[Time]' appears in more than one independent axis.",
        ),
        (
            "SELECT {([Time].[1997], [Time].[1998])} ON COLUMNS FROM [Sales]",
            "Tuple contains more than one member of hierarchy '[Time]'.",
        ),
        (
            "SELECT {[Time].[1997], [Store Type].[Supermarket]} ON COLUMNS FROM [Sales]",
            "All arguments to function '{}' must have same hierarchy.",
        ),
    ] {
        let error = connection.execute(mdx).await.unwrap_err().to_string();
        assert!(error.contains(message), "{mdx}: {error}");
    }
}
