use mondrian_schema::Schema;
use mondrian_virtual::{
    ConstraintEffect, DimensionConstraint, DimensionSelection, EvaluationStage, MergeStrategy,
    NativeEligibility, PlanRequest, Planner, SegmentStatus, VirtualCubeCatalog, VirtualError,
};

fn synthetic_schema(virtual_xml: &str) -> Schema {
    Schema::parse(&format!(
        r#"<Schema name="Virtual tests">
  <Dimension name="Shared"><Hierarchy hasAll="true"><Table name="shared"/><Level name="Key" column="key"/></Hierarchy></Dimension>
  <Cube name="A"><Table name="fact_a"/>
    <DimensionUsage name="Shared" source="Shared" foreignKey="shared_id"/>
    <Dimension name="Private" foreignKey="private_id"><Hierarchy hasAll="true"><Table name="private"/><Level name="Key" column="key"/></Hierarchy></Dimension>
    <Measure name="A1" column="a1" aggregator="sum"/>
    <Measure name="A2" column="a2" aggregator="sum"/>
    <CalculatedMember name="CalcA" dimension="Measures" formula="[Measures].[A1] + [Measures].[A2]"/>
    <CalculatedMember name="Cycle1" dimension="Measures" formula="[Measures].[Cycle2]"/>
    <CalculatedMember name="Cycle2" dimension="Measures" formula="[Measures].[Cycle1]"/>
  </Cube>
  <Cube name="B"><Table name="fact_b"/>
    <DimensionUsage name="Shared" source="Shared" foreignKey="shared_id"/>
    <Measure name="B1" column="b1" aggregator="sum"/>
  </Cube>
  {virtual_xml}
</Schema>"#
    ))
    .unwrap()
}

fn synthetic(virtual_xml: &str) -> VirtualCubeCatalog {
    VirtualCubeCatalog::from_schema(&synthetic_schema(virtual_xml)).unwrap()
}

fn basic_virtual(extra: &str) -> String {
    format!(
        r#"<VirtualCube name="V" defaultMeasure="A1">
  <VirtualCubeDimension name="Shared"/>
  <VirtualCubeDimension cubeName="A" name="Private"/>
  <VirtualCubeMeasure cubeName="A" name="[Measures].[A1]"/>
  <VirtualCubeMeasure cubeName="A" name="[Measures].[A2]" visible="false"/>
  <VirtualCubeMeasure cubeName="A" name="[Measures].[CalcA]"/>
  <VirtualCubeMeasure cubeName="B" name="[Measures].[B1]"/>
  <CalculatedMember name="Cross" dimension="Measures" formula="[Measures].[A1] / [Measures].[B1]"/>
  {extra}
</VirtualCube>"#
    )
}

#[test]
fn multiple_measures_and_merge_order_do_not_depend_on_request_order() {
    let catalog = synthetic(&basic_virtual(""));
    let model = catalog.get("V").unwrap();
    let plan = Planner::new(model)
        .plan(&PlanRequest::new(&["B1", "A1"]))
        .unwrap();
    assert_eq!(
        plan.merge,
        MergeStrategy::FullOuterJoin {
            keys: vec!["Shared".to_owned()],
            segment_order: vec!["A".to_owned(), "B".to_owned()],
        }
    );
    assert_eq!(plan.segments[0].cube, "A");
    assert_eq!(plan.segments[1].cube, "B");
}

#[test]
fn private_and_unrelated_dimensions_propagate_or_empty_segments() {
    let catalog = synthetic(&basic_virtual(""));
    let model = catalog.get("V").unwrap();
    let request = PlanRequest::new(&["A1", "B1"]).with_constraint(DimensionConstraint {
        dimension: "Private".to_owned(),
        selection: DimensionSelection::Members(vec!["[Private].[X]".to_owned()]),
    });
    let plan = Planner::new(model).plan(&request).unwrap();
    assert_eq!(
        plan.segments[0].constraints[0].effect,
        ConstraintEffect::Applied
    );
    assert_eq!(plan.segments[1].status, SegmentStatus::Empty);
    assert_eq!(
        plan.segments[1].constraints[0].effect,
        ConstraintEffect::EmptySegment
    );

    let catalog = synthetic(&basic_virtual(
        "<CubeUsages><CubeUsage cubeName=\"B\" ignoreUnrelatedDimensions=\"true\"/></CubeUsages>",
    ));
    let model = catalog.get("V").unwrap();
    let plan = Planner::new(model).plan(&request).unwrap();
    assert_eq!(plan.segments[1].status, SegmentStatus::Ready);
    assert_eq!(
        plan.segments[1].constraints[0].effect,
        ConstraintEffect::ForcedToAll
    );
    assert_eq!(
        plan.segments[1].constraints[0].selection,
        DimensionSelection::All
    );
}

