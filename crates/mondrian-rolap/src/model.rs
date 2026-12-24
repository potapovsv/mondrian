use mondrian::Member;
use mondrian_mdx::Expr;
use mondrian_schema::{CalculatedMember, Cube, Dimension, Hierarchy, Measure};
use std::sync::Arc;

pub(crate) const ALL_LEVEL: &str = "(All)";
pub(crate) const MEASURES_LEVEL: &str = "MeasuresLevel";

#[derive(Clone, Debug)]
pub(crate) struct EvalMember {
    pub public: Member,
    pub dimension: String,
    pub hierarchy: String,
    pub foreign_key: String,
    pub level_index: Option<usize>,
    pub key: Option<String>,
    pub parent_keys: Vec<String>,
    pub measure: Option<Measure>,
    pub calculation: Option<(CalculatedMember, Expr)>,
    pub is_null: bool,
    /// Index at every level from the root down; the all member has none. Comparing positions
    /// puts members in hierarchical order, parents before their children.
    pub position: Vec<usize>,
    /// Set only on the stand-in that restricts a cell to the union of these tuples.
    pub union: Option<Arc<Vec<Vec<EvalMember>>>>,
}

impl EvalMember {
    /// Keys from the root down to this member.
    pub fn path(&self) -> Vec<String> {
        self.parent_keys.iter().chain(&self.key).cloned().collect()
    }

    pub fn all(dimension: &Dimension, hierarchy: &Hierarchy, foreign_key: String) -> Self {
        let dimension_name = dimension.name.clone();
        let hierarchy_name = hierarchy.display_name(&dimension_name);
        let caption = hierarchy.all_caption(&dimension_name);
        let unique_name = if hierarchy_name == dimension_name {
            format!("[{}].[{}]", escape(&dimension_name), escape(&caption))
        } else {
            format!(
                "[{}].[{}].[{}]",
                escape(&dimension_name),
                escape(&hierarchy_name),
                escape(&caption)
            )
        };
        Self {
            public: Member {
                unique_name,
                caption: caption.clone(),
                dimension: dimension_name.clone(),
                hierarchy: hierarchy_name,
                level: ALL_LEVEL.into(),
            },
            dimension: dimension_name,
            hierarchy: hierarchy.display_name(&dimension.name),
            foreign_key,
            level_index: None,
            key: None,
            parent_keys: Vec::new(),
            measure: None,
            calculation: None,
            is_null: false,
            position: Vec::new(),
            union: None,
        }
    }

    /// Creates a context entry that restricts a cell to the facts of any of `tuples`.
    ///
    /// It has no dimension of its own, so it neither answers nor hides a lookup by name.
    pub fn union(tuples: Vec<Vec<EvalMember>>) -> Self {
        Self {
            public: Member {
                unique_name: String::new(),
                caption: String::new(),
                dimension: String::new(),
                hierarchy: String::new(),
                level: String::new(),
            },
            dimension: String::new(),
            hierarchy: String::new(),
            foreign_key: String::new(),
            level_index: None,
            key: None,
            parent_keys: Vec::new(),
            measure: None,
            calculation: None,
            is_null: false,
            position: Vec::new(),
            union: Some(Arc::new(tuples)),
        }
    }

    pub fn measure(cube: &Cube, measure: &Measure) -> Self {
        let position = cube
            .measures
            .iter()
            .position(|candidate| candidate.name == measure.name)
            .unwrap_or(usize::MAX);
        Self {
            public: Member {
                unique_name: format!("[Measures].[{}]", escape(&measure.name)),
                caption: measure.name.clone(),
                dimension: "Measures".into(),
                hierarchy: "Measures".into(),
                level: MEASURES_LEVEL.into(),
            },
            dimension: "Measures".into(),
            hierarchy: "Measures".into(),
            foreign_key: String::new(),
            level_index: None,
            key: Some(measure.name.clone()),
            parent_keys: Vec::new(),
            measure: Some(measure.clone()),
            calculation: None,
            is_null: false,
            position: vec![position],
            union: None,
        }
    }

    /// Creates a calculated member that belongs to `level`.
    pub fn calculated(member: &CalculatedMember, expression: Expr, level: String) -> Self {
        let dimension = member.dimension.clone();
        Self {
            public: Member {
                unique_name: format!("[{}].[{}]", escape(&dimension), escape(&member.name)),
                caption: member
                    .caption
                    .clone()
                    .unwrap_or_else(|| member.name.clone()),
                dimension: dimension.clone(),
                hierarchy: dimension.clone(),
                level,
            },
            dimension: dimension.clone(),
            hierarchy: dimension,
            foreign_key: String::new(),
            level_index: None,
            key: Some(member.name.clone()),
            parent_keys: Vec::new(),
            measure: None,
            calculation: Some((member.clone(), expression)),
            is_null: false,
            // Calculated members collate after the stored members.
            position: vec![usize::MAX],
            union: None,
        }
    }

    pub fn null_like(&self) -> Self {
        let mut member = self.clone();
        member.public.unique_name.clear();
        member.public.caption.clear();
        member.public.level.clear();
        member.level_index = None;
        member.key = None;
        member.parent_keys.clear();
        member.measure = None;
        member.calculation = None;
        member.is_null = true;
        member
    }

    pub fn is_all(&self) -> bool {
        !self.is_null
            && self.calculation.is_none()
            && self.dimension != "Measures"
            && self.level_index.is_none()
    }
}

#[derive(Clone, Debug)]
pub(crate) struct HierarchyData {
    pub levels: Vec<Vec<EvalMember>>,
}

pub(crate) fn escape(identifier: &str) -> String {
    identifier.replace(']', "]]")
}
