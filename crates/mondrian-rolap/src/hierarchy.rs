//! Loading order and name resolution of hierarchy members.

use crate::database::Database;
use crate::model::{ALL_LEVEL, EvalMember, HierarchyData, escape};
use crate::sql::{RelationSql, level_expression, level_key_expression, level_ordinal_expression};
use mondrian::Result;
use mondrian_mdx::{Quoting, Segment};
use mondrian_schema::{Dimension, Hierarchy, Level};
use std::collections::{HashMap, HashSet};

/// Builds the query for the members of the last level in `levels`.
///
/// The rows hold the text of every key from the root down, then the member name. They are
/// ordered like Mondrian orders them: level by level, by the ordinal expression when there is
/// one and by the key otherwise. Sorting uses the column types, so month 2 precedes month 10.
pub(crate) fn level_members_sql(
    database: &Database,
    relation: &RelationSql,
    levels: &[Level],
) -> Result<String> {
    let mut inner = Vec::new();
    let mut outer = Vec::new();
    let mut order = Vec::new();
    let members = database.quote_identifier("members");
    // Columns are always qualified: in PostgreSQL a bare name in ORDER BY would mean the output
    // column of the same name, which is text.
    let mut add_column = |expression: String, alias: String| {
        let alias = database.quote_identifier(&alias);
        inner.push(format!("{expression} AS {alias}"));
        format!("{members}.{alias}")
    };
    let text = |column: &str| format!("CAST({column} AS {})", database.string_type());
    for (index, level) in levels.iter().enumerate() {
        if let Some(ordinal) = level_ordinal_expression(database, level, &relation.aliases)? {
            let ordinal = add_column(ordinal, format!("o{index}"));
            order.push(format!("{ordinal} IS NULL, {ordinal}"));
        }
        let key = level_key_expression(database, level, &relation.aliases, None)?;
        let key = add_column(key, format!("k{index}"));
        order.push(format!("{key} IS NULL, {key}"));
        outer.push(text(&key));
        if index + 1 == levels.len() {
            let name = level_expression(database, level, &relation.aliases, None)?;
            outer.push(text(&add_column(name, "name".into())));
        }
    }
    Ok(format!(
        "SELECT {} FROM (SELECT DISTINCT {} FROM {}) AS {members} ORDER BY {}",
        outer.join(", "),
        inner.join(", "),
        relation.from,
        order.join(", ")
    ))
}

/// Turns the rows of [`level_members_sql`] into the members of the level `level_index`.
pub(crate) fn level_members(
    dimension: &Dimension,
    hierarchy: &Hierarchy,
    foreign_key: &str,
    level_index: usize,
    rows: Vec<Vec<Option<String>>>,
) -> Vec<EvalMember> {
    let hierarchy_name = hierarchy.display_name(&dimension.name);
    let prefix = if hierarchy_name == dimension.name {
        format!("[{}]", escape(&dimension.name))
    } else {
        format!(
            "[{}].[{}]",
            escape(&dimension.name),
            escape(&hierarchy_name)
        )
    };
    let mut seen = HashSet::new();
    let mut members = Vec::new();
    for row in rows {
        let Some(key) = row.get(level_index).and_then(Clone::clone) else {
            continue;
        };
        let caption = row
            .get(level_index + 1)
            .and_then(Clone::clone)
            .unwrap_or_else(|| key.clone());
        let parent_keys = (0..level_index)
            .map(|index| row.get(index).and_then(Clone::clone).unwrap_or_default())
            .collect::<Vec<_>>();
        let mut path = parent_keys.clone();
        path.push(key.clone());
        // An ordinal or a name that varies within one key must not repeat the member.
        if !seen.insert(path) {
            continue;
        }
        members.push(EvalMember {
            public: mondrian::Member {
                // `HierarchyData::new` appends the names from the root down to the member.
                unique_name: prefix.clone(),
                caption,
                dimension: dimension.name.clone(),
                hierarchy: hierarchy_name.clone(),
                level: hierarchy.levels[level_index].name.clone(),
            },
            dimension: dimension.name.clone(),
            hierarchy: hierarchy_name.clone(),
            foreign_key: foreign_key.to_owned(),
            level_index: Some(level_index),
            key: Some(key),
            parent_keys,
            measure: None,
            calculation: None,
            is_null: false,
            position: Vec::new(),
            union: None,
        });
    }
    members
}

