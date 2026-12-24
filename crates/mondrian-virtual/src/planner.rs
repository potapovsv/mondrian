use crate::{DimensionKind, MeasureKind, MeasureNode, VirtualCubeModel, VirtualError};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DimensionSelection {
    All,
    Members(Vec<String>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DimensionConstraint {
    pub dimension: String,
    pub selection: DimensionSelection,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlanRequest {
    pub measures: Vec<String>,
    pub constraints: Vec<DimensionConstraint>,
    pub native_cross_join: Option<Vec<String>>,
}

impl PlanRequest {
    pub fn new(measures: &[&str]) -> Self {
        Self {
            measures: measures
                .iter()
                .map(|measure| (*measure).to_owned())
                .collect(),
            ..Self::default()
        }
    }

    pub fn with_constraint(mut self, constraint: DimensionConstraint) -> Self {
        self.constraints.push(constraint);
        self
    }

    pub fn with_native_cross_join(mut self, dimensions: &[&str]) -> Self {
        self.native_cross_join = Some(dimensions.iter().map(|name| (*name).to_owned()).collect());
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConstraintEffect {
    NotApplicable,
    Applied,
    ForcedToAll,
    EmptySegment,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PropagatedConstraint {
    pub dimension: String,
    pub selection: DimensionSelection,
    pub effect: ConstraintEffect,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NonJoiningDimension {
    pub dimension: String,
    pub effect: ConstraintEffect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SegmentStatus {
    Ready,
    Empty,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BaseSegment {
    pub cube: String,
    pub measures: Vec<String>,
    pub constraints: Vec<PropagatedConstraint>,
    pub non_joining_dimensions: Vec<NonJoiningDimension>,
    pub status: SegmentStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EvaluationStage {
    BaseCube,
    PostMerge,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CalculatedMeasurePlan {
    pub measure: String,
    pub formula: String,
    pub stage: EvaluationStage,
    pub base_cube: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MergeStrategy {
    SingleCube {
        cube: String,
    },
    FullOuterJoin {
        keys: Vec<String>,
        segment_order: Vec<String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeEligibility {
    Compatible,
    Decomposed,
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeGroup {
    pub cube: String,
    pub dimensions: Vec<String>,
    pub omitted_non_joining_dimensions: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeCrossJoinPlan {
    pub eligibility: NativeEligibility,
    pub groups: Vec<NativeGroup>,
    pub rejection_reasons: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VirtualPlan {
    pub segments: Vec<BaseSegment>,
    pub merge: MergeStrategy,
    pub calculated_measures: Vec<CalculatedMeasurePlan>,
    pub native_cross_join: Option<NativeCrossJoinPlan>,
}

pub struct Planner<'a> {
    model: &'a VirtualCubeModel,
}

impl<'a> Planner<'a> {
    pub fn new(model: &'a VirtualCubeModel) -> Self {
        Self { model }
    }

    pub fn plan(&self, request: &PlanRequest) -> Result<VirtualPlan, VirtualError> {
        if request.measures.is_empty() {
            return Err(VirtualError::InvalidDefinition(
                "a virtual plan requires at least one measure".to_owned(),
            ));
        }
        for constraint in &request.constraints {
            if self.model.dimension(&constraint.dimension).is_none() {
                return Err(VirtualError::MissingDimension {
                    cube: self.model.name().to_owned(),
                    dimension: constraint.dimension.clone(),
                });
            }
        }

        let mut segment_measures: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut calculated = Vec::new();
        let mut calculated_names = BTreeSet::new();
        for measure in &request.measures {
            let node = self
                .model
                .measure(measure)
                .ok_or_else(|| VirtualError::MissingMeasure {
                    cube: self.model.name().to_owned(),
                    measure: measure.clone(),
                })?;
            self.collect_measure(
                node,
                &mut segment_measures,
                &mut calculated,
                &mut calculated_names,
            )?;
        }
        if segment_measures.is_empty() {
            return Err(VirtualError::InvalidDefinition(
                "the requested calculated measures have no stored measure dependencies".to_owned(),
            ));
        }

        let mut segments = Vec::new();
        for (cube, measures) in segment_measures {
            segments.push(self.build_segment(cube, measures, &request.constraints));
        }
        let merge = self.merge_strategy(&segments)?;
        let native_cross_join = request
            .native_cross_join
            .as_ref()
            .map(|dimensions| self.native_plan(dimensions, &segments, &calculated));
        Ok(VirtualPlan {
            segments,
            merge,
            calculated_measures: calculated,
            native_cross_join,
        })
    }

    fn collect_measure(
        &self,
        node: &MeasureNode,
        segments: &mut BTreeMap<String, BTreeSet<String>>,
        calculated: &mut Vec<CalculatedMeasurePlan>,
        calculated_names: &mut BTreeSet<String>,
    ) -> Result<BTreeSet<String>, VirtualError> {
        match &node.kind {
            MeasureKind::Stored { expression, .. } => {
                let cube = node
                    .base_cube
                    .clone()
                    .expect("stored measures have a base cube");
                if expression.is_some() {
                    return Err(VirtualError::UnsupportedMeasureExpression {
                        cube,
                        measure: node.name.clone(),
                    });
                }
                segments
                    .entry(cube.clone())
                    .or_default()
                    .insert(node.name.clone());
                Ok(BTreeSet::from([cube]))
            }
            MeasureKind::Calculated { formula } => {
                let mut dependency_cubes = BTreeSet::new();
                for dependency in &node.dependencies {
                    dependency_cubes.extend(self.collect_measure(
                        dependency,
                        segments,
                        calculated,
                        calculated_names,
                    )?);
                }
                let key = format!(
                    "{}:{}",
                    node.base_cube
                        .as_deref()
                        .unwrap_or("<virtual>")
                        .to_lowercase(),
                    node.name.to_lowercase()
                );
                if calculated_names.insert(key) {
                    let stage = match &node.base_cube {
                        Some(cube)
                            if dependency_cubes.len() <= 1
                                && dependency_cubes.iter().all(|item| item == cube) =>
                        {
                            EvaluationStage::BaseCube
                        }
                        Some(_) => EvaluationStage::PostMerge,
                        None => EvaluationStage::PostMerge,
                    };
                    calculated.push(CalculatedMeasurePlan {
                        measure: node.name.clone(),
                        formula: formula.clone(),
                        stage,
                        base_cube: node.base_cube.clone(),
                    });
                }
                if dependency_cubes.is_empty() {
                    if let Some(cube) = &node.base_cube {
                        dependency_cubes.insert(cube.clone());
                    }
                }
                Ok(dependency_cubes)
            }
        }
    }

    fn build_segment(
        &self,
        cube: String,
        measures: BTreeSet<String>,
        constraints: &[DimensionConstraint],
    ) -> BaseSegment {
        let mut propagated = Vec::new();
        let mut non_joining = Vec::new();
        let mut status = SegmentStatus::Ready;
        for dimension in &self.model.dimensions {
            let constraint = constraints
                .iter()
                .find(|constraint| constraint.dimension.eq_ignore_ascii_case(&dimension.name));
            let selection = constraint
                .map(|constraint| constraint.selection.clone())
                .unwrap_or(DimensionSelection::All);
            if dimension.binding(&cube).is_some() {
                if constraint.is_some() {
                    propagated.push(PropagatedConstraint {
                        dimension: dimension.name.clone(),
                        selection,
                        effect: ConstraintEffect::Applied,
                    });
                }
                continue;
            }
            let effect = match (constraint, &selection) {
                (None, _) => ConstraintEffect::NotApplicable,
                (Some(_), DimensionSelection::All) => ConstraintEffect::ForcedToAll,
                (Some(_), DimensionSelection::Members(_))
                    if self.model.ignore_unrelated_dimensions(&cube) =>
                {
                    ConstraintEffect::ForcedToAll
                }
                (Some(_), DimensionSelection::Members(_)) => {
                    status = SegmentStatus::Empty;
                    ConstraintEffect::EmptySegment
                }
            };
            if constraint.is_some() {
                propagated.push(PropagatedConstraint {
                    dimension: dimension.name.clone(),
                    selection: if effect == ConstraintEffect::ForcedToAll {
                        DimensionSelection::All
                    } else {
                        selection
                    },
                    effect,
                });
            }
            non_joining.push(NonJoiningDimension {
                dimension: dimension.name.clone(),
                effect,
            });
        }
        BaseSegment {
            cube,
            measures: measures.into_iter().collect(),
            constraints: propagated,
            non_joining_dimensions: non_joining,
            status,
        }
    }

    fn merge_strategy(&self, segments: &[BaseSegment]) -> Result<MergeStrategy, VirtualError> {
        if segments.len() == 1 {
            return Ok(MergeStrategy::SingleCube {
                cube: segments[0].cube.clone(),
            });
        }
        let keys = self
            .model
            .dimensions
            .iter()
            .filter(|dimension| {
                dimension.shared
                    && segments.iter().all(|segment| {
                        dimension.binding(&segment.cube).is_some_and(|binding| {
                            matches!(binding.kind, DimensionKind::Shared { .. })
                        })
                    })
            })
            .map(|dimension| dimension.name.clone())
            .collect::<Vec<_>>();
        if keys.is_empty() {
            return Err(VirtualError::NonConformingJoin {
                cubes: segments
                    .iter()
                    .map(|segment| segment.cube.clone())
                    .collect::<Vec<_>>()
                    .join(", "),
            });
        }
        Ok(MergeStrategy::FullOuterJoin {
            keys,
            segment_order: segments
                .iter()
                .map(|segment| segment.cube.clone())
                .collect(),
        })
    }

    fn native_plan(
        &self,
        dimensions: &[String],
        segments: &[BaseSegment],
        calculated: &[CalculatedMeasurePlan],
    ) -> NativeCrossJoinPlan {
        let mut eligibility = NativeEligibility::Compatible;
        let mut groups = Vec::new();
        let mut rejection_reasons = Vec::new();
        if dimensions.is_empty() {
            rejection_reasons.push("native CrossJoin requires dimensions".to_owned());
        }
        if !calculated.is_empty() {
            rejection_reasons
                .push("calculated measures require non-native or post-merge evaluation".to_owned());
        }
        for segment in segments {
            if segment.status == SegmentStatus::Empty {
                rejection_reasons.push(format!(
                    "cube `{}` has a non-joining member constraint",
                    segment.cube
                ));
            }
            let mut group_dimensions = Vec::new();
            let mut omitted = Vec::new();
            for dimension_name in dimensions {
                let Some(dimension) = self.model.dimension(dimension_name) else {
                    rejection_reasons
                        .push(format!("unknown CrossJoin dimension `{dimension_name}`"));
                    continue;
                };
                if dimension.binding(&segment.cube).is_some() {
                    group_dimensions.push(dimension.name.clone());
                } else {
                    omitted.push(dimension.name.clone());
                }
            }
            if group_dimensions.is_empty() {
                rejection_reasons.push(format!(
                    "cube `{}` has no fully joining CrossJoin dimensions",
                    segment.cube
                ));
            }
            if !omitted.is_empty() {
                eligibility = NativeEligibility::Decomposed;
            }
            groups.push(NativeGroup {
                cube: segment.cube.clone(),
                dimensions: group_dimensions,
                omitted_non_joining_dimensions: omitted,
            });
        }
        if !rejection_reasons.is_empty() {
            eligibility = NativeEligibility::Unsupported;
        }
        NativeCrossJoinPlan {
            eligibility,
            groups,
            rejection_reasons,
        }
    }
}
