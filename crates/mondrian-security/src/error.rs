use thiserror::Error;

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum SecurityError {
    #[error("invalid role XML: {0}")]
    Xml(String),
    #[error("unknown role `{0}`")]
    UnknownRole(String),
    #[error("duplicate role `{0}`")]
    DuplicateRole(String),
    #[error("role union cycle: {0}")]
    RoleCycle(String),
    #[error("unknown cube `{0}` in role grant")]
    UnknownCube(String),
    #[error("unknown dimension `{dimension}` in cube `{cube}`")]
    UnknownDimension { cube: String, dimension: String },
    #[error("unknown hierarchy `{hierarchy}` in cube `{cube}`")]
    UnknownHierarchy { cube: String, hierarchy: String },
    #[error("unknown level `{level}` in hierarchy `{hierarchy}`")]
    UnknownLevel { hierarchy: String, level: String },
    #[error("unknown or invalid member unique name `{0}`")]
    UnknownMember(String),
    #[error("member `{member}` does not belong to hierarchy `{hierarchy}`")]
    MemberHierarchyMismatch { member: String, hierarchy: String },
    #[error("invalid access `{access}` for {element}")]
    InvalidAccess {
        element: &'static str,
        access: String,
    },
    #[error("invalid role grant: {0}")]
    InvalidGrant(String),
}
