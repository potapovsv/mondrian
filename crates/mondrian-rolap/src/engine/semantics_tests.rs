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
    let error = sales()
        .await
        .execute(
            "WITH MEMBER [Measures].[A] AS '[Measures].[A] + 1' \
             SELECT {[Measures].[A]} ON COLUMNS FROM [Sales]",
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("recursion"), "{error}");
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
