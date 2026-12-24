use crate::{
    Access, CubeGrant, DimensionGrant, HierarchyGrant, MemberGrant, Role, RoleBody, RollupPolicy,
    SchemaGrant, SecurityError, parse_roles,
};
use mondrian_schema::{Cube, Dimension, Hierarchy, Schema};
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberConstraint {
    pub member: String,
    pub access: Access,
    pub descendants: bool,
    pub implicit: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HierarchyConstraint {
    pub hierarchy: String,
    pub dimension: String,
    pub access: Access,
    pub top_level: Option<String>,
    pub bottom_level: Option<String>,
    pub top_depth: usize,
    pub bottom_depth: usize,
    pub rollup_policy: RollupPolicy,
    pub members: Vec<MemberConstraint>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccessContext {
    pub members: Vec<String>,
}

impl AccessContext {
    pub fn with_member(mut self, member: impl Into<String>) -> Self {
        self.members.push(member.into());
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilterAlternative {
    pub role: String,
    pub hierarchies: Vec<HierarchyConstraint>,
    pub default_slicer: Vec<MemberConstraint>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequiredFilters {
    pub cube: String,
    pub access: Access,
    pub alternatives: Vec<FilterAlternative>,
}

impl RequiredFilters {
    pub fn is_unrestricted(&self) -> bool {
        self.access == Access::All
            && self
                .alternatives
                .iter()
                .any(|alternative| alternative.hierarchies.is_empty())
    }
}

#[derive(Clone, Debug)]
pub struct SchemaAccess {
    schema_name: String,
    roles: Vec<Role>,
    role_lookup: HashMap<String, usize>,
    default_role: Option<String>,
    index: SchemaIndex,
}

impl SchemaAccess {
    pub fn from_schema(schema: &Schema) -> Result<Self, SecurityError> {
        let roles = parse_roles(schema.document())?;
        Self::new(schema, roles)
    }

    pub fn new(schema: &Schema, roles: Vec<Role>) -> Result<Self, SecurityError> {
        let mut role_lookup = HashMap::new();
        for (index, role) in roles.iter().enumerate() {
            let key = role.name.to_lowercase();
            if role_lookup.insert(key, index).is_some() {
                return Err(SecurityError::DuplicateRole(role.name.clone()));
            }
        }
        let access = Self {
            schema_name: schema.name.clone(),
            roles,
            role_lookup,
            default_role: schema.default_role.clone(),
            index: SchemaIndex::new(schema),
        };
        access.validate()?;
        Ok(access)
    }

    pub fn schema_name(&self) -> &str {
        &self.schema_name
    }

    pub fn roles(&self) -> &[Role] {
        &self.roles
    }

    pub fn role(&self, name: &str) -> Result<&Role, SecurityError> {
        self.role_lookup
            .get(&name.to_lowercase())
            .map(|index| &self.roles[*index])
            .ok_or_else(|| SecurityError::UnknownRole(name.to_owned()))
    }

    pub fn profile(&self, role_name: &str) -> Result<AccessProfile<'_>, SecurityError> {
        let role = self.role(role_name)?;
        self.profile_for_roles(std::slice::from_ref(&role.name))
    }

    pub fn default_profile(&self) -> Result<Option<AccessProfile<'_>>, SecurityError> {
        self.default_role
            .as_deref()
            .map(|role| self.profile(role))
            .transpose()
    }

    pub fn profile_for_roles(
        &self,
        role_names: &[String],
    ) -> Result<AccessProfile<'_>, SecurityError> {
        let mut roles = Vec::new();
        let mut stack = Vec::new();
        for name in role_names {
            let index = self
                .role_lookup
                .get(&name.to_lowercase())
                .copied()
                .ok_or_else(|| SecurityError::UnknownRole(name.clone()))?;
            self.flatten_role(index, &mut stack, &mut roles)?;
        }
        roles.sort_unstable();
        roles.dedup();
        Ok(AccessProfile {
            access: self,
            roles,
        })
    }

    fn flatten_role(
        &self,
        index: usize,
        stack: &mut Vec<usize>,
        output: &mut Vec<usize>,
    ) -> Result<(), SecurityError> {
        if let Some(start) = stack.iter().position(|item| *item == index) {
            let mut cycle = stack[start..]
                .iter()
                .map(|index| self.roles[*index].name.clone())
                .collect::<Vec<_>>();
            cycle.push(self.roles[index].name.clone());
            return Err(SecurityError::RoleCycle(cycle.join(" -> ")));
        }
        stack.push(index);
        match &self.roles[index].body {
            RoleBody::Grants(_) => output.push(index),
            RoleBody::Union(union) => {
                for name in &union.role_names {
                    let child = self
                        .role_lookup
                        .get(&name.to_lowercase())
                        .copied()
                        .ok_or_else(|| SecurityError::UnknownRole(name.clone()))?;
                    self.flatten_role(child, stack, output)?;
                }
            }
        }
        stack.pop();
        Ok(())
    }

    fn validate(&self) -> Result<(), SecurityError> {
        for (index, role) in self.roles.iter().enumerate() {
            match &role.body {
                RoleBody::Grants(grants) => {
                    for grant in grants {
                        self.validate_schema_grant(grant)?;
                    }
                }
                RoleBody::Union(union) => {
                    for name in &union.role_names {
                        self.role(name)?;
                    }
                }
            }
            let mut stack = Vec::new();
            let mut flattened = Vec::new();
            self.flatten_role(index, &mut stack, &mut flattened)?;
        }
        if let Some(default_role) = &self.default_role {
            self.role(default_role)?;
        }
        Ok(())
    }

    fn validate_schema_grant(&self, grant: &SchemaGrant) -> Result<(), SecurityError> {
        ensure_access(
            "SchemaGrant",
            grant.access,
            &[
                Access::None,
                Access::Custom,
                Access::AllDimensions,
                Access::All,
            ],
        )?;
        for cube_grant in &grant.cube_grants {
            let cube = self
                .index
                .cube(&cube_grant.cube)
                .ok_or_else(|| SecurityError::UnknownCube(cube_grant.cube.clone()))?;
            ensure_access(
                "CubeGrant",
                cube_grant.access,
                &[Access::None, Access::Custom, Access::All],
            )?;
            for dimension_grant in &cube_grant.dimension_grants {
                cube.dimension(&dimension_grant.dimension).ok_or_else(|| {
                    SecurityError::UnknownDimension {
                        cube: cube.name.clone(),
                        dimension: dimension_grant.dimension.clone(),
                    }
                })?;
                ensure_access(
                    "DimensionGrant",
                    dimension_grant.access,
                    &[Access::None, Access::Custom, Access::All],
                )?;
            }
            for hierarchy_grant in &cube_grant.hierarchy_grants {
                self.validate_hierarchy_grant(cube, hierarchy_grant)?;
            }
        }
        Ok(())
    }

    fn validate_hierarchy_grant(
        &self,
        cube: &CubeIndex,
        grant: &HierarchyGrant,
    ) -> Result<(), SecurityError> {
        let hierarchy =
            cube.hierarchy(&grant.hierarchy)
                .ok_or_else(|| SecurityError::UnknownHierarchy {
                    cube: cube.name.clone(),
                    hierarchy: grant.hierarchy.clone(),
                })?;
        ensure_access(
            "HierarchyGrant",
            grant.access,
            &[Access::None, Access::Custom, Access::All],
        )?;
        if grant.access != Access::Custom
            && (grant.top_level.is_some()
                || grant.bottom_level.is_some()
                || !grant.member_grants.is_empty())
        {
            return Err(SecurityError::InvalidGrant(format!(
                "hierarchy `{}` levels and MemberGrant require access=custom",
                grant.hierarchy
            )));
        }
        let top = grant
            .top_level
            .as_ref()
            .map(|level| hierarchy.level(level))
            .transpose()?;
        let bottom = grant
            .bottom_level
            .as_ref()
            .map(|level| hierarchy.level(level))
            .transpose()?;
        if let (Some(top), Some(bottom)) = (top, bottom) {
            if top.depth > bottom.depth {
                return Err(SecurityError::InvalidGrant(format!(
                    "hierarchy `{}` topLevel is below bottomLevel",
                    grant.hierarchy
                )));
            }
        }
        for member in &grant.member_grants {
            ensure_access("MemberGrant", member.access, &[Access::None, Access::All])?;
            let segments = parse_unique_name(&member.member)?;
            if !segments_start_with(&segments, &hierarchy.unique_segments)
                || segments.len() <= hierarchy.unique_segments.len()
            {
                return Err(SecurityError::MemberHierarchyMismatch {
                    member: member.member.clone(),
                    hierarchy: hierarchy.unique_name.clone(),
                });
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct AccessProfile<'a> {
    access: &'a SchemaAccess,
    roles: Vec<usize>,
}

impl AccessProfile<'_> {
    pub fn schema_access(&self) -> Access {
        self.combine(role_schema_access)
    }

    pub fn cube_access(&self, cube: &str) -> Result<Access, SecurityError> {
        let cube = self
            .access
            .index
            .cube(cube)
            .ok_or_else(|| SecurityError::UnknownCube(cube.to_owned()))?;
        Ok(self.combine(|role| role_cube_access(role, cube)))
    }

    pub fn dimension_access(&self, cube: &str, dimension: &str) -> Result<Access, SecurityError> {
        let cube = self
            .access
            .index
            .cube(cube)
            .ok_or_else(|| SecurityError::UnknownCube(cube.to_owned()))?;
        let dimension =
            cube.dimension(dimension)
                .ok_or_else(|| SecurityError::UnknownDimension {
                    cube: cube.name.clone(),
                    dimension: dimension.to_owned(),
                })?;
        Ok(self.combine(|role| role_dimension_access(role, cube, dimension)))
    }

    pub fn hierarchy_access(&self, cube: &str, hierarchy: &str) -> Result<Access, SecurityError> {
        let cube = self
            .access
            .index
            .cube(cube)
            .ok_or_else(|| SecurityError::UnknownCube(cube.to_owned()))?;
        let hierarchy =
            cube.hierarchy(hierarchy)
                .ok_or_else(|| SecurityError::UnknownHierarchy {
                    cube: cube.name.clone(),
                    hierarchy: hierarchy.to_owned(),
                })?;
        Ok(self.combine(|role| role_hierarchy_constraint(role, cube, hierarchy).access))
    }

    pub fn level_access(
        &self,
        cube: &str,
        hierarchy: &str,
        level: &str,
    ) -> Result<Access, SecurityError> {
        let cube = self
            .access
            .index
            .cube(cube)
            .ok_or_else(|| SecurityError::UnknownCube(cube.to_owned()))?;
        let hierarchy_index =
            cube.hierarchy(hierarchy)
                .ok_or_else(|| SecurityError::UnknownHierarchy {
                    cube: cube.name.clone(),
                    hierarchy: hierarchy.to_owned(),
                })?;
        let level = hierarchy_index.level(level)?;
        Ok(self.combine(|role| {
            let constraint = role_hierarchy_constraint(role, cube, hierarchy_index);
            if level.depth < constraint.top_depth || level.depth > constraint.bottom_depth {
                Access::None
            } else {
                constraint.access
            }
        }))
    }

    pub fn visible_member(&self, member_unique_name: &str) -> Result<Access, SecurityError> {
        let segments = parse_unique_name(member_unique_name)?;
        let matches = self.access.index.matching_hierarchies(&segments);
        if matches.is_empty() {
            return Err(SecurityError::UnknownMember(member_unique_name.to_owned()));
        }
        let mut explicit = Vec::new();
        for &(cube, hierarchy) in &matches {
            if self.roles.iter().any(|role_index| {
                role_hierarchy_grant(
                    &self.access.roles[*role_index],
                    &cube.name,
                    &hierarchy.unique_name,
                )
                .is_some()
            }) {
                explicit.push((cube, hierarchy));
            }
        }
        let candidates = if explicit.is_empty() {
            matches
        } else {
            explicit
        };
        let mut result = Access::None;
        for (cube, hierarchy) in candidates {
            let member = MemberPath::new(member_unique_name, segments.clone(), hierarchy)?;
            result =
                result.max(self.combine(|role| role_member_access(role, cube, hierarchy, &member)));
            if result == Access::All {
                break;
            }
        }
        Ok(result)
    }

    pub fn visible_member_in_cube(
        &self,
        cube: &str,
        member_unique_name: &str,
    ) -> Result<Access, SecurityError> {
        let segments = parse_unique_name(member_unique_name)?;
        let cube = self
            .access
            .index
            .cube(cube)
            .ok_or_else(|| SecurityError::UnknownCube(cube.to_owned()))?;
        let hierarchy = cube
            .matching_hierarchy(&segments)
            .ok_or_else(|| SecurityError::UnknownMember(member_unique_name.to_owned()))?;
        let member = MemberPath::new(member_unique_name, segments, hierarchy)?;
        Ok(self.combine(|role| role_member_access(role, cube, hierarchy, &member)))
    }

    pub fn required_filters(
        &self,
        cube: &str,
        current_context: &AccessContext,
    ) -> Result<RequiredFilters, SecurityError> {
        let cube_index = self
            .access
            .index
            .cube(cube)
            .ok_or_else(|| SecurityError::UnknownCube(cube.to_owned()))?;
        let access = self.cube_access(cube)?;
        let mut alternatives = Vec::new();
        for role_index in &self.roles {
            let role = &self.access.roles[*role_index];
            let mut hierarchies = Vec::new();
            let mut default_slicer = Vec::new();
            for dimension in &cube_index.dimensions {
                for hierarchy in &dimension.hierarchies {
                    let constraint = role_hierarchy_constraint(role, cube_index, hierarchy);
                    if constraint.access == Access::All {
                        continue;
                    }
                    let context_has_hierarchy = current_context.members.iter().any(|member| {
                        parse_unique_name(member).is_ok_and(|segments| {
                            segments_start_with(&segments, &hierarchy.unique_segments)
                        })
                    });
                    if !context_has_hierarchy {
                        default_slicer.extend(default_slicer_members(&constraint.members));
                    }
                    hierarchies.push(constraint);
                }
            }
            alternatives.push(FilterAlternative {
                role: role.name.clone(),
                hierarchies,
                default_slicer,
            });
        }
        Ok(RequiredFilters {
            cube: cube_index.name.clone(),
            access,
            alternatives,
        })
    }

    fn combine(&self, evaluate: impl Fn(&Role) -> Access) -> Access {
        let mut result = Access::None;
        for role_index in &self.roles {
            result = result.max(evaluate(&self.access.roles[*role_index]));
            if result == Access::All {
                break;
            }
        }
        result
    }
}

fn ensure_access(
    element: &'static str,
    access: Access,
    allowed: &[Access],
) -> Result<(), SecurityError> {
    if allowed.contains(&access) {
        Ok(())
    } else {
        Err(SecurityError::InvalidAccess {
            element,
            access: format!("{access:?}"),
        })
    }
}

fn grants(role: &Role) -> &[SchemaGrant] {
    match &role.body {
        RoleBody::Grants(grants) => grants,
        RoleBody::Union(_) => &[],
    }
}

fn role_schema_access(role: &Role) -> Access {
    grants(role)
        .last()
        .map_or(Access::Custom, |grant| grant.access)
}

fn cube_grants<'a>(role: &'a Role, cube: &str) -> impl Iterator<Item = &'a CubeGrant> {
    grants(role)
        .iter()
        .flat_map(|grant| &grant.cube_grants)
        .filter(move |grant| grant.cube.eq_ignore_ascii_case(cube))
}

fn role_cube_access(role: &Role, cube: &CubeIndex) -> Access {
    if let Some(grant) = cube_grants(role, &cube.name).last() {
        return grant.access;
    }
    if role_schema_access(role) == Access::All {
        Access::All
    } else {
        Access::None
    }
}

fn role_dimension_grant<'a>(
    role: &'a Role,
    cube: &str,
    dimension: &str,
) -> Option<&'a DimensionGrant> {
    cube_grants(role, cube)
        .flat_map(|grant| &grant.dimension_grants)
        .filter(|grant| {
            grant.dimension.eq_ignore_ascii_case(dimension)
                || grant
                    .dimension
                    .eq_ignore_ascii_case(&quote_segments_str(&[dimension]))
        })
        .last()
}

