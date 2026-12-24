use mondrian_schema::Schema;
use mondrian_security::{Access, AccessContext, SchemaAccess, SecurityError};
use std::path::Path;

fn foodmart() -> SchemaAccess {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../demo/FoodMart.xml");
    let schema = Schema::from_file(path).unwrap();
    SchemaAccess::from_schema(&schema).unwrap()
}

#[test]
fn parses_real_roles_and_lookup_is_case_insensitive() {
    let access = foodmart();
    assert_eq!(access.roles().len(), 3);
    assert_eq!(access.role("administrator").unwrap().name, "Administrator");
    assert_eq!(access.role("NO HR CUBE").unwrap().name, "No HR Cube");
    assert!(matches!(
        access.role("missing"),
        Err(SecurityError::UnknownRole(role)) if role == "missing"
    ));
}

#[test]
fn administrator_and_no_hr_cube_have_expected_cube_access() {
    let access = foodmart();
    let administrator = access.profile("Administrator").unwrap();
    assert_eq!(administrator.schema_access(), Access::All);
    assert_eq!(administrator.cube_access("Sales").unwrap(), Access::All);
    assert_eq!(administrator.cube_access("HR").unwrap(), Access::All);
    assert_eq!(
        administrator.dimension_access("Sales", "Store").unwrap(),
        Access::All
    );
    assert_eq!(
        administrator.visible_member("[Store].[USA].[CA]").unwrap(),
        Access::All
    );
    assert!(
        administrator
            .required_filters("Sales", &AccessContext::default())
            .unwrap()
            .is_unrestricted()
    );

    let no_hr = access.profile("No HR Cube").unwrap();
    assert_eq!(no_hr.cube_access("HR").unwrap(), Access::None);
    assert_eq!(no_hr.cube_access("Sales").unwrap(), Access::All);
}

#[test]
fn california_manager_combines_grants_denials_levels_and_implicit_parents() {
    let access = foodmart();
    let role = access.profile("california manager").unwrap();
    assert_eq!(role.cube_access("Sales").unwrap(), Access::All);
    assert_eq!(role.cube_access("HR").unwrap(), Access::None);
    assert_eq!(
        role.dimension_access("Sales", "Store").unwrap(),
        Access::Custom
    );
    assert_eq!(
        role.dimension_access("Sales", "Customers").unwrap(),
        Access::Custom
    );
    assert_eq!(
        role.dimension_access("Sales", "Gender").unwrap(),
        Access::None
    );

    assert_eq!(
        role.visible_member("[Store].[USA]").unwrap(),
        Access::Custom
    );
    assert_eq!(
        role.visible_member("[Store].[USA].[CA]").unwrap(),
        Access::Custom
    );
    assert_eq!(
        role.visible_member("[Store].[USA].[CA].[San Francisco]")
            .unwrap(),
        Access::All
    );
    assert_eq!(
        role.visible_member("[Store].[USA].[CA].[Los Angeles]")
            .unwrap(),
        Access::None
    );
    assert_eq!(
        role.visible_member("[Store].[USA].[CA].[Los Angeles].[Store 7]")
            .unwrap(),
        Access::None
    );
    assert_eq!(
        role.visible_member("[Store].[USA].[OR]").unwrap(),
        Access::None
    );

    assert_eq!(
        role.visible_member("[Customers].[USA].[CA].[San Francisco]")
            .unwrap(),
        Access::All
    );
    assert_eq!(
        role.visible_member("[Customers].[USA].[CA].[Los Angeles]")
            .unwrap(),
        Access::None
    );
    assert_eq!(
        role.visible_member("[Customers].[USA].[CA].[San Francisco].[Customer 1]")
            .unwrap(),
        Access::None
    );
    assert_eq!(role.visible_member("[Gender].[M]").unwrap(), Access::None);
    assert!(matches!(
        role.visible_member("[No Such Hierarchy].[Member]"),
        Err(SecurityError::UnknownMember(_))
    ));
}

#[test]
fn required_filters_expose_slicer_include_exclude_and_level_bounds() {
    let access = foodmart();
    let role = access.profile("California manager").unwrap();
    let filters = role
        .required_filters("Sales", &AccessContext::default())
        .unwrap();
    assert_eq!(filters.access, Access::All);
    assert_eq!(filters.alternatives.len(), 1);
    let alternative = &filters.alternatives[0];
    assert!(alternative.default_slicer.iter().any(|member| {
        member.member == "[Store].[USA].[CA]"
            && matches!(member.access, Access::All | Access::Restricted)
    }));
    assert!(alternative.default_slicer.iter().any(|member| {
        member.member == "[Customers].[USA].[CA]"
            && matches!(member.access, Access::All | Access::Restricted)
    }));

    let store = alternative
        .hierarchies
        .iter()
        .find(|hierarchy| hierarchy.hierarchy == "[Store]")
        .unwrap();
    assert_eq!(store.top_depth, 1);
    assert_eq!(store.bottom_depth, 4);
    assert!(store.members.iter().any(|member| {
        member.member == "[Store].[USA]" && member.access == Access::Custom && member.implicit
    }));
    assert!(store.members.iter().any(|member| {
        member.member == "[Store].[USA].[CA].[Los Angeles]" && member.access == Access::None
    }));
    let customers = alternative
        .hierarchies
        .iter()
        .find(|hierarchy| hierarchy.hierarchy == "[Customers]")
        .unwrap();
    assert_eq!((customers.top_depth, customers.bottom_depth), (2, 3));

    let context = AccessContext::default().with_member("[Store].[USA].[CA]");
    let filters = role.required_filters("Sales", &context).unwrap();
    let slicer = &filters.alternatives[0].default_slicer;
    assert!(
        !slicer
            .iter()
            .any(|member| member.member == "[Store].[USA].[CA]")
    );
    assert!(
        slicer
            .iter()
            .any(|member| member.member == "[Customers].[USA].[CA]")
    );
}
