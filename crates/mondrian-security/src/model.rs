#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Access {
    None,
    Custom,
    Restricted,
    AllDimensions,
    All,
}

impl Access {
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "none" => Some(Self::None),
            "custom" => Some(Self::Custom),
            "restricted" => Some(Self::Restricted),
            "all_dimensions" => Some(Self::AllDimensions),
            "all" => Some(Self::All),
            _ => None,
        }
    }

    pub fn allows_metadata(self) -> bool {
        self != Self::None
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RollupPolicy {
    Hidden,
    Partial,
    #[default]
    Full,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Role {
    pub name: String,
    pub body: RoleBody,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RoleBody {
    Grants(Vec<SchemaGrant>),
    Union(Union),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Union {
    pub role_names: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SchemaGrant {
    pub access: Access,
    pub cube_grants: Vec<CubeGrant>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CubeGrant {
    pub cube: String,
    pub access: Access,
    pub dimension_grants: Vec<DimensionGrant>,
    pub hierarchy_grants: Vec<HierarchyGrant>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DimensionGrant {
    pub dimension: String,
    pub access: Access,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HierarchyGrant {
    pub hierarchy: String,
    pub access: Access,
    pub top_level: Option<String>,
    pub bottom_level: Option<String>,
    pub rollup_policy: RollupPolicy,
    pub member_grants: Vec<MemberGrant>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberGrant {
    pub member: String,
    pub access: Access,
}