fn role_hierarchy_grant<'a>(
    role: &'a Role,
    cube: &str,
    hierarchy: &str,
) -> Option<&'a HierarchyGrant> {
    cube_grants(role, cube)
        .flat_map(|grant| &grant.hierarchy_grants)
        .filter(|grant| grant.hierarchy.eq_ignore_ascii_case(hierarchy))
        .last()
}

fn role_dimension_access(role: &Role, cube: &CubeIndex, dimension: &DimensionIndex) -> Access {
    let explicit = role_dimension_grant(role, &cube.name, &dimension.unique_name);
    let has_hierarchy_grants = dimension
        .hierarchies
        .iter()
        .any(|hierarchy| role_hierarchy_grant(role, &cube.name, &hierarchy.unique_name).is_some());
    if has_hierarchy_grants
        && explicit.is_none_or(|grant| matches!(grant.access, Access::None | Access::Custom))
    {
        let accessible = dimension.hierarchies.iter().any(|hierarchy| {
            role_hierarchy_grant(role, &cube.name, &hierarchy.unique_name)
                .is_some_and(|grant| grant.access != Access::None)
        });
        return if accessible {
            Access::Custom
        } else {
            Access::None
        };
    }
    if let Some(grant) = explicit {
        return if grant.access == Access::Custom {
            Access::None
        } else {
            grant.access
        };
    }
    let cube_access = role_cube_access(role, cube);
    let schema_access = role_schema_access(role);
    if cube_access == Access::All
        || schema_access == Access::All
        || (schema_access == Access::AllDimensions && cube_access != Access::None)
    {
        Access::All
    } else {
        Access::None
    }
}