#[test]
fn calculated_measures_and_native_compatibility_are_planned_conservatively() {
    let catalog = synthetic(&basic_virtual(""));
    let model = catalog.get("V").unwrap();
    assert!(
        !model
            .measures
            .iter()
            .find(|measure| measure.resolution.name == "A2")
            .unwrap()
            .visible
    );
    let plan = Planner::new(model)
        .plan(&PlanRequest::new(&["CalcA", "Cross"]))
        .unwrap();
    let calc_a = plan
        .calculated_measures
        .iter()
        .find(|calc| calc.measure == "CalcA")
        .unwrap();
    assert_eq!(calc_a.stage, EvaluationStage::BaseCube);
    let cross = plan
        .calculated_measures
        .iter()
        .find(|calc| calc.measure == "Cross")
        .unwrap();
    assert_eq!(cross.stage, EvaluationStage::PostMerge);

    let native = Planner::new(model)
        .plan(&PlanRequest::new(&["A1"]).with_native_cross_join(&["Shared", "Private"]))
        .unwrap()
        .native_cross_join
        .unwrap();
    assert_eq!(native.eligibility, NativeEligibility::Compatible);

    let native = Planner::new(model)
        .plan(&PlanRequest::new(&["CalcA"]).with_native_cross_join(&["Shared"]))
        .unwrap()
        .native_cross_join
        .unwrap();
    assert_eq!(native.eligibility, NativeEligibility::Unsupported);
    assert!(native.rejection_reasons[0].contains("calculated measures"));
}

#[test]
fn non_conforming_joins_and_invalid_references_are_typed_errors() {
    let catalog = synthetic(&basic_virtual(""));
    assert!(matches!(
        Planner::new(catalog.get("V").unwrap()).plan(&PlanRequest::new(&["Cycle1"])),
        Err(VirtualError::MissingMeasure { .. })
    ));

    let no_shared = r#"<VirtualCube name="NoJoin">
      <VirtualCubeDimension cubeName="A" name="Private"/>
      <VirtualCubeMeasure cubeName="A" name="[Measures].[A1]"/>
      <VirtualCubeMeasure cubeName="B" name="[Measures].[B1]"/>
    </VirtualCube>"#;
    let schema = Schema::parse(&format!(
        r#"<Schema name="NoJoin"><Cube name="A"><Table name="a"/><Dimension name="Private"><Hierarchy><Level name="K" column="k"/></Hierarchy></Dimension><Measure name="A1" column="a" aggregator="sum"/></Cube><Cube name="B"><Table name="b"/><Dimension name="Other"><Hierarchy><Level name="K" column="k"/></Hierarchy></Dimension><Measure name="B1" column="b" aggregator="sum"/></Cube>{no_shared}</Schema>"#
    ))
    .unwrap();
    let catalog = VirtualCubeCatalog::from_schema(&schema).unwrap();
    assert!(matches!(
        Planner::new(catalog.get("NoJoin").unwrap()).plan(&PlanRequest::new(&["A1", "B1"])),
        Err(VirtualError::NonConformingJoin { .. })
    ));

    let bad_default =
        basic_virtual("").replace("defaultMeasure=\"A1\"", "defaultMeasure=\"missing\"");
    assert!(matches!(
        VirtualCubeCatalog::from_schema(&synthetic_schema(&bad_default)),
        Err(VirtualError::MissingDefaultMeasure { .. })
    ));

    let duplicate = basic_virtual("").replace(
        "</VirtualCube>",
        "<VirtualCubeMeasure cubeName=\"A\" name=\"[Measures].[A1]\"/></VirtualCube>",
    );
    assert!(matches!(
        VirtualCubeCatalog::from_schema(&synthetic_schema(&duplicate)),
        Err(VirtualError::AmbiguousMeasure { .. })
    ));

    let private_without_cube = basic_virtual("").replace(
        "<VirtualCubeDimension cubeName=\"A\" name=\"Private\"/>",
        "<VirtualCubeDimension name=\"Private\"/>",
    );
    assert!(matches!(
        VirtualCubeCatalog::from_schema(&synthetic_schema(&private_without_cube)),
        Err(VirtualError::NonConformingDimension { .. })
    ));
}

#[test]
fn base_calculated_cycles_are_detected_when_referenced() {
    let virtual_xml = r#"<VirtualCube name="Cycles"><VirtualCubeMeasure cubeName="A" name="[Measures].[Cycle1]"/></VirtualCube>"#;
    let schema = Schema::parse(&format!(
        r#"<Schema name="Cycles"><Cube name="A"><Table name="a"/><Measure name="A1" column="a" aggregator="sum"/><CalculatedMember name="Cycle1" dimension="Measures" formula="[Measures].[Cycle2]"/><CalculatedMember name="Cycle2" dimension="Measures" formula="[Measures].[Cycle1]"/></Cube>{virtual_xml}</Schema>"#
    ))
    .unwrap();
    assert!(matches!(
        VirtualCubeCatalog::from_schema(&schema),
        Err(VirtualError::CalculatedMeasureCycle(_))
    ));
}
