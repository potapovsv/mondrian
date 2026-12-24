use crate::{Result, SqlDialect, SqlError};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug)]
struct SelectItem {
    expression: String,
    alias: Option<String>,
}

#[derive(Clone, Debug)]
struct ClauseList {
    items: Vec<String>,
    allow_duplicates: bool,
}

impl ClauseList {
    fn new(allow_duplicates: bool) -> Self {
        Self {
            items: Vec::new(),
            allow_duplicates,
        }
    }

    fn push(&mut self, expression: String) -> bool {
        if self.allow_duplicates || !self.items.contains(&expression) {
            self.items.push(expression);
            true
        } else {
            false
        }
    }

    fn insert(&mut self, index: usize, expression: String) -> bool {
        if self.allow_duplicates || !self.items.contains(&expression) {
            self.items.insert(index, expression);
            true
        } else {
            false
        }
    }

    fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

pub struct SqlQuery<'d> {
    dialect: &'d dyn SqlDialect,
    formatted: bool,
    distinct: bool,
    select: Vec<SelectItem>,
    from: Vec<String>,
    from_aliases: BTreeSet<String>,
    where_clause: ClauseList,
    group_by: ClauseList,
    having: ClauseList,
    order_by: ClauseList,
    grouping_sets: Vec<ClauseList>,
    grouping_functions: ClauseList,
    row_limit: Option<u64>,
    allow_hints: bool,
    column_aliases: BTreeMap<String, Option<String>>,
}

impl<'d> SqlQuery<'d> {
    pub fn new(dialect: &'d dyn SqlDialect) -> Self {
        Self::with_formatting(dialect, false)
    }

    pub fn with_formatting(dialect: &'d dyn SqlDialect, formatted: bool) -> Self {
        Self {
            dialect,
            formatted,
            distinct: false,
            select: Vec::new(),
            from: Vec::new(),
            from_aliases: BTreeSet::new(),
            where_clause: ClauseList::new(false),
            group_by: ClauseList::new(false),
            having: ClauseList::new(false),
            order_by: ClauseList::new(false),
            grouping_sets: Vec::new(),
            grouping_functions: ClauseList::new(false),
            row_limit: None,
            allow_hints: false,
            column_aliases: BTreeMap::new(),
        }
    }