fn role_hierarchy_constraint(
    role: &Role,
    cube: &CubeIndex,
    hierarchy: &HierarchyIndex,
) -> HierarchyConstraint {
    let explicit = role_hierarchy_grant(role, &cube.name, &hierarchy.unique_name);
    let access = explicit.map_or_else(
        || {
            let dimension = cube
                .dimensions
                .iter()
                .find(|dimension| {
                    dimension
                        .hierarchies
                        .iter()
                        .any(|candidate| std::ptr::eq(candidate, hierarchy))
                })
                .expect("hierarchy belongs to a dimension in its cube");
            if role_dimension_access(role, cube, dimension) == Access::All {
                Access::All
            } else {
                Access::None
            }
        },
        |grant| grant.access,
    );
    let top_level = explicit.and_then(|grant| grant.top_level.as_deref());
    let bottom_level = explicit.and_then(|grant| grant.bottom_level.as_deref());
    let top_depth = top_level
        .map(|level| hierarchy.level(level).expect("validated topLevel").depth)
        .unwrap_or(0);
    let bottom_depth = bottom_level
        .map(|level| hierarchy.level(level).expect("validated bottomLevel").depth)
        .unwrap_or(hierarchy.max_depth());
    let members = if access == Access::Custom {
        explicit.map_or_else(Vec::new, |grant| {
            effective_member_grants(grant, hierarchy, top_depth, bottom_depth)
        })
    } else {
        Vec::new()
    };
    HierarchyConstraint {
        hierarchy: hierarchy.unique_name.clone(),
        dimension: hierarchy.dimension_unique_name.clone(),
        access,
        top_level: top_level.map(str::to_owned),
        bottom_level: bottom_level.map(str::to_owned),
        top_depth,
        bottom_depth,
        rollup_policy: explicit.map_or(RollupPolicy::Hidden, |grant| grant.rollup_policy),
        members,
    }
}

