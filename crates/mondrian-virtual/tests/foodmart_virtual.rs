use mondrian_schema::Schema;
use mondrian_virtual::{
    DimensionConstraint, DimensionKind, DimensionSelection, EvaluationStage, MeasureKind,
    MergeStrategy, NativeEligibility, PlanRequest, Planner, SegmentStatus, VirtualCubeCatalog,
    VirtualError,
};
use std::path::Path;

fn foodmart() -> VirtualCubeCatalog {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../demo/FoodMart.xml");
    let schema = Schema::from_file(path).unwrap();
    VirtualCubeCatalog::from_schema(&schema).unwrap()
}

#[test]
fn parses_and_validates_the_real_warehouse_and_sales_cube() {
    let catalog = foodmart();
    let model = catalog.get("warehouse and sales").unwrap();
    assert_eq!(model.base_cubes, ["Sales", "Warehouse"]);
    assert_eq!(model.dimensions.len(), 11);
    assert_eq!(model.measures.len(), 14);
    assert_eq!(model.calculated_measures.len(), 1);
    assert_eq!(model.default_measure, "Store Sales");

    assert_eq!(model.dimension("Product").unwrap().bindings.len(), 2);
    assert!(model.dimension("Product").unwrap().shared);
    assert_eq!(model.dimension("Customers").unwrap().bindings.len(), 1);
    assert!(matches!(
        model.dimension("Customers").unwrap().bindings[0].kind,
        DimensionKind::Private
    ));
    assert_eq!(model.dimension("Warehouse").unwrap().bindings.len(), 1);
    assert!(matches!(
        model.measure("Profit").unwrap().kind,
        MeasureKind::Calculated { .. }
    ));
    assert!(matches!(
        model.measure("Warehouse Profit").unwrap().kind,
        MeasureKind::Stored {
            expression: Some(_),
            ..
        }
    ));
}

#[test]
fn plans_segments_and_full_outer_merge_in_deterministic_order() {
    let catalog = foodmart();
    let model = catalog.get("Warehouse and Sales").unwrap();
    let plan = Planner::new(model)
        .plan(&PlanRequest::new(&["Warehouse Sales", "Unit Sales"]))
        .unwrap();
    assert_eq!(
        plan.segments
            .iter()
            .map(|segment| segment.cube.as_str())
            .collect::<Vec<_>>(),
        ["Sales", "Warehouse"]
    );
    assert_eq!(plan.segments[0].measures, ["Unit Sales"]);
    assert_eq!(plan.segments[1].measures, ["Warehouse Sales"]);
    assert_eq!(
        plan.merge,
        MergeStrategy::FullOuterJoin {
            keys: vec!["Product".to_owned(), "Store".to_owned(), "Time".to_owned()],
            segment_order: vec!["Sales".to_owned(), "Warehouse".to_owned()],
        }
    );
    assert!(
        plan.segments[0]
            .non_joining_dimensions
            .iter()
            .any(|dimension| dimension.dimension == "Warehouse")
    );
    assert!(
        plan.segments[1]
            .non_joining_dimensions
            .iter()
            .any(|dimension| dimension.dimension == "Customers")
    );
}

#[test]
fn calculated_measures_are_split_between_base_and_post_merge_stages() {
    let catalog = foodmart();
    let model = catalog.get("Warehouse and Sales").unwrap();
    let plan = Planner::new(model)
        .plan(&PlanRequest::new(&["Profit Per Unit Shipped"]))
        .unwrap();
    assert_eq!(plan.calculated_measures.len(), 2);
    assert_eq!(plan.calculated_measures[0].measure, "Profit");
    assert_eq!(plan.calculated_measures[0].stage, EvaluationStage::BaseCube);
    assert_eq!(
        plan.calculated_measures[1].measure,
        "Profit Per Unit Shipped"
    );
    assert_eq!(
        plan.calculated_measures[1].stage,
        EvaluationStage::PostMerge
    );
    assert_eq!(plan.segments[0].measures, ["Store Cost", "Store Sales"]);
    assert_eq!(plan.segments[1].measures, ["Units Shipped"]);
}

#[test]
fn expression_measures_and_native_constraints_are_explicitly_handled() {
    let catalog = foodmart();
    let model = catalog.get("Warehouse and Sales").unwrap();
    let planner = Planner::new(model);
    assert!(matches!(
        planner.plan(&PlanRequest::new(&["Warehouse Profit"])),
        Err(VirtualError::UnsupportedMeasureExpression { .. })
    ));

    let native = planner
        .plan(
            &PlanRequest::new(&["Unit Sales", "Warehouse Sales"])
                .with_native_cross_join(&["Product", "Time"]),
        )
        .unwrap()
        .native_cross_join
        .unwrap();
    assert_eq!(native.eligibility, NativeEligibility::Compatible);

    let native = planner
        .plan(
            &PlanRequest::new(&["Warehouse Sales"]).with_native_cross_join(&["Gender", "Product"]),
        )
        .unwrap()
        .native_cross_join
        .unwrap();
    assert_eq!(native.eligibility, NativeEligibility::Decomposed);
    assert_eq!(native.groups[0].dimensions, ["Product"]);
    assert_eq!(native.groups[0].omitted_non_joining_dimensions, ["Gender"]);

    let request = PlanRequest::new(&["Unit Sales"])
        .with_constraint(DimensionConstraint {
            dimension: "Warehouse".to_owned(),
            selection: DimensionSelection::Members(vec!["[Warehouse].[USA]".to_owned()]),
        })
        .with_native_cross_join(&["Warehouse", "Product"]);
    let plan = planner.plan(&request).unwrap();
    assert_eq!(plan.segments[0].status, SegmentStatus::Empty);
    assert_eq!(
        plan.native_cross_join.unwrap().eligibility,
        NativeEligibility::Unsupported
    );
}