    pub fn dialect(&self) -> &'d dyn SqlDialect {
        self.dialect
    }

    pub fn clone_empty(&self) -> Self {
        Self::with_formatting(self.dialect, self.formatted)
    }

    pub fn set_distinct(&mut self, distinct: bool) -> &mut Self {
        self.distinct = distinct;
        self
    }

    pub fn set_allow_hints(&mut self, allow_hints: bool) -> &mut Self {
        self.allow_hints = allow_hints;
        self
    }

    pub fn next_column_alias(&self) -> String {
        format!("c{}", self.select.len())
    }

    pub fn select_list_size(&self) -> usize {
        self.select.len()
    }

    pub fn alias(&self, expression: &str) -> Option<&str> {
        self.column_aliases
            .get(expression)
            .and_then(|alias| alias.as_deref())
    }

    pub fn add_select(&mut self, expression: impl Into<String>) -> Result<Option<String>> {
        let expression = expression.into();
        validate_expression("SELECT", &expression)?;
        let alias = if self.dialect.name() == "derby" {
            None
        } else {
            Some(self.next_column_alias())
        };
        self.push_select(expression, alias.clone());
        Ok(alias)
    }

    pub fn add_select_as(&mut self, expression: impl Into<String>, alias: &str) -> Result<String> {
        let expression = expression.into();
        validate_expression("SELECT", &expression)?;
        self.dialect.quote_identifier(alias)?;
        let alias = alias.to_owned();
        self.push_select(expression, Some(alias.clone()));
        Ok(alias)
    }

    pub fn add_select_without_alias(&mut self, expression: impl Into<String>) -> Result<&mut Self> {
        let expression = expression.into();
        validate_expression("SELECT", &expression)?;
        self.push_select(expression, None);
        Ok(self)
    }

    fn push_select(&mut self, expression: String, alias: Option<String>) {
        self.select.push(SelectItem {
            expression: expression.clone(),
            alias: alias.clone(),
        });
        self.column_aliases.insert(expression, alias);
    }

    pub fn add_select_group_by(&mut self, expression: impl Into<String>) -> Result<Option<String>> {
        let expression = expression.into();
        let alias = self.add_select(expression.clone())?;
        if self.dialect.requires_group_by_alias() {
            if let Some(alias) = &alias {
                let quoted = self.dialect.quote_identifier(alias)?;
                self.add_group_by(quoted)?;
            }
        } else {
            self.add_group_by(expression)?;
        }
        Ok(alias)
    }

    pub fn add_from_table(
        &mut self,
        schema: Option<&str>,
        name: &str,
        alias: Option<&str>,
        fail_if_exists: bool,
    ) -> Result<bool> {
        self.add_from_table_with_hints(schema, name, alias, &BTreeMap::new(), fail_if_exists)
    }

    pub fn add_from_table_with_hints(
        &mut self,
        schema: Option<&str>,
        name: &str,
        alias: Option<&str>,
        hints: &BTreeMap<String, String>,
        fail_if_exists: bool,
    ) -> Result<bool> {
        if self.has_from_alias(alias)? {
            return self.duplicate_alias(alias, fail_if_exists);
        }

        let names = schema.map_or_else(|| vec![name], |schema| vec![schema, name]);
        let mut from = self.dialect.quote_qualified_identifier(&names)?;
        if let Some(alias) = alias {
            if self.dialect.allows_as() {
                from.push_str(" as ");
            } else {
                from.push(' ');
            }
            from.push_str(&self.dialect.quote_identifier(alias)?);
        }
        if self.allow_hints {
            for (hint, value) in hints {
                if let Some(rendered) = self.dialect.table_hint(hint, value)? {
                    from.push_str(&rendered);
                }
            }
        }
        self.from.push(from);
        if let Some(alias) = alias {
            self.from_aliases.insert(alias.to_owned());
        }
        Ok(true)
    }

    pub fn add_from_query(
        &mut self,
        query: &str,
        alias: Option<&str>,
        fail_if_exists: bool,
    ) -> Result<bool> {
        validate_expression("FROM subquery", query)?;
        if !self.dialect.allows_from_query() {
            return Err(SqlError::Unsupported {
                dialect: self.dialect.name(),
                feature: "subqueries in FROM",
            });
        }
        if alias.is_none() && self.dialect.requires_alias_for_from_query() {
            return Err(SqlError::MissingFromAlias);
        }
        if self.has_from_alias(alias)? {
            return self.duplicate_alias(alias, fail_if_exists);
        }

        let mut from = format!("({query})");
        if let Some(alias) = alias {
            if self.dialect.allows_as() {
                from.push_str(" as ");
            } else {
                from.push(' ');
            }
            from.push_str(&self.dialect.quote_identifier(alias)?);
        }
        self.from.push(from);
        if let Some(alias) = alias {
            self.from_aliases.insert(alias.to_owned());
        }
        Ok(true)
    }

    pub fn add_from_sql_query(
        &mut self,
        query: &SqlQuery<'_>,
        alias: Option<&str>,
        fail_if_exists: bool,
    ) -> Result<bool> {
        self.add_from_query(&query.to_sql()?, alias, fail_if_exists)
    }

    pub fn add_from_expression(&mut self, expression: impl Into<String>) -> Result<&mut Self> {
        let expression = expression.into();
        validate_expression("FROM", &expression)?;
        self.from.push(expression);
        Ok(self)
    }

    fn has_from_alias(&self, alias: Option<&str>) -> Result<bool> {
        match alias {
            Some(alias) => {
                self.dialect.quote_identifier(alias)?;
                Ok(self.from_aliases.contains(alias))
            }
            None => Ok(false),
        }
    }

    fn duplicate_alias(&self, alias: Option<&str>, fail_if_exists: bool) -> Result<bool> {
        if fail_if_exists {
            Err(SqlError::DuplicateAlias(
                alias.expect("checked alias").to_owned(),
            ))
        } else {
            Ok(false)
        }
    }

    pub fn add_where(&mut self, expression: impl Into<String>) -> Result<bool> {
        add_clause(&mut self.where_clause, "WHERE", expression.into())
    }

    pub fn add_group_by(&mut self, expression: impl Into<String>) -> Result<bool> {
        add_clause(&mut self.group_by, "GROUP BY", expression.into())
    }

    pub fn add_having(&mut self, expression: impl Into<String>) -> Result<bool> {
        add_clause(&mut self.having, "HAVING", expression.into())
    }

    pub fn add_order_by(
        &mut self,
        expression: &str,
        alias: Option<&str>,
        ascending: bool,
        prepend: bool,
        nullable: bool,
        collate_nulls_last: bool,
    ) -> Result<bool> {
        validate_expression("ORDER BY", expression)?;
        let expression = if self.dialect.requires_order_by_alias() && alias.is_some() {
            self.dialect
                .quote_identifier(alias.expect("checked alias"))?
        } else {
            expression.to_owned()
        };
        let item =
            self.dialect
                .generate_order_item(&expression, nullable, ascending, collate_nulls_last);
        Ok(if prepend {
            self.order_by.insert(0, item)
        } else {
            self.order_by.push(item)
        })
    }

    pub fn add_grouping_set<I, S>(&mut self, columns: I) -> Result<&mut Self>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        if !self.dialect.supports_grouping_sets() {
            return Err(SqlError::Unsupported {
                dialect: self.dialect.name(),
                feature: "GROUPING SETS",
            });
        }
        let mut grouping_set = ClauseList::new(false);
        for column in columns {
            let column = column.into();
            validate_expression("GROUPING SETS", &column)?;
            grouping_set.push(column);
        }
        self.grouping_sets.push(grouping_set);
        Ok(self)
    }

    pub fn add_grouping_function(&mut self, column: impl Into<String>) -> Result<bool> {
        add_clause(
            &mut self.grouping_functions,
            "GROUPING function",
            column.into(),
        )
    }

    pub fn add_row_limit(&mut self, max_rows: u64) -> &mut Self {
        self.row_limit = Some(max_rows);
        self
    }

    pub fn to_sql(&self) -> Result<String> {
        self.to_sql_with_prefix("")
    }

    pub fn to_sql_with_prefix(&self, prefix: &str) -> Result<String> {
        let mut sql = String::new();
        let mut select = self
            .select
            .iter()
            .map(|item| {
                let mut rendered = item.expression.clone();
                if let Some(alias) = &item.alias {
                    rendered.push_str(" as ");
                    rendered.push_str(&self.dialect.quote_identifier(alias)?);
                }
                Ok(rendered)
            })
            .collect::<Result<Vec<_>>>()?;
        if !self.grouping_sets.is_empty() {
            for (index, function) in self.grouping_functions.items.iter().enumerate() {
                select.push(format!(
                    "grouping({function}) as {}",
                    self.dialect.quote_identifier(&format!("g{index}"))?
                ));
            }
        }
        write_clause(
            &mut sql,
            self.formatted,
            prefix,
            if self.distinct {
                "select distinct "
            } else {
                "select "
            },
            ", ",
            &select,
        );
        write_clause(&mut sql, self.formatted, prefix, " from ", ", ", &self.from);
        write_clause(
            &mut sql,
            self.formatted,
            prefix,
            " where ",
            " and ",
            &self.where_clause.items,
        );
        if self.grouping_sets.is_empty() {
            write_clause(
                &mut sql,
                self.formatted,
                prefix,
                " group by ",
                ", ",
                &self.group_by.items,
            );
        } else {
            write_grouping_sets(&mut sql, self.formatted, prefix, &self.grouping_sets);
        }
        write_clause(
            &mut sql,
            self.formatted,
            prefix,
            " having ",
            " and ",
            &self.having.items,
        );
        write_clause(
            &mut sql,
            self.formatted,
            prefix,
            " order by ",
            ", ",
            &self.order_by.items,
        );
        if let Some(limit) = self
            .row_limit
            .and_then(|limit| self.dialect.row_limit_clause(limit))
        {
            write_clause(&mut sql, self.formatted, prefix, " ", ", ", &[limit]);
        }
        Ok(sql)
    }
}