fn role_member_access(
    role: &Role,
    cube: &CubeIndex,
    hierarchy: &HierarchyIndex,
    member: &MemberPath,
) -> Access {
    let constraint = role_hierarchy_constraint(role, cube, hierarchy);
    if constraint.access != Access::Custom {
        return constraint.access;
    }
    if member.depth < constraint.top_depth || member.depth > constraint.bottom_depth {
        return Access::None;
    }
    let explicit = role_hierarchy_grant(role, &cube.name, &hierarchy.unique_name)
        .expect("custom hierarchy access requires an explicit grant");
    if let Some(grant) = constraint
        .members
        .iter()
        .find(|grant| grant.member.eq_ignore_ascii_case(&member.unique_name))
    {
        return match grant.access {
            Access::None => Access::None,
            Access::All => Access::All,
            Access::Custom | Access::Restricted => Access::Custom,
            other => other,
        };
    }
    for length in (hierarchy.unique_segments.len()..member.segments.len()).rev() {
        let ancestor = quote_segments(&member.segments[..length]);
        if let Some(grant) = constraint
            .members
            .iter()
            .find(|grant| grant.member.eq_ignore_ascii_case(&ancestor))
        {
            return match grant.access {
                Access::All | Access::Restricted => Access::All,
                _ => Access::None,
            };
        }
    }
    if explicit.member_grants.is_empty() {
        Access::All
    } else {
        Access::None
    }
}

