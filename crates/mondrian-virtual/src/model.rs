use crate::{VirtualError, parse_virtual_cubes};
use mondrian_schema::{CalculatedMember, Cube, CubeDimension, MeasureExpression, Schema};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Clone, Debug, PartialEq)]
pub struct VirtualCubeDefinition {
    pub name: String,
    pub enabled: bool,
    pub visible: bool,
    pub default_measure: Option<String>,
    pub dimensions: Vec<VirtualCubeDimension>,
    pub measures: Vec<VirtualCubeMeasure>,
    pub calculated_members: Vec<CalculatedMember>,
    pub cube_usages: Vec<CubeUsage>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VirtualCubeDimension {
    pub cube_name: Option<String>,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VirtualCubeMeasure {
    pub cube_name: String,
    pub name: String,
    pub visible: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CubeUsage {
    pub cube_name: String,
    pub ignore_unrelated_dimensions: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DimensionKind {
    Shared { source: String },
    Private,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BaseDimensionBinding {
    pub cube: String,
    pub dimension: String,
    pub kind: DimensionKind,
    pub foreign_key: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VirtualDimension {
    pub name: String,
    pub shared: bool,
    pub bindings: Vec<BaseDimensionBinding>,
}

impl VirtualDimension {
    pub fn binding(&self, cube: &str) -> Option<&BaseDimensionBinding> {
        self.bindings
            .iter()
            .find(|binding| binding.cube.eq_ignore_ascii_case(cube))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum MeasureKind {
    Stored {
        aggregator: String,
        column: Option<String>,
        expression: Option<MeasureExpression>,
    },
    Calculated {
        formula: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct MeasureNode {
    pub name: String,
    pub base_cube: Option<String>,
    pub kind: MeasureKind,
    pub dependencies: Vec<MeasureNode>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct VirtualMeasure {
    pub resolution: MeasureNode,
    pub visible: bool,
}

#[derive(Clone, Debug)]
pub struct VirtualCubeModel {
    pub definition: VirtualCubeDefinition,
    pub base_cubes: Vec<String>,
    pub dimensions: Vec<VirtualDimension>,
    pub measures: Vec<VirtualMeasure>,
    pub calculated_measures: Vec<MeasureNode>,
    pub default_measure: String,
    pub(crate) usages: BTreeMap<String, bool>,
    measure_lookup: HashMap<String, MeasureNode>,
}

impl VirtualCubeModel {
    pub fn new(schema: &Schema, definition: VirtualCubeDefinition) -> Result<Self, VirtualError> {
        let mut base_cubes = BTreeSet::new();
        let mut usages = BTreeMap::new();
        for usage in &definition.cube_usages {
            let cube = base_cube(schema, &usage.cube_name)?;
            base_cubes.insert(cube.name.clone());
            usages.insert(cube.name.to_lowercase(), usage.ignore_unrelated_dimensions);
        }
        for measure in &definition.measures {
            base_cubes.insert(base_cube(schema, &measure.cube_name)?.name.clone());
        }
        for dimension in &definition.dimensions {
            if let Some(cube) = &dimension.cube_name {
                base_cubes.insert(base_cube(schema, cube)?.name.clone());
            }
        }
        let base_cubes = base_cubes.into_iter().collect::<Vec<_>>();
        if base_cubes.is_empty() {
            return Err(VirtualError::InvalidDefinition(format!(
                "virtual cube `{}` has no base cubes",
                definition.name
            )));
        }

        let mut dimensions = Vec::new();
        let mut dimension_names = BTreeSet::new();
        for dimension in &definition.dimensions {
            if !dimension_names.insert(dimension.name.to_lowercase()) {
                return Err(VirtualError::AmbiguousDimension {
                    cube: definition.name.clone(),
                    dimension: dimension.name.clone(),
                });
            }
            dimensions.push(resolve_dimension(
                schema,
                &definition,
                &base_cubes,
                dimension,
            )?);
        }

        let mut measures = Vec::new();
        let mut measure_lookup = HashMap::new();
        for measure in &definition.measures {
            let cube = base_cube(schema, &measure.cube_name)?;
            let name = simple_measure_name(&measure.name);
            let key = name.to_lowercase();
            if measure_lookup.contains_key(&key) {
                return Err(VirtualError::AmbiguousMeasure {
                    cube: definition.name.clone(),
                    measure: name,
                });
            }
            let resolution = resolve_base_measure(schema, cube, &name, &mut Vec::new())?;
            measure_lookup.insert(key, resolution.clone());
            measures.push(VirtualMeasure {
                resolution,
                visible: measure.visible,
            });
        }

        let mut calculated_measures = Vec::new();
        for calculated in &definition.calculated_members {
            if !calculated.dimension.eq_ignore_ascii_case("Measures") {
                continue;
            }
            let key = calculated.name.to_lowercase();
            if measure_lookup.contains_key(&key) {
                return Err(VirtualError::AmbiguousMeasure {
                    cube: definition.name.clone(),
                    measure: calculated.name.clone(),
                });
            }
            let mut dependencies = Vec::new();
            for dependency in formula_measure_dependencies(&calculated.formula) {
                let Some(node) = measure_lookup.get(&dependency.to_lowercase()) else {
                    return Err(VirtualError::MissingMeasure {
                        cube: definition.name.clone(),
                        measure: dependency,
                    });
                };
                dependencies.push(node.clone());
            }
            let node = MeasureNode {
                name: calculated.name.clone(),
                base_cube: None,
                kind: MeasureKind::Calculated {
                    formula: calculated.formula.clone(),
                },
                dependencies,
            };
            measure_lookup.insert(key, node.clone());
            calculated_measures.push(node);
        }

        let default_measure = match &definition.default_measure {
            Some(default) => measure_lookup
                .get(&simple_measure_name(default).to_lowercase())
                .map(|node| node.name.clone())
                .ok_or_else(|| VirtualError::MissingDefaultMeasure {
                    cube: definition.name.clone(),
                    measure: default.clone(),
                })?,
            None => measures
                .first()
                .map(|measure| measure.resolution.name.clone())
                .or_else(|| calculated_measures.first().map(|node| node.name.clone()))
                .ok_or_else(|| {
                    VirtualError::InvalidDefinition(format!(
                        "virtual cube `{}` has no measures",
                        definition.name
                    ))
                })?,
        };

        Ok(Self {
            definition,
            base_cubes,
            dimensions,
            measures,
            calculated_measures,
            default_measure,
            usages,
            measure_lookup,
        })
    }

    pub fn name(&self) -> &str {
        &self.definition.name
    }

    pub fn dimension(&self, name: &str) -> Option<&VirtualDimension> {
        self.dimensions
            .iter()
            .find(|dimension| dimension.name.eq_ignore_ascii_case(name))
    }

    pub fn measure(&self, name: &str) -> Option<&MeasureNode> {
        self.measure_lookup
            .get(&simple_measure_name(name).to_lowercase())
    }

    pub fn ignore_unrelated_dimensions(&self, cube: &str) -> bool {
        self.usages
            .get(&cube.to_lowercase())
            .copied()
            .unwrap_or(false)
    }
}

#[derive(Clone, Debug)]
pub struct VirtualCubeCatalog {
    models: Vec<VirtualCubeModel>,
    lookup: HashMap<String, usize>,
}

impl VirtualCubeCatalog {
    pub fn from_schema(schema: &Schema) -> Result<Self, VirtualError> {
        let mut models = Vec::new();
        let mut lookup = HashMap::new();
        for definition in parse_virtual_cubes(schema)? {
            let key = definition.name.to_lowercase();
            if lookup.contains_key(&key) {
                return Err(VirtualError::InvalidDefinition(format!(
                    "duplicate virtual cube `{}`",
                    definition.name
                )));
            }
            let model = VirtualCubeModel::new(schema, definition)?;
            lookup.insert(key, models.len());
            models.push(model);
        }
        Ok(Self { models, lookup })
    }

    pub fn get(&self, name: &str) -> Result<&VirtualCubeModel, VirtualError> {
        self.lookup
            .get(&name.to_lowercase())
            .map(|index| &self.models[*index])
            .ok_or_else(|| VirtualError::UnknownVirtualCube(name.to_owned()))
    }

    pub fn iter(&self) -> impl Iterator<Item = &VirtualCubeModel> {
        self.models.iter()
    }
}

fn base_cube<'a>(schema: &'a Schema, name: &str) -> Result<&'a Cube, VirtualError> {
    schema
        .cube(name)
        .ok_or_else(|| VirtualError::UnknownBaseCube(name.to_owned()))
}

fn resolve_dimension(
    schema: &Schema,
    definition: &VirtualCubeDefinition,
    base_cubes: &[String],
    dimension: &VirtualCubeDimension,
) -> Result<VirtualDimension, VirtualError> {
    let mut bindings = Vec::new();
    match &dimension.cube_name {
        Some(cube_name) => {
            let cube = base_cube(schema, cube_name)?;
            bindings.push(
                binding_in_cube(schema, cube, &dimension.name).ok_or_else(|| {
                    VirtualError::MissingDimension {
                        cube: definition.name.clone(),
                        dimension: format!("{cube_name}.{}", dimension.name),
                    }
                })?,
            );
        }
        None => {
            if schema.dimension(&dimension.name).is_none() {
                return Err(VirtualError::NonConformingDimension {
                    dimension: dimension.name.clone(),
                    cubes: base_cubes.join(", "),
                });
            }
            for cube_name in base_cubes {
                let cube = base_cube(schema, cube_name)?;
                if let Some(binding) = binding_in_cube(schema, cube, &dimension.name) {
                    if matches!(binding.kind, DimensionKind::Shared { .. }) {
                        bindings.push(binding);
                    }
                }
            }
            if bindings.is_empty() {
                return Err(VirtualError::MissingDimension {
                    cube: definition.name.clone(),
                    dimension: dimension.name.clone(),
                });
            }
        }
    }
    Ok(VirtualDimension {
        name: dimension.name.clone(),
        shared: dimension.cube_name.is_none(),
        bindings,
    })
}

fn binding_in_cube(schema: &Schema, cube: &Cube, name: &str) -> Option<BaseDimensionBinding> {
    cube.dimensions
        .iter()
        .find_map(|dimension| match dimension {
            CubeDimension::Shared {
                name: usage,
                source,
                foreign_key,
            } if usage.eq_ignore_ascii_case(name) => Some(BaseDimensionBinding {
                cube: cube.name.clone(),
                dimension: usage.clone(),
                kind: DimensionKind::Shared {
                    source: source.clone(),
                },
                foreign_key: foreign_key.clone(),
            }),
            CubeDimension::Private(dimension) if dimension.name.eq_ignore_ascii_case(name) => {
                Some(BaseDimensionBinding {
                    cube: cube.name.clone(),
                    dimension: dimension.name.clone(),
                    kind: DimensionKind::Private,
                    foreign_key: dimension.foreign_key.clone().unwrap_or_default(),
                })
            }
            _ => {
                let _ = schema;
                None
            }
        })
}

fn resolve_base_measure(
    schema: &Schema,
    cube: &Cube,
    name: &str,
    stack: &mut Vec<String>,
) -> Result<MeasureNode, VirtualError> {
    if let Some(measure) = cube.measure(name) {
        return Ok(MeasureNode {
            name: measure.name.clone(),
            base_cube: Some(cube.name.clone()),
            kind: MeasureKind::Stored {
                aggregator: measure.aggregator.clone(),
                column: measure.column.clone(),
                expression: measure.expression.clone(),
            },
            dependencies: Vec::new(),
        });
    }
    let calculated = cube
        .calculated_members
        .iter()
        .find(|member| {
            member.dimension.eq_ignore_ascii_case("Measures")
                && member.name.eq_ignore_ascii_case(name)
        })
        .ok_or_else(|| VirtualError::MissingMeasure {
            cube: cube.name.clone(),
            measure: name.to_owned(),
        })?;
    if stack.iter().any(|item| item.eq_ignore_ascii_case(name)) {
        stack.push(name.to_owned());
        return Err(VirtualError::CalculatedMeasureCycle(format!(
            "{}: {}",
            cube.name,
            stack.join(" -> ")
        )));
    }
    stack.push(name.to_owned());
    let formula = xml_calculated_formula(schema, &cube.name, name)
        .unwrap_or_else(|| calculated.formula.clone());
    let mut dependencies = Vec::new();
    for dependency in formula_measure_dependencies(&formula) {
        dependencies.push(resolve_base_measure(schema, cube, &dependency, stack)?);
    }
    stack.pop();
    Ok(MeasureNode {
        name: calculated.name.clone(),
        base_cube: Some(cube.name.clone()),
        kind: MeasureKind::Calculated { formula },
        dependencies,
    })
}

fn xml_calculated_formula(schema: &Schema, cube: &str, measure: &str) -> Option<String> {
    schema
        .document()
        .root
        .children_named("Cube")
        .find(|element| {
            element
                .attr("name")
                .is_some_and(|name| name.eq_ignore_ascii_case(cube))
        })?
        .children_named("CalculatedMember")
        .find(|element| {
            element
                .attr("name")
                .is_some_and(|name| name.eq_ignore_ascii_case(measure))
        })
        .and_then(|element| {
            element
                .attr("formula")
                .map(str::to_owned)
                .or_else(|| element.child("Formula").map(|formula| formula.text()))
        })
        .map(|formula| formula.trim().to_owned())
        .filter(|formula| !formula.is_empty())
}

pub(crate) fn simple_measure_name(name: &str) -> String {
    let name = name.rsplit('.').next().unwrap_or(name).trim();
    if name.starts_with('[') && name.ends_with(']') && name.len() >= 2 {
        name[1..name.len() - 1].replace("]]", "]")
    } else {
        name.to_owned()
    }
}

fn formula_measure_dependencies(formula: &str) -> Vec<String> {
    let lower = formula.to_ascii_lowercase();
    let bytes = formula.as_bytes();
    let mut offset = 0;
    let mut dependencies = Vec::new();
    while let Some(found) = lower[offset..].find("measures") {
        let start = offset + found;
        let mut position = start + "measures".len();
        if bytes.get(position) == Some(&b']') {
            position += 1;
        }
        while bytes.get(position).is_some_and(u8::is_ascii_whitespace) {
            position += 1;
        }
        if bytes.get(position) != Some(&b'.') {
            offset = start + "measures".len();
            continue;
        }
        position += 1;
        while bytes.get(position).is_some_and(u8::is_ascii_whitespace) {
            position += 1;
        }
        let name = if bytes.get(position) == Some(&b'[') {
            position += 1;
            let mut name = String::new();
            while position < bytes.len() {
                if bytes[position] == b']' {
                    if bytes.get(position + 1) == Some(&b']') {
                        name.push(']');
                        position += 2;
                    } else {
                        position += 1;
                        break;
                    }
                } else {
                    let character = formula[position..]
                        .chars()
                        .next()
                        .expect("position is in bounds");
                    name.push(character);
                    position += character.len_utf8();
                }
            }
            name
        } else {
            let start = position;
            while bytes.get(position).is_some_and(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b' ' | b'-')
            }) {
                position += 1;
            }
            formula[start..position].trim().to_owned()
        };
        if !name.is_empty()
            && !dependencies
                .iter()
                .any(|dependency: &String| dependency.eq_ignore_ascii_case(&name))
        {
            dependencies.push(name);
        }
        offset = position.max(start + "measures".len());
    }
    dependencies
}
