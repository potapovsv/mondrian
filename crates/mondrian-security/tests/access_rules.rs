use mondrian_schema::Schema;
use mondrian_security::{Access, AccessContext, SchemaAccess, SecurityError};

fn schema(roles: &str) -> Schema {
    Schema::parse(&format!(
        r#"<Schema name="Security">
  <Dimension name="Time">
    <Hierarchy hasAll="false" primaryKey="time_id">
      <Table name="time_by_day"/>
      <Level name="Year" column="year" uniqueMembers="true"/>
      <Level name="Quarter" column="quarter"/>
      <Level name="Month" column="month"/>
    </Hierarchy>
    <Hierarchy name="Weekly" hasAll="false" primaryKey="time_id">
      <Table name="time_by_day"/>
      <Level name="Year" column="year" uniqueMembers="true"/>
      <Level name="Week" column="week"/>
      <Level name="Day" column="day"/>
    </Hierarchy>
  </Dimension>
  <Cube name="Sales">
    <Table name="sales"/>
    <DimensionUsage name="Time" source="Time" foreignKey="time_id"/>
    <Measure name="Sales" column="sales" aggregator="sum"/>
  </Cube>
  {roles}
</Schema>"#
    ))
    .unwrap()
}

#[test]
fn hierarchy_unique_names_and_level_bounds_are_not_confused() {
    let schema = schema(
        r#"<Role name="Time role"><SchemaGrant access="none"><CubeGrant cube="Sales" access="all">
  <HierarchyGrant hierarchy="[Time]" access="custom" topLevel="[Time].[Year]" bottomLevel="[Time].[Quarter]">
    <MemberGrant member="[Time].[1997]" access="all"/>
  </HierarchyGrant>
  <HierarchyGrant hierarchy="[Time].[Weekly]" access="custom" topLevel="[Time].[Weekly].[Year]" bottomLevel="[Time].[Weekly].[Week]">
    <MemberGrant member="[Time].[Weekly].[1997]" access="all"/>
  </HierarchyGrant>
</CubeGrant></SchemaGrant></Role>"#,
    );
    let access = SchemaAccess::from_schema(&schema).unwrap();
    let role = access.profile("Time role").unwrap();
    assert_eq!(role.visible_member("[Time].[1997]").unwrap(), Access::All);
    assert_eq!(
        role.visible_member("[Time].[1997].[Q1]").unwrap(),
        Access::All
    );
    assert_eq!(
        role.visible_member("[Time].[1997].[Q1].[Jan]").unwrap(),
        Access::None
    );
    assert_eq!(
        role.visible_member("[Time].[Weekly].[1997]").unwrap(),
        Access::All
    );
    assert_eq!(
        role.visible_member("[Time].[Weekly].[1997].[4]").unwrap(),
        Access::All
    );
    assert_eq!(
        role.visible_member("[Time].[Weekly].[1997].[4].[10]")
            .unwrap(),
        Access::None
    );
    assert_eq!(
        role.level_access("Sales", "[Time].[Weekly]", "[Time].[Weekly].[Day]")
            .unwrap(),
        Access::None
    );
}

#[test]
fn union_combines_member_visibility_and_preserves_filter_alternatives() {
    let schema = schema(
        r#"<Role name="1997"><SchemaGrant access="none"><CubeGrant cube="Sales" access="all">
  <HierarchyGrant hierarchy="[Time]" access="custom"><MemberGrant member="[Time].[1997]" access="all"/></HierarchyGrant>
</CubeGrant></SchemaGrant></Role>
<Role name="1998"><SchemaGrant access="none"><CubeGrant cube="Sales" access="all">
  <HierarchyGrant hierarchy="[Time]" access="custom"><MemberGrant member="[Time].[1998]" access="all"/></HierarchyGrant>
</CubeGrant></SchemaGrant></Role>
<Role name="Both"><Union><RoleUsage roleName="1997"/><RoleUsage roleName="1998"/></Union></Role>"#,
    );
    let access = SchemaAccess::from_schema(&schema).unwrap();
    let role = access.profile("both").unwrap();
    assert_eq!(role.cube_access("Sales").unwrap(), Access::All);
    assert_eq!(role.visible_member("[Time].[1997]").unwrap(), Access::All);
    assert_eq!(role.visible_member("[Time].[1998]").unwrap(), Access::All);
    assert_eq!(role.visible_member("[Time].[1999]").unwrap(), Access::None);
    let filters = role
        .required_filters("Sales", &AccessContext::default())
        .unwrap();
    assert_eq!(filters.alternatives.len(), 2);
}

