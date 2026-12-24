use crate::database::{Database, quote_literal};
use crate::model::EvalMember;
use mondrian::{Error, Result};
use mondrian_schema::{Hierarchy, Level, Measure, Relation};
use std::collections::HashMap;

pub(crate) struct RelationSql {
    pub from: String,
    pub aliases: HashMap<String, String>,
}

pub(crate) fn standalone_relation(
    database: &Database,
    relation: &Relation,
    prefix: &str,
) -> RelationSql {
    let mut aliases = HashMap::new();
    let from = relation_sql(database, relation, prefix, &mut aliases);
    RelationSql { from, aliases }
}

fn relation_sql(
    database: &Database,
    relation: &Relation,
    prefix: &str,
    aliases: &mut HashMap<String, String>,
) -> String {
    match relation {
        Relation::Table(table) => {
            let alias = table.alias.clone().unwrap_or_else(|| {
                if aliases.contains_key(&table.name) {
                    format!("{prefix}_{}", aliases.len())
                } else {
                    prefix.to_owned()
                }
            });
            aliases.insert(table.name.clone(), alias.clone());
            let qualified = table
                .schema
                .as_ref()
                .map(|schema| {
                    format!(
                        "{}.{}",
                        database.quote_identifier(schema),
                        database.quote_identifier(&table.name)
                    )
                })
                .unwrap_or_else(|| database.quote_identifier(&table.name));
            format!("{qualified} AS {}", database.quote_identifier(&alias))
        }
        Relation::Join(join) => {
            let left_prefix = format!("{prefix}_l");
            let right_prefix = format!("{prefix}_r");
            let left = relation_sql(database, &join.left, &left_prefix, aliases);
            let right = relation_sql(database, &join.right, &right_prefix, aliases);
            let left_alias = join
                .left_alias
                .clone()
                .or_else(|| aliases.get(&join.left.tables()[0].name).cloned())
                .unwrap_or(left_prefix);
            let right_alias = join
                .right_alias
                .clone()
                .or_else(|| aliases.get(&join.right.tables()[0].name).cloned())
                .unwrap_or(right_prefix);
            format!(
                "({left} JOIN {right} ON {} = {})",
                qualified_column(database, &left_alias, &join.left_key),
                qualified_column(database, &right_alias, &join.right_key)
            )
        }
    }
}

pub(crate) fn qualified_column(database: &Database, table: &str, column: &str) -> String {
    format!(
        "{}.{}",
        database.quote_identifier(table),
        database.quote_identifier(column)
    )
}

fn level_alias<'a>(
    level: &Level,
    aliases: &'a HashMap<String, String>,
    fact_alias: Option<&'a str>,
) -> Result<&'a str> {
    level
        .table
        .as_ref()
        .and_then(|table| aliases.get(table))
        .map(String::as_str)
        .or(fact_alias)
        .or_else(|| aliases.values().next().map(String::as_str))
        .ok_or_else(|| Error::Schema(format!("cannot resolve table for level '{}'", level.name)))
}

pub(crate) fn level_expression(
    database: &Database,
    level: &Level,
    aliases: &HashMap<String, String>,
    fact_alias: Option<&str>,
) -> Result<String> {
    if let Some(expression) = &level.name_expression {
        if let Some(sql) = expression.for_dialect(database.dialect()) {
            return Ok(rewrite_table_aliases(database, sql, aliases));
        }
    }
    let column = level.name_column.as_deref().unwrap_or(&level.column);
    if column.is_empty() {
        return Err(Error::Schema(format!(
            "level '{}' has no column",
            level.name
        )));
    }
    let alias = level_alias(level, aliases, fact_alias)?;
    Ok(qualified_column(database, alias, column))
}

pub(crate) fn level_key_expression(
    database: &Database,
    level: &Level,
    aliases: &HashMap<String, String>,
    fact_alias: Option<&str>,
) -> Result<String> {
    let alias = level_alias(level, aliases, fact_alias)?;
    Ok(qualified_column(database, alias, &level.column))
}

/// The expression that orders the members of `level`, if it differs from the key.
pub(crate) fn level_ordinal_expression(
    database: &Database,
    level: &Level,
    aliases: &HashMap<String, String>,
) -> Result<Option<String>> {
    if let Some(sql) = level
        .ordinal_expression
        .as_ref()
        .and_then(|expression| expression.for_dialect(database.dialect()))
    {
        return Ok(Some(rewrite_table_aliases(database, sql, aliases)));
    }
    level
        .ordinal_column
        .as_deref()
        .filter(|column| !column.is_empty())
        .map(|column| {
            level_alias(level, aliases, None).map(|alias| qualified_column(database, alias, column))
        })
        .transpose()
}

pub(crate) fn measure_expression(
    database: &Database,
    measure: &Measure,
    fact_aliases: &HashMap<String, String>,
) -> Result<String> {
    if let Some(expression) = &measure.expression {
        return expression
            .for_dialect(database.dialect())
            .map(|sql| {
                let mut rewritten = rewrite_table_aliases(database, sql, fact_aliases);
                for (table, alias) in fact_aliases {
                    rewritten = rewritten.replace(
                        &format!("{table}."),
                        &format!("{}.", database.quote_identifier(alias)),
                    );
                }
                rewritten
            })
            .ok_or_else(|| {
                Error::Unsupported(format!(
                    "measure '{}' has no {} or generic SQL expression",
                    measure.name,
                    database.dialect()
                ))
            });
    }
    measure
        .column
        .as_ref()
        .map(|column| qualified_column(database, "f", column))
        .ok_or_else(|| {
            Error::Schema(format!(
                "measure '{}' has neither column nor expression",
                measure.name
            ))
        })
}

pub(crate) fn aggregate(measure: &Measure, expression: &str) -> Result<String> {
    let aggregator = measure.aggregator.to_ascii_lowercase();
    Ok(match aggregator.as_str() {
        "sum" => format!("SUM({expression})"),
        "count" => format!("COUNT({expression})"),
        "distinct-count" | "distinct count" | "distinct_count" => {
            format!("COUNT(DISTINCT {expression})")
        }
        "avg" => format!("AVG({expression})"),
        "min" => format!("MIN({expression})"),
        "max" => format!("MAX({expression})"),
        _ => {
            return Err(Error::Unsupported(format!(
                "measure aggregator '{aggregator}'"
            )));
        }
    })
}

pub(crate) fn member_predicates(
    database: &Database,
    member: &EvalMember,
    hierarchy: &Hierarchy,
    aliases: &HashMap<String, String>,
) -> Result<Vec<String>> {
    let Some(level_index) = member.level_index else {
        return Ok(Vec::new());
    };
    let mut predicates = Vec::new();
    for (index, level) in hierarchy.levels.iter().take(level_index + 1).enumerate() {
        let key = if index == level_index {
            member.key.as_ref()
        } else {
            member.parent_keys.get(index)
        };
        if let Some(key) = key {
            let expression = level_key_expression(database, level, aliases, None)?;
            predicates.push(format!("{expression} = {}", quote_literal(key)));
        }
    }
    Ok(predicates)
}

fn rewrite_table_aliases(
    database: &Database,
    sql: &str,
    aliases: &HashMap<String, String>,
) -> String {
    let mut result = sql.to_owned();
    for (table, alias) in aliases {
        let quoted = database.quote_identifier(table);
        result = result.replace(
            &format!("{quoted}."),
            &format!("{}.", database.quote_identifier(alias)),
        );
    }
    result
}