fn effective_member_grants(
    grant: &HierarchyGrant,
    hierarchy: &HierarchyIndex,
    top_depth: usize,
    bottom_depth: usize,
) -> Vec<MemberConstraint> {
    let mut effective: Vec<MemberConstraint> = Vec::new();
    for member_grant in &grant.member_grants {
        apply_member_grant(
            &mut effective,
            member_grant,
            hierarchy,
            top_depth,
            bottom_depth,
        );
    }
    effective
}

fn apply_member_grant(
    effective: &mut Vec<MemberConstraint>,
    grant: &MemberGrant,
    hierarchy: &HierarchyIndex,
    top_depth: usize,
    bottom_depth: usize,
) {
    let Ok(segments) = parse_unique_name(&grant.member) else {
        return;
    };
    effective.retain(|existing| match parse_unique_name(&existing.member) {
        Ok(existing_segments) => !path_is_equal_or_descendant(&existing_segments, &segments),
        Err(_) => true,
    });
    effective.push(MemberConstraint {
        member: grant.member.clone(),
        access: grant.access,
        descendants: true,
        implicit: false,
    });

    for length in (hierarchy.unique_segments.len()..segments.len()).rev() {
        let ancestor_segments = &segments[..length];
        let depth = member_depth(ancestor_segments, hierarchy);
        if depth < top_depth || depth > bottom_depth {
            continue;
        }
        let ancestor = quote_segments(ancestor_segments);
        let existing = effective
            .iter_mut()
            .find(|existing| existing.member.eq_ignore_ascii_case(&ancestor));
        match grant.access {
            Access::All => match existing {
                Some(existing) if existing.access == Access::None => {
                    existing.access = Access::Custom;
                    existing.descendants = false;
                    existing.implicit = true;
                }
                None => effective.push(MemberConstraint {
                    member: ancestor,
                    access: Access::Custom,
                    descendants: false,
                    implicit: true,
                }),
                _ => {}
            },
            Access::None => match existing {
                Some(existing) if existing.access == Access::None => {
                    existing.access = Access::Custom;
                    existing.descendants = false;
                    existing.implicit = true;
                }
                Some(existing)
                    if matches!(existing.access, Access::Custom | Access::Restricted) => {}
                Some(existing) => {
                    existing.access = Access::Restricted;
                    existing.descendants = true;
                }
                None => effective.push(MemberConstraint {
                    member: ancestor,
                    access: Access::Restricted,
                    descendants: true,
                    implicit: true,
                }),
            },
            _ => {}
        }
    }
}