#[test]
fn cycles_and_unknown_union_roles_are_rejected() {
    let cyclic = schema(
        r#"<Role name="A"><Union><RoleUsage roleName="B"/></Union></Role>
<Role name="B"><Union><RoleUsage roleName="A"/></Union></Role>"#,
    );
    assert!(matches!(
        SchemaAccess::from_schema(&cyclic),
        Err(SecurityError::RoleCycle(_))
    ));

    let unknown = schema(r#"<Role name="A"><Union><RoleUsage roleName="missing"/></Union></Role>"#);
    assert!(matches!(
        SchemaAccess::from_schema(&unknown),
        Err(SecurityError::UnknownRole(role)) if role == "missing"
    ));
}

#[test]
fn member_grant_order_and_implicit_visible_parents_match_role_impl() {
    let schema = schema(
        r#"<Role name="Visible parent"><SchemaGrant access="none"><CubeGrant cube="Sales" access="all">
  <HierarchyGrant hierarchy="[Time]" access="custom">
    <MemberGrant member="[Time].[1997]" access="none"/>
    <MemberGrant member="[Time].[1997].[Q1]" access="all"/>
  </HierarchyGrant>
</CubeGrant></SchemaGrant></Role>
<Role name="Overridden"><SchemaGrant access="none"><CubeGrant cube="Sales" access="all">
  <HierarchyGrant hierarchy="[Time]" access="custom">
    <MemberGrant member="[Time].[1997].[Q1]" access="all"/>
    <MemberGrant member="[Time].[1997]" access="none"/>
  </HierarchyGrant>
</CubeGrant></SchemaGrant></Role>"#,
    );
    let access = SchemaAccess::from_schema(&schema).unwrap();
    let visible = access.profile("Visible parent").unwrap();
    assert_eq!(
        visible.visible_member("[Time].[1997]").unwrap(),
        Access::Custom
    );
    assert_eq!(
        visible.visible_member("[Time].[1997].[Q1]").unwrap(),
        Access::All
    );
    assert_eq!(
        visible.visible_member("[Time].[1997].[Q2]").unwrap(),
        Access::None
    );

    let overridden = access.profile("Overridden").unwrap();
    assert_eq!(
        overridden.visible_member("[Time].[1997]").unwrap(),
        Access::None
    );
    assert_eq!(
        overridden.visible_member("[Time].[1997].[Q1]").unwrap(),
        Access::None
    );
}

#[test]
fn all_dimensions_requires_an_accessible_cube() {
    let schema = schema(
        r#"<Role name="Dimensions"><SchemaGrant access="all_dimensions"><CubeGrant cube="Sales" access="custom"/></SchemaGrant></Role>"#,
    );
    let access = SchemaAccess::from_schema(&schema).unwrap();
    let role = access.profile("Dimensions").unwrap();
    assert_eq!(role.cube_access("Sales").unwrap(), Access::Custom);
    assert_eq!(role.dimension_access("Sales", "Time").unwrap(), Access::All);
    assert_eq!(role.visible_member("[Time].[1997]").unwrap(), Access::All);
}

#[test]
fn validates_references_and_malformed_members() {
    let unknown_member = schema(
        r#"<Role name="Bad"><SchemaGrant access="none"><CubeGrant cube="Sales" access="all">
  <HierarchyGrant hierarchy="[Time]" access="custom"><MemberGrant member="[Other].[1997]" access="all"/></HierarchyGrant>
</CubeGrant></SchemaGrant></Role>"#,
    );
    assert!(matches!(
        SchemaAccess::from_schema(&unknown_member),
        Err(SecurityError::MemberHierarchyMismatch { .. })
    ));

    let unknown_level = schema(
        r#"<Role name="Bad"><SchemaGrant access="none"><CubeGrant cube="Sales" access="all">
  <HierarchyGrant hierarchy="[Time]" access="custom" topLevel="[Time].[Missing]"/>
</CubeGrant></SchemaGrant></Role>"#,
    );
    assert!(matches!(
        SchemaAccess::from_schema(&unknown_level),
        Err(SecurityError::UnknownLevel { .. })
    ));

    let schema = schema(r#"<Role name="Empty"/>"#);
    let access = SchemaAccess::from_schema(&schema).unwrap();
    let role = access.profile("Empty").unwrap();
    assert!(matches!(
        role.visible_member("[Time]"),
        Err(SecurityError::UnknownMember(_))
    ));
    assert!(matches!(
        role.visible_member("[Time].[1997].broken]"),
        Err(SecurityError::UnknownMember(_))
    ));
}