impl HierarchyData {
    /// Records where every member stands in its hierarchy; `levels` must be in load order.
    pub fn new(mut levels: Vec<Vec<EvalMember>>) -> Self {
        let mut parents: HashMap<Vec<String>, (Vec<usize>, String)> = HashMap::new();
        for (level_index, members) in levels.iter_mut().enumerate() {
            let mut current = HashMap::with_capacity(members.len());
            for (index, member) in members.iter_mut().enumerate() {
                // A unique name is the names from the root down, as in Java; keys take the
                // place of the names only above a member whose parent has no row of its own.
                let (mut position, parent_name) = match parents.get(&member.parent_keys) {
                    Some((position, name)) => (position.clone(), name.clone()),
                    None => (
                        vec![usize::MAX; level_index],
                        member
                            .parent_keys
                            .iter()
                            .fold(member.public.unique_name.clone(), |name, key| {
                                format!("{name}.[{}]", escape(key))
                            }),
                    ),
                };
                position.push(index);
                member.position = position;
                member.public.unique_name =
                    format!("{parent_name}.[{}]", escape(&member.public.caption));
                current.insert(
                    member.path(),
                    (member.position.clone(), member.public.unique_name.clone()),
                );
            }
            parents = current;
        }
        Self { levels }
    }

    /// Finds a member by the segments that follow its dimension or hierarchy.
    ///
    /// The path may start with the all member, with a level name, or with a root member. Every
    /// further segment names a child of the member before it, as in Java `Util.lookupCompound`.
    pub fn find(&self, hierarchy: &Hierarchy, path: &[Segment]) -> Option<&EvalMember> {
        let (first, rest) = path.split_first()?;
        let mut rest = rest.iter();
        let mut member = match level_position(hierarchy, first) {
            Some(level) => self.levels[level].iter().find_segment(rest.next()?)?,
            // A key without a level refers to the most detailed level.
            None if first.quoting == Quoting::Key => {
                self.levels.last()?.iter().find_segment(first)?
            }
            None => self.find_child(hierarchy, None, first)?,
        };
        for segment in rest {
            member = self.find_child(hierarchy, Some(member), segment)?;
        }
        Some(member)
    }

    fn find_child(
        &self,
        hierarchy: &Hierarchy,
        parent: Option<&EvalMember>,
        segment: &Segment,
    ) -> Option<&EvalMember> {
        let path = parent.map(EvalMember::path).unwrap_or_default();
        let first_level = parent
            .and_then(|parent| parent.level_index)
            .map_or(0, |level| level + 1);
        for level in first_level..self.levels.len() {
            let children = self.levels[level]
                .iter()
                .filter(|member| member.parent_keys.starts_with(&path));
            if let Some(member) = children.find_segment(segment) {
                return Some(member);
            }
            // Names in a ragged hierarchy leave out the levels it hides.
            let may_be_hidden = hierarchy.levels[level]
                .hide_member_if
                .as_deref()
                .is_some_and(|condition| condition != "Never");
            if !may_be_hidden {
                return None;
            }
        }
        None
    }
}

/// Selects the members `Descendants` returns, by their distance from the target depth.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DescendantsFlag {
    /// Members above, at and below the target depth.
    Range {
        before: bool,
        at: bool,
        after: bool,
    },
    Leaves,
}

impl DescendantsFlag {
    pub fn parse(name: &str) -> Option<Self> {
        let range = |before, at, after| Some(Self::Range { before, at, after });
        match name.to_ascii_uppercase().as_str() {
            "SELF" => range(false, true, false),
            "AFTER" => range(false, false, true),
            "BEFORE" => range(true, false, false),
            "BEFORE_AND_AFTER" => range(true, false, true),
            "SELF_AND_AFTER" => range(false, true, true),
            "SELF_AND_BEFORE" => range(true, true, false),
            "SELF_BEFORE_AFTER" => range(true, true, true),
            "LEAVES" => Some(Self::Leaves),
            _ => None,
        }
    }
}