fn default_slicer_members(members: &[MemberConstraint]) -> Vec<MemberConstraint> {
    members
        .iter()
        .filter(|member| {
            matches!(member.access, Access::All | Access::Restricted)
                && !member.implicit
                && !members.iter().any(|candidate| {
                    matches!(candidate.access, Access::All | Access::Restricted)
                        && candidate.member != member.member
                        && match (
                            parse_unique_name(&member.member),
                            parse_unique_name(&candidate.member),
                        ) {
                            (Ok(member_path), Ok(candidate_path)) => {
                                path_is_equal_or_descendant(&member_path, &candidate_path)
                            }
                            _ => false,
                        }
                })
        })
        .cloned()
        .collect()
}

#[derive(Clone, Debug)]
struct MemberPath {
    unique_name: String,
    segments: Vec<String>,
    depth: usize,
}

impl MemberPath {
    fn new(
        unique_name: &str,
        segments: Vec<String>,
        hierarchy: &HierarchyIndex,
    ) -> Result<Self, SecurityError> {
        if !segments_start_with(&segments, &hierarchy.unique_segments)
            || segments.len() <= hierarchy.unique_segments.len()
        {
            return Err(SecurityError::UnknownMember(unique_name.to_owned()));
        }
        let depth = member_depth(&segments, hierarchy);
        Ok(Self {
            unique_name: unique_name.to_owned(),
            segments,
            depth,
        })
    }
}

fn member_depth(segments: &[String], hierarchy: &HierarchyIndex) -> usize {
    let suffix = &segments[hierarchy.unique_segments.len()..];
    if hierarchy.has_all {
        if suffix.len() == 1
            && (hierarchy
                .all_member_names
                .iter()
                .any(|name| name.eq_ignore_ascii_case(&suffix[0]))
                || suffix[0].to_ascii_lowercase().starts_with("all "))
        {
            0
        } else {
            suffix.len()
        }
    } else {
        suffix.len().saturating_sub(1)
    }
}

