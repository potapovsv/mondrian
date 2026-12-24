use crate::{
    Access, CubeGrant, DimensionGrant, HierarchyGrant, MemberGrant, Role, RoleBody, RollupPolicy,
    SchemaGrant, SecurityError, Union,
};
use mondrian_schema::{XmlDocument, XmlElement};

pub fn parse_roles(document: &XmlDocument) -> Result<Vec<Role>, SecurityError> {
    if document.root.name != "Schema" {
        return Err(SecurityError::Xml(format!(
            "expected Schema root, found {}",
            document.root.name
        )));
    }
    document
        .root
        .children_named("Role")
        .map(parse_role)
        .collect()
}

pub fn parse_role(element: &XmlElement) -> Result<Role, SecurityError> {
    if element.name != "Role" {
        return Err(SecurityError::Xml(format!(
            "expected Role element, found {}",
            element.name
        )));
    }
    let name = required(element, "name")?.to_owned();
    let grants = element
        .children_named("SchemaGrant")
        .map(parse_schema_grant)
        .collect::<Result<Vec<_>, _>>()?;
    let unions = element.children_named("Union").collect::<Vec<_>>();
    if unions.len() > 1 {
        return Err(SecurityError::InvalidGrant(format!(
            "role `{name}` has multiple Union elements"
        )));
    }
    let body = match unions.first() {
        Some(union) => {
            if !grants.is_empty() {
                return Err(SecurityError::InvalidGrant(format!(
                    "union role `{name}` cannot contain SchemaGrant"
                )));
            }
            let role_names = union
                .children_named("RoleUsage")
                .map(|usage| required(usage, "roleName").map(str::to_owned))
                .collect::<Result<Vec<_>, _>>()?;
            if role_names.is_empty() {
                return Err(SecurityError::InvalidGrant(format!(
                    "union role `{name}` has no RoleUsage elements"
                )));
            }
            RoleBody::Union(Union { role_names })
        }
        None => RoleBody::Grants(grants),
    };
    Ok(Role { name, body })
}

fn parse_schema_grant(element: &XmlElement) -> Result<SchemaGrant, SecurityError> {
    Ok(SchemaGrant {
        access: access(element)?,
        cube_grants: element
            .children_named("CubeGrant")
            .map(parse_cube_grant)
            .collect::<Result<Vec<_>, _>>()?,
    })
}

fn parse_cube_grant(element: &XmlElement) -> Result<CubeGrant, SecurityError> {
    Ok(CubeGrant {
        cube: required(element, "cube")?.to_owned(),
        access: access(element)?,
        dimension_grants: element
            .children_named("DimensionGrant")
            .map(parse_dimension_grant)
            .collect::<Result<Vec<_>, _>>()?,
        hierarchy_grants: element
            .children_named("HierarchyGrant")
            .map(parse_hierarchy_grant)
            .collect::<Result<Vec<_>, _>>()?,
    })
}

fn parse_dimension_grant(element: &XmlElement) -> Result<DimensionGrant, SecurityError> {
    Ok(DimensionGrant {
        dimension: required(element, "dimension")?.to_owned(),
        access: access(element)?,
    })
}

fn parse_hierarchy_grant(element: &XmlElement) -> Result<HierarchyGrant, SecurityError> {
    let rollup_policy = match element.attr("rollupPolicy") {
        Some(value) if value.eq_ignore_ascii_case("hidden") => RollupPolicy::Hidden,
        Some(value) if value.eq_ignore_ascii_case("partial") => RollupPolicy::Partial,
        Some(value) if value.eq_ignore_ascii_case("full") => RollupPolicy::Full,
        Some(value) => {
            return Err(SecurityError::Xml(format!(
                "invalid rollupPolicy `{value}`"
            )));
        }
        None => RollupPolicy::Full,
    };
    Ok(HierarchyGrant {
        hierarchy: required(element, "hierarchy")?.to_owned(),
        access: access(element)?,
        top_level: element.attr("topLevel").map(str::to_owned),
        bottom_level: element.attr("bottomLevel").map(str::to_owned),
        rollup_policy,
        member_grants: element
            .children_named("MemberGrant")
            .map(parse_member_grant)
            .collect::<Result<Vec<_>, _>>()?,
    })
}

fn parse_member_grant(element: &XmlElement) -> Result<MemberGrant, SecurityError> {
    Ok(MemberGrant {
        member: required(element, "member")?.to_owned(),
        access: access(element)?,
    })
}

fn access(element: &XmlElement) -> Result<Access, SecurityError> {
    let value = required(element, "access")?;
    Access::parse(value).ok_or_else(|| {
        SecurityError::Xml(format!(
            "invalid access `{value}` on {} element",
            element.name
        ))
    })
}

fn required<'a>(element: &'a XmlElement, name: &str) -> Result<&'a str, SecurityError> {
    element.attr(name).ok_or_else(|| {
        SecurityError::Xml(format!(
            "{} element is missing required `{name}` attribute",
            element.name
        ))
    })
}