impl HierarchyData {
    /// Returns `member` and its descendants for which `accept` holds, in hierarchical order.
    ///
    /// `accept` gets the depth below `member` and whether the candidate has no children.
    pub fn descendants(
        &self,
        member: &EvalMember,
        accept: impl Fn(usize, bool) -> bool,
    ) -> Vec<EvalMember> {
        // Calculated members and measures have no children.
        let first_level = match member.level_index {
            Some(level) => level + 1,
            None if member.is_all() => 0,
            None => self.levels.len(),
        };
        let below = self.levels.get(first_level..).unwrap_or_default();
        let mut result = Vec::new();
        let candidates = std::iter::once(std::slice::from_ref(member))
            .chain(below.iter().map(Vec::as_slice))
            .enumerate();
        for (depth, level) in candidates {
            // A member has children when the next level holds a position that extends its own.
            let parents = below
                .get(depth)
                .into_iter()
                .flatten()
                .map(|child| &child.position[..child.position.len() - 1])
                .collect::<HashSet<_>>();
            for candidate in level {
                let is_descendant = candidate.position.starts_with(&member.position);
                let is_leaf = !parents.contains(candidate.position.as_slice());
                if is_descendant && accept(depth, is_leaf) {
                    result.push(candidate.clone());
                }
            }
        }
        result.sort_by(|left, right| left.position.cmp(&right.position));
        result
    }
}

trait FindSegment<'a> {
    fn find_segment(self, segment: &Segment) -> Option<&'a EvalMember>;
}

impl<'a, I> FindSegment<'a> for I
where
    I: Iterator<Item = &'a EvalMember>,
{
    /// Matches a `&[key]` by key, and a name by caption first. A name that is no caption may
    /// still be a key, which clients that kept key-based names rely on.
    fn find_segment(self, segment: &Segment) -> Option<&'a EvalMember> {
        let mut by_key = None;
        for member in self {
            if segment.quoting != Quoting::Key
                && member.public.caption.eq_ignore_ascii_case(&segment.name)
            {
                return Some(member);
            }
            if by_key.is_none()
                && member
                    .key
                    .as_deref()
                    .is_some_and(|key| key.eq_ignore_ascii_case(&segment.name))
            {
                by_key = Some(member);
            }
        }
        by_key
    }
}

/// Index of the level that `segment` names; key segments never name a level.
pub(crate) fn level_position(hierarchy: &Hierarchy, segment: &Segment) -> Option<usize> {
    (segment.quoting != Quoting::Key)
        .then(|| {
            hierarchy
                .levels
                .iter()
                .position(|level| level.name.eq_ignore_ascii_case(&segment.name))
        })
        .flatten()
}

/// Drops the hierarchy name and a leading all member or all level, which add no restriction.
///
/// Returns `None` when nothing but the all member itself is left.
pub(crate) fn path_below_all<'a>(
    dimension: &Dimension,
    hierarchy: &Hierarchy,
    path: &'a [Segment],
) -> Option<&'a [Segment]> {
    if !hierarchy.has_all {
        return Some(path);
    }
    let path = match path {
        [level, rest @ ..] if level.name.eq_ignore_ascii_case(ALL_LEVEL) => rest,
        path => path,
    };
    match path {
        [all, rest @ ..]
            if all
                .name
                .eq_ignore_ascii_case(&hierarchy.all_caption(&dimension.name)) =>
        {
            (!rest.is_empty()).then_some(rest)
        }
        path => Some(path),
    }
}

/// Name of the level that a calculated member declared under `parents` belongs to.
pub(crate) fn calculated_member_level(
    dimension: &Dimension,
    hierarchy: &Hierarchy,
    parents: &[Segment],
) -> String {
    if parents.is_empty() && hierarchy.has_all {
        return ALL_LEVEL.to_owned();
    }
    let index = match path_below_all(dimension, hierarchy, parents) {
        None | Some([]) => 0,
        Some(path) => match level_position(hierarchy, &path[0]) {
            Some(level) => level + path.len() - 1,
            None => path.len(),
        },
    };
    hierarchy
        .levels
        .get(index)
        .or_else(|| hierarchy.levels.last())
        .map(|level| level.name.clone())
        .unwrap_or_default()
}