fn path_is_equal_or_descendant(candidate: &[String], ancestor: &[String]) -> bool {
    candidate.len() >= ancestor.len() && segments_start_with(candidate, ancestor)
}

fn segments_start_with(segments: &[String], prefix: &[String]) -> bool {
    segments.len() >= prefix.len()
        && segments
            .iter()
            .zip(prefix)
            .all(|(segment, prefix)| segment.eq_ignore_ascii_case(prefix))
}

fn parse_unique_name(name: &str) -> Result<Vec<String>, SecurityError> {
    let bytes = name.as_bytes();
    let mut position = 0;
    let mut segments = Vec::new();
    while position < bytes.len() {
        if bytes[position] == b'[' {
            position += 1;
            let mut segment = String::new();
            let mut closed = false;
            while position < bytes.len() {
                if bytes[position] == b']' {
                    if bytes.get(position + 1) == Some(&b']') {
                        segment.push(']');
                        position += 2;
                    } else {
                        position += 1;
                        closed = true;
                        break;
                    }
                } else {
                    let character = name[position..]
                        .chars()
                        .next()
                        .expect("position is in bounds");
                    segment.push(character);
                    position += character.len_utf8();
                }
            }
            if !closed || segment.is_empty() {
                return Err(SecurityError::UnknownMember(name.to_owned()));
            }
            segments.push(segment);
        } else {
            let start = position;
            while position < bytes.len() && bytes[position] != b'.' {
                position += 1;
            }
            let segment = name[start..position].trim();
            if segment.is_empty() || segment.contains(['[', ']']) {
                return Err(SecurityError::UnknownMember(name.to_owned()));
            }
            segments.push(segment.to_owned());
        }
        if position == bytes.len() {
            break;
        }
        if bytes[position] != b'.' {
            return Err(SecurityError::UnknownMember(name.to_owned()));
        }
        position += 1;
        if position == bytes.len() {
            return Err(SecurityError::UnknownMember(name.to_owned()));
        }
    }
    if segments.is_empty() {
        Err(SecurityError::UnknownMember(name.to_owned()))
    } else {
        Ok(segments)
    }
}

fn quote_segments(segments: &[String]) -> String {
    quote_segments_str(&segments.iter().map(String::as_str).collect::<Vec<_>>())
}

fn quote_segments_str(segments: &[&str]) -> String {
    segments
        .iter()
        .map(|name| format!("[{}]", name.replace(']', "]]")))
        .collect::<Vec<_>>()
        .join(".")
}

#[derive(Clone, Debug)]
struct SchemaIndex {
    cubes: Vec<CubeIndex>,
}

impl SchemaIndex {
    fn new(schema: &Schema) -> Self {
        let cubes = schema
            .cubes
            .iter()
            .map(|cube| CubeIndex::new(schema, cube))
            .collect();
        Self { cubes }
    }

    fn cube(&self, name: &str) -> Option<&CubeIndex> {
        self.cubes
            .iter()
            .find(|cube| cube.name.eq_ignore_ascii_case(name))
    }

    fn matching_hierarchies(&self, segments: &[String]) -> Vec<(&CubeIndex, &HierarchyIndex)> {
        let mut matches = Vec::new();
        for cube in &self.cubes {
            if let Some(hierarchy) = cube.matching_hierarchy(segments) {
                matches.push((cube, hierarchy));
            }
        }
        matches
    }
}

#[derive(Clone, Debug)]
struct CubeIndex {
    name: String,
    dimensions: Vec<DimensionIndex>,
}

impl CubeIndex {
    fn new(schema: &Schema, cube: &Cube) -> Self {
        let mut dimensions = Vec::new();
        for usage in &cube.dimensions {
            match usage {
                mondrian_schema::CubeDimension::Shared { name, source, .. } => {
                    if let Some(dimension) = schema.dimension(source) {
                        dimensions.push(DimensionIndex::new(name, dimension));
                    }
                }
                mondrian_schema::CubeDimension::Private(dimension) => {
                    dimensions.push(DimensionIndex::new(&dimension.name, dimension));
                }
            }
        }
        if !dimensions
            .iter()
            .any(|dimension| dimension.name == "Measures")
        {
            dimensions.push(DimensionIndex::measures());
        }
        Self {
            name: cube.name.clone(),
            dimensions,
        }
    }

