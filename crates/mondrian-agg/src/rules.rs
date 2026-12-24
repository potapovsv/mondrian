use crate::{AggError, Result};
use mondrian_schema::{XmlDocument, XmlElement};
use regex::{Regex, RegexBuilder};
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CharCase {
    #[default]
    Ignore,
    Exact,
    Upper,
    Lower,
}

impl CharCase {
    fn parse(value: Option<&str>) -> Result<Self> {
        match value.unwrap_or("ignore") {
            "ignore" => Ok(Self::Ignore),
            "exact" => Ok(Self::Exact),
            "upper" => Ok(Self::Upper),
            "lower" => Ok(Self::Lower),
            value => Err(AggError::InvalidRule(format!("unknown charcase {value:?}"))),
        }
    }

    fn apply(self, value: &str) -> String {
        match self {
            Self::Upper => value.to_uppercase(),
            Self::Lower => value.to_lowercase(),
            Self::Ignore | Self::Exact => value.to_owned(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NameMatcher {
    pub id: String,
    pub enabled: bool,
    pub charcase: CharCase,
    pub pre_template: Option<String>,
    pub post_template: Option<String>,
    pub base_name: Option<String>,
    pub fact_count_name: String,
}

impl NameMatcher {
    fn parse(element: &XmlElement) -> Result<Self> {
        Ok(Self {
            id: required(element, "id")?.to_owned(),
            enabled: enabled(element),
            charcase: CharCase::parse(element.attr("charcase"))?,
            pre_template: element.attr("pretemplate").map(str::to_owned),
            post_template: element.attr("posttemplate").map(str::to_owned),
            base_name: element.attr("basename").map(str::to_owned),
            fact_count_name: element
                .attr("factCountName")
                .unwrap_or("fact_count")
                .to_owned(),
        })
    }

    pub fn matches(&self, base: &str, candidate: &str) -> Result<bool> {
        if !self.enabled {
            return Ok(false);
        }
        let base = self.charcase.apply(base);
        let base = self.extract_base(&base)?;
        let Some(base) = base else {
            return Ok(false);
        };
        let pattern = format!(
            "{}{}{}",
            self.pre_template.as_deref().unwrap_or(""),
            base,
            self.post_template.as_deref().unwrap_or("")
        );
        regex_matches(&pattern, self.charcase, candidate)
    }

    pub fn matches_fact_count(&self, candidate: &str) -> Result<bool> {
        self.matches(&self.fact_count_name.clone(), candidate)
    }

    fn extract_base(&self, base: &str) -> Result<Option<String>> {
        let Some(pattern) = &self.base_name else {
            return Ok(Some(base.to_owned()));
        };
        let regex = compile_regex(pattern, CharCase::Exact)?;
        Ok(regex
            .captures(base)
            .and_then(|captures| captures.get(1))
            .map(|capture| capture.as_str().to_owned()))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RegexTemplate {
    pub id: String,
    pub charcase: CharCase,
    pub space: Option<String>,
    pub dot: Option<String>,
    pub template: String,
}

impl RegexTemplate {
    fn parse(element: &XmlElement, allowed_names: &[&str]) -> Result<Self> {
        let template = element.text().trim().to_owned();
        validate_template(&template, allowed_names)?;
        Ok(Self {
            id: required(element, "id")?.to_owned(),
            charcase: CharCase::parse(element.attr("charcase"))?,
            space: Some(element.attr("space").unwrap_or("_").to_owned()),
            dot: Some(element.attr("dot").unwrap_or("_").to_owned()),
            template,
        })
    }

    pub fn render(&self, variables: &BTreeMap<String, Option<String>>) -> Result<Option<String>> {
        let mut output = String::new();
        let mut remaining = self.template.as_str();
        while let Some(start) = remaining.find("${") {
            output.push_str(&remaining[..start]);
            let after_start = &remaining[start + 2..];
            let end = after_start.find('}').ok_or_else(|| {
                AggError::InvalidRule(format!("unclosed placeholder in {:?}", self.template))
            })?;
            let name = &after_start[..end];
            let value = variables.get(name).ok_or_else(|| {
                AggError::InvalidRule(format!("unknown template variable {name:?}"))
            })?;
            let Some(value) = value else {
                return Ok(None);
            };
            let mut value = self.charcase.apply(value);
            if let Some(space) = &self.space {
                value = value.replace(' ', space);
            }
            if let Some(dot) = &self.dot {
                value = value.replace('.', dot);
            }
            output.push_str(&value);
            remaining = &after_start[end + 1..];
        }
        output.push_str(remaining);
        Ok(Some(output))
    }

    pub fn matches(
        &self,
        variables: &BTreeMap<String, Option<String>>,
        candidate: &str,
    ) -> Result<bool> {
        let Some(pattern) = self.render(variables)? else {
            return Ok(false);
        };
        regex_matches(&pattern, self.charcase, candidate)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum MapKind {
    Level,
    Measure,
    Ignore,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ColumnMap {
    pub id: String,
    pub regexes: Vec<RegexTemplate>,
    pub(crate) kind: MapKind,
}

impl ColumnMap {
    fn parse(element: &XmlElement, kind: MapKind) -> Result<Self> {
        let allowed: &[&str] = match kind {
            MapKind::Level => &[
                "usage_prefix",
                "hierarchy_name",
                "level_name",
                "level_column_name",
            ],
            MapKind::Measure => &["measure_name", "measure_column_name", "aggregate_name"],
            MapKind::Ignore => &[],
        };
        Ok(Self {
            id: required(element, "id")?.to_owned(),
            regexes: element
                .children_named("Regex")
                .map(|regex| RegexTemplate::parse(regex, allowed))
                .collect::<Result<_>>()?,
            kind,
        })
    }

    pub fn matches_level(
        &self,
        usage_prefix: Option<&str>,
        hierarchy_name: &str,
        level_name: &str,
        level_column_name: &str,
        candidate: &str,
    ) -> Result<bool> {
        let variables = BTreeMap::from([
            ("usage_prefix".to_owned(), usage_prefix.map(str::to_owned)),
            ("hierarchy_name".to_owned(), Some(hierarchy_name.to_owned())),
            ("level_name".to_owned(), Some(level_name.to_owned())),
            (
                "level_column_name".to_owned(),
                Some(level_column_name.to_owned()),
            ),
        ]);
        self.matches_any(&variables, candidate)
    }

    pub fn matches_measure(
        &self,
        measure_name: &str,
        measure_column_name: &str,
        aggregate_name: &str,
        candidate: &str,
    ) -> Result<bool> {
        let variables = BTreeMap::from([
            ("measure_name".to_owned(), Some(measure_name.to_owned())),
            (
                "measure_column_name".to_owned(),
                Some(measure_column_name.to_owned()),
            ),
            ("aggregate_name".to_owned(), Some(aggregate_name.to_owned())),
        ]);
        self.matches_any(&variables, candidate)
    }

    pub fn matches_ignore(&self, candidate: &str) -> Result<bool> {
        self.matches_any(&BTreeMap::new(), candidate)
    }

    fn matches_any(
        &self,
        variables: &BTreeMap<String, Option<String>>,
        candidate: &str,
    ) -> Result<bool> {
        for regex in &self.regexes {
            if regex.matches(variables, candidate)? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AggregateRule {
    pub tag: String,
    pub enabled: bool,
    pub table_match: NameMatcher,
    pub fact_count_match: NameMatcher,
    pub foreign_key_match: NameMatcher,
    pub level_map: ColumnMap,
    pub measure_map: ColumnMap,
    pub ignore_map: Option<ColumnMap>,
}

impl AggregateRule {
    pub fn matches_table(&self, fact_table: &str, candidate: &str) -> Result<bool> {
        self.table_match.matches(fact_table, candidate)
    }

    pub fn ignores(&self, candidate: &str) -> Result<bool> {
        self.ignore_map
            .as_ref()
            .map(|map| map.matches_ignore(candidate))
            .unwrap_or(Ok(false))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RuleSet {
    pub tag: String,
    pub rules: BTreeMap<String, AggregateRule>,
}

impl RuleSet {
    pub fn parse(input: &str) -> Result<Self> {
        let document =
            XmlDocument::parse(input).map_err(|error| AggError::Xml(error.to_string()))?;
        let root = &document.root;
        if root.name != "AggRules" {
            return Err(AggError::InvalidRule(format!(
                "expected AggRules root, found {}",
                root.name
            )));
        }
        let mut tables = HashMap::new();
        let mut fact_counts = HashMap::new();
        let mut foreign_keys = HashMap::new();
        let mut levels = HashMap::new();
        let mut measures = HashMap::new();
        let mut ignores = HashMap::new();
        for child in root.children() {
            match child.name.as_str() {
                "TableMatch" => insert_named(&mut tables, NameMatcher::parse(child)?)?,
                "FactCountMatch" => insert_named(&mut fact_counts, NameMatcher::parse(child)?)?,
                "ForeignKeyMatch" => insert_named(&mut foreign_keys, NameMatcher::parse(child)?)?,
                "LevelMap" => insert_map(&mut levels, ColumnMap::parse(child, MapKind::Level)?)?,
                "MeasureMap" => {
                    insert_map(&mut measures, ColumnMap::parse(child, MapKind::Measure)?)?
                }
                "IgnoreMap" => insert_map(&mut ignores, ColumnMap::parse(child, MapKind::Ignore)?)?,
                _ => {}
            }
        }
        let mut rules = BTreeMap::new();
        for element in root.children_named("AggRule") {
            if !enabled(element) {
                continue;
            }
            let tag = required(element, "tag")?.to_owned();
            let table_match = resolve_name(element, "TableMatch", "TableMatchRef", &tables)?;
            let fact_count_match =
                resolve_name(element, "FactCountMatch", "FactCountMatchRef", &fact_counts)?;
            let foreign_key_match = resolve_name(
                element,
                "ForeignKeyMatch",
                "ForeignKeyMatchRef",
                &foreign_keys,
            )?;
            let level_map =
                resolve_map(element, "LevelMap", "LevelMapRef", &levels, MapKind::Level)?;
            let measure_map = resolve_map(
                element,
                "MeasureMap",
                "MeasureMapRef",
                &measures,
                MapKind::Measure,
            )?;
            let ignore_map = resolve_optional_map(element, &ignores)?;
            let rule = AggregateRule {
                tag: tag.clone(),
                enabled: true,
                table_match,
                fact_count_match,
                foreign_key_match,
                level_map,
                measure_map,
                ignore_map,
            };
            if rules.insert(tag.clone(), rule).is_some() {
                return Err(AggError::InvalidRule(format!(
                    "duplicate AggRule tag {tag:?}"
                )));
            }
        }
        if rules.is_empty() {
            return Err(AggError::InvalidRule("no enabled AggRule elements".into()));
        }
        Ok(Self {
            tag: root.attr("tag").unwrap_or("default").to_owned(),
            rules,
        })
    }

    pub fn default_rules() -> Result<Self> {
        Self::parse(include_str!(
            "../../../mondrian/src/main/resources/DefaultRules.xml"
        ))
    }

    pub fn rule(&self, tag: &str) -> Option<&AggregateRule> {
        self.rules.get(tag).filter(|rule| rule.enabled)
    }

    pub fn selected_rule(&self, tag: Option<&str>) -> Result<&AggregateRule> {
        let tag = tag.unwrap_or(&self.tag);
        self.rule(tag)
            .or_else(|| self.rule("default"))
            .or_else(|| self.rules.values().next())
            .ok_or_else(|| AggError::UnknownRule(tag.to_owned()))
    }
}

fn resolve_name(
    element: &XmlElement,
    direct_name: &str,
    ref_name: &str,
    shared: &HashMap<String, NameMatcher>,
) -> Result<NameMatcher> {
    if let Some(direct) = element.child(direct_name) {
        return NameMatcher::parse(direct);
    }
    let reference = element.child(ref_name).ok_or_else(|| {
        AggError::InvalidRule(format!("AggRule requires {direct_name} or {ref_name}"))
    })?;
    let id = required(reference, "refId")?;
    shared
        .get(id)
        .cloned()
        .ok_or_else(|| AggError::InvalidRule(format!("unknown {direct_name} reference {id:?}")))
}

fn resolve_map(
    element: &XmlElement,
    direct_name: &str,
    ref_name: &str,
    shared: &HashMap<String, ColumnMap>,
    kind: MapKind,
) -> Result<ColumnMap> {
    if let Some(direct) = element.child(direct_name) {
        return ColumnMap::parse(direct, kind);
    }
    let reference = element.child(ref_name).ok_or_else(|| {
        AggError::InvalidRule(format!("AggRule requires {direct_name} or {ref_name}"))
    })?;
    let id = required(reference, "refId")?;
    shared
        .get(id)
        .cloned()
        .ok_or_else(|| AggError::InvalidRule(format!("unknown {direct_name} reference {id:?}")))
}

fn resolve_optional_map(
    element: &XmlElement,
    shared: &HashMap<String, ColumnMap>,
) -> Result<Option<ColumnMap>> {
    if let Some(direct) = element.child("IgnoreMap") {
        return ColumnMap::parse(direct, MapKind::Ignore).map(Some);
    }
    if let Some(reference) = element.child("IgnoreMapRef") {
        let id = required(reference, "refId")?;
        return shared
            .get(id)
            .cloned()
            .map(Some)
            .ok_or_else(|| AggError::InvalidRule(format!("unknown IgnoreMap reference {id:?}")));
    }
    Ok(None)
}

fn insert_named(map: &mut HashMap<String, NameMatcher>, matcher: NameMatcher) -> Result<()> {
    let id = matcher.id.clone();
    if map.insert(id.clone(), matcher).is_some() {
        Err(AggError::InvalidRule(format!("duplicate id {id:?}")))
    } else {
        Ok(())
    }
}

fn insert_map(map: &mut HashMap<String, ColumnMap>, column_map: ColumnMap) -> Result<()> {
    let id = column_map.id.clone();
    if map.insert(id.clone(), column_map).is_some() {
        Err(AggError::InvalidRule(format!("duplicate id {id:?}")))
    } else {
        Ok(())
    }
}

fn validate_template(template: &str, allowed_names: &[&str]) -> Result<()> {
    let mut remaining = template;
    let mut count = 0;
    while let Some(start) = remaining.find("${") {
        let after_start = &remaining[start + 2..];
        let end = after_start.find('}').ok_or_else(|| {
            AggError::InvalidRule(format!("unclosed placeholder in {template:?}"))
        })?;
        let name = &after_start[..end];
        if !allowed_names.contains(&name) {
            return Err(AggError::InvalidRule(format!(
                "unknown template variable {name:?}"
            )));
        }
        count += 1;
        remaining = &after_start[end + 1..];
    }
    if count == 0 && !allowed_names.is_empty() {
        return Err(AggError::InvalidRule(format!(
            "template {template:?} has no placeholders"
        )));
    }
    Ok(())
}

fn regex_matches(pattern: &str, charcase: CharCase, candidate: &str) -> Result<bool> {
    Ok(compile_regex(pattern, charcase)?.is_match(candidate))
}

fn compile_regex(pattern: &str, charcase: CharCase) -> Result<Regex> {
    let anchored = format!("^(?:{pattern})$");
    RegexBuilder::new(&anchored)
        .case_insensitive(charcase == CharCase::Ignore)
        .build()
        .map_err(|error| AggError::InvalidRegex {
            pattern: pattern.to_owned(),
            message: error.to_string(),
        })
}

fn enabled(element: &XmlElement) -> bool {
    element
        .attr("enabled")
        .and_then(|value| value.parse().ok())
        .unwrap_or(true)
}

fn required<'a>(element: &'a XmlElement, name: &str) -> Result<&'a str> {
    element.attr(name).ok_or_else(|| {
        AggError::InvalidRule(format!(
            "{} is missing required attribute {name}",
            element.name
        ))
    })
}

#[cfg(test)]
mod tests;
