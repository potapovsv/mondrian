use crate::{
    CubeUsage, VirtualCubeDefinition, VirtualCubeDimension, VirtualCubeMeasure, VirtualError,
};
use mondrian_schema::{CalculatedMember, Schema, XmlElement};

pub fn parse_virtual_cubes(schema: &Schema) -> Result<Vec<VirtualCubeDefinition>, VirtualError> {
    schema
        .document()
        .root
        .children_named("VirtualCube")
        .map(parse_virtual_cube)
        .collect()
}

pub fn parse_virtual_cube(element: &XmlElement) -> Result<VirtualCubeDefinition, VirtualError> {
    if element.name != "VirtualCube" {
        return Err(VirtualError::Xml(format!(
            "expected VirtualCube, found {}",
            element.name
        )));
    }
    let name = required(element, "name")?.to_owned();
    let cube_usages = element
        .child("CubeUsages")
        .map(|usages| {
            usages
                .children_named("CubeUsage")
                .map(|usage| {
                    Ok(CubeUsage {
                        cube_name: required(usage, "cubeName")?.to_owned(),
                        ignore_unrelated_dimensions: bool_attr(
                            usage,
                            "ignoreUnrelatedDimensions",
                            false,
                        )?,
                    })
                })
                .collect()
        })
        .transpose()?
        .unwrap_or_default();
    Ok(VirtualCubeDefinition {
        name,
        enabled: bool_attr(element, "enabled", true)?,
        visible: bool_attr(element, "visible", true)?,
        default_measure: element.attr("defaultMeasure").map(str::to_owned),
        dimensions: element
            .children_named("VirtualCubeDimension")
            .map(|dimension| {
                Ok(VirtualCubeDimension {
                    cube_name: dimension.attr("cubeName").map(str::to_owned),
                    name: required(dimension, "name")?.to_owned(),
                })
            })
            .collect::<Result<Vec<_>, VirtualError>>()?,
        measures: element
            .children_named("VirtualCubeMeasure")
            .map(|measure| {
                Ok(VirtualCubeMeasure {
                    cube_name: required(measure, "cubeName")?.to_owned(),
                    name: required(measure, "name")?.to_owned(),
                    visible: bool_attr(measure, "visible", true)?,
                })
            })
            .collect::<Result<Vec<_>, VirtualError>>()?,
        calculated_members: element
            .children_named("CalculatedMember")
            .map(parse_calculated_member)
            .collect::<Result<Vec<_>, VirtualError>>()?,
        cube_usages,
    })
}

fn parse_calculated_member(element: &XmlElement) -> Result<CalculatedMember, VirtualError> {
    let formula = match element.attr("formula") {
        Some(formula) => formula.to_owned(),
        None => element
            .child("Formula")
            .map(|formula| formula.text().trim().to_owned())
            .filter(|formula| !formula.is_empty())
            .ok_or_else(|| VirtualError::Xml("CalculatedMember has no formula".to_owned()))?,
    };
    Ok(CalculatedMember {
        name: required(element, "name")?.to_owned(),
        dimension: required(element, "dimension")?.to_owned(),
        formula,
        format_string: element.attr("formatString").map(str::to_owned),
        caption: element.attr("caption").map(str::to_owned),
        visible: bool_attr(element, "visible", true)?,
        solve_order: CalculatedMember::solve_order_from_xml(element),
    })
}

fn required<'a>(element: &'a XmlElement, name: &str) -> Result<&'a str, VirtualError> {
    element
        .attr(name)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| VirtualError::Xml(format!("{} is missing `{name}`", element.name)))
}

fn bool_attr(element: &XmlElement, name: &str, default: bool) -> Result<bool, VirtualError> {
    match element.attr(name) {
        None => Ok(default),
        Some(value) if value.eq_ignore_ascii_case("true") => Ok(true),
        Some(value) if value.eq_ignore_ascii_case("false") => Ok(false),
        Some(value) => Err(VirtualError::Xml(format!(
            "{} has invalid {name}=`{value}`",
            element.name
        ))),
    }
}