    fn dimension(&self, name: &str) -> Option<&DimensionIndex> {
        self.dimensions.iter().find(|dimension| {
            dimension.name.eq_ignore_ascii_case(name)
                || dimension.unique_name.eq_ignore_ascii_case(name)
        })
    }

    fn hierarchy(&self, name: &str) -> Option<&HierarchyIndex> {
        self.dimensions
            .iter()
            .flat_map(|dimension| &dimension.hierarchies)
            .find(|hierarchy| hierarchy.unique_name.eq_ignore_ascii_case(name))
    }

    fn matching_hierarchy(&self, segments: &[String]) -> Option<&HierarchyIndex> {
        self.dimensions
            .iter()
            .flat_map(|dimension| &dimension.hierarchies)
            .filter(|hierarchy| {
                segments.len() > hierarchy.unique_segments.len()
                    && segments_start_with(segments, &hierarchy.unique_segments)
            })
            .max_by_key(|hierarchy| hierarchy.unique_segments.len())
    }
}

#[derive(Clone, Debug)]
struct DimensionIndex {
    name: String,
    unique_name: String,
    hierarchies: Vec<HierarchyIndex>,
}

impl DimensionIndex {
    fn new(name: &str, dimension: &Dimension) -> Self {
        let unique_name = quote_segments_str(&[name]);
        let hierarchies = dimension
            .hierarchies
            .iter()
            .map(|hierarchy| HierarchyIndex::new(name, &unique_name, hierarchy))
            .collect();
        Self {
            name: name.to_owned(),
            unique_name,
            hierarchies,
        }
    }

    fn measures() -> Self {
        let unique_name = "[Measures]".to_owned();
        let hierarchy = HierarchyIndex {
            dimension_unique_name: unique_name.clone(),
            unique_name: unique_name.clone(),
            unique_segments: vec!["Measures".to_owned()],
            levels: vec![LevelIndex {
                unique_name: unique_name.clone(),
                depth: 0,
            }],
            has_all: false,
            all_member_names: Vec::new(),
        };
        Self {
            name: "Measures".to_owned(),
            unique_name,
            hierarchies: vec![hierarchy],
        }
    }
}

#[derive(Clone, Debug)]
struct HierarchyIndex {
    dimension_unique_name: String,
    unique_name: String,
    unique_segments: Vec<String>,
    levels: Vec<LevelIndex>,
    has_all: bool,
    all_member_names: Vec<String>,
}

impl HierarchyIndex {
    fn new(dimension_name: &str, dimension_unique_name: &str, hierarchy: &Hierarchy) -> Self {
        let hierarchy_name = hierarchy.display_name(dimension_name);
        let unique_segments = if hierarchy_name.eq_ignore_ascii_case(dimension_name) {
            vec![dimension_name.to_owned()]
        } else {
            vec![dimension_name.to_owned(), hierarchy_name.clone()]
        };
        let unique_name = quote_segments(&unique_segments);
        let first_depth = usize::from(hierarchy.has_all);
        let levels = hierarchy
            .levels
            .iter()
            .enumerate()
            .map(|(index, level)| LevelIndex {
                unique_name: format!("{unique_name}.{}", quote_segments_str(&[&level.name])),
                depth: first_depth + index,
            })
            .collect();
        let all_member_names = vec![
            hierarchy.all_caption(dimension_name),
            format!("All {dimension_name}s"),
        ];
        Self {
            dimension_unique_name: dimension_unique_name.to_owned(),
            unique_name,
            unique_segments,
            levels,
            has_all: hierarchy.has_all,
            all_member_names,
        }
    }

    fn level(&self, name: &str) -> Result<&LevelIndex, SecurityError> {
        self.levels
            .iter()
            .find(|level| level.unique_name.eq_ignore_ascii_case(name))
            .ok_or_else(|| SecurityError::UnknownLevel {
                hierarchy: self.unique_name.clone(),
                level: name.to_owned(),
            })
    }

    fn max_depth(&self) -> usize {
        self.levels
            .iter()
            .map(|level| level.depth)
            .max()
            .unwrap_or(0)
    }
}

#[derive(Clone, Debug)]
struct LevelIndex {
    unique_name: String,
    depth: usize,
}