fn validate_expression(clause: &'static str, expression: &str) -> Result<()> {
    if expression.trim().is_empty() {
        Err(SqlError::EmptyExpression(clause))
    } else {
        Ok(())
    }
}

fn add_clause(clause: &mut ClauseList, name: &'static str, expression: String) -> Result<bool> {
    validate_expression(name, &expression)?;
    Ok(clause.push(expression))
}

fn write_clause(
    sql: &mut String,
    formatted: bool,
    prefix: &str,
    first: &str,
    separator: &str,
    items: &[String],
) {
    if items.is_empty() {
        return;
    }
    sql.push_str(&format_component(first, formatted, prefix));
    sql.push_str(&items.join(&format_component(separator, formatted, prefix)));
}

fn write_grouping_sets(
    sql: &mut String,
    formatted: bool,
    prefix: &str,
    grouping_sets: &[ClauseList],
) {
    sql.push_str(&format_component(
        " group by grouping sets (",
        formatted,
        prefix,
    ));
    let separator = format_component(", ", formatted, prefix);
    for (index, grouping_set) in grouping_sets.iter().enumerate() {
        if index > 0 {
            sql.push_str(&separator);
        }
        if grouping_set.is_empty() {
            sql.push_str("()");
        } else {
            sql.push('(');
            sql.push_str(&grouping_set.items.join(", "));
            sql.push(')');
        }
    }
    sql.push(')');
}

fn format_component(component: &str, formatted: bool, prefix: &str) -> String {
    if !formatted {
        return component.to_owned();
    }
    let mut formatted_component = component.to_owned();
    if let Some(without_space) = formatted_component.strip_prefix(' ') {
        formatted_component = format!("\n{prefix}{without_space}");
    }
    if formatted_component.ends_with(' ') {
        formatted_component.pop();
        formatted_component.push('\n');
        formatted_component.push_str(prefix);
        formatted_component.push_str("    ");
    } else if formatted_component.ends_with('(') {
        formatted_component.push('\n');
        formatted_component.push_str(prefix);
        formatted_component.push_str("    ");
    }
    formatted_component
}

#[cfg(test)]
mod tests;
