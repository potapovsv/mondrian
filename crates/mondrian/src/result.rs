use crate::{Error, Result, ScalarValue};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum AxisOrdinal {
    Slicer,
    Columns,
    Rows,
    Pages,
    Chapters,
    Sections,
    Number(usize),
}

impl AxisOrdinal {
    pub fn from_number(number: usize) -> Self {
        match number {
            0 => Self::Columns,
            1 => Self::Rows,
            2 => Self::Pages,
            3 => Self::Chapters,
            4 => Self::Sections,
            number => Self::Number(number),
        }
    }

    pub fn number(self) -> usize {
        match self {
            Self::Slicer => usize::MAX,
            Self::Columns => 0,
            Self::Rows => 1,
            Self::Pages => 2,
            Self::Chapters => 3,
            Self::Sections => 4,
            Self::Number(number) => number,
        }
    }

    pub fn name(self) -> String {
        match self {
            Self::Slicer => "SLICER".into(),
            Self::Columns => "COLUMNS".into(),
            Self::Rows => "ROWS".into(),
            Self::Pages => "PAGES".into(),
            Self::Chapters => "CHAPTERS".into(),
            Self::Sections => "SECTIONS".into(),
            Self::Number(number) => format!("AXIS({number})"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Member {
    pub unique_name: String,
    pub caption: String,
    pub dimension: String,
    pub hierarchy: String,
    pub level: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Position {
    pub members: Vec<Member>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Axis {
    pub ordinal: AxisOrdinal,
    pub positions: Vec<Position>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Cell {
    pub ordinal: usize,
    pub value: ScalarValue,
    pub formatted_value: String,
    #[serde(default)]
    pub properties: BTreeMap<String, ScalarValue>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct QueryResult {
    pub axes: Vec<Axis>,
    pub slicer: Option<Axis>,
    pub cells: Vec<Cell>,
}

impl QueryResult {
    pub fn cell(&self, coordinates: &[usize]) -> Result<&Cell> {
        if coordinates.len() != self.axes.len() {
            return Err(Error::Validation(format!(
                "expected {} coordinates, got {}",
                self.axes.len(),
                coordinates.len()
            )));
        }
        let mut ordinal = 0usize;
        let mut multiplier = 1usize;
        for (coordinate, axis) in coordinates.iter().zip(&self.axes) {
            if *coordinate >= axis.positions.len() {
                return Err(Error::Validation(format!(
                    "coordinate {coordinate} is outside axis {}",
                    axis.ordinal.name()
                )));
            }
            ordinal += coordinate * multiplier;
            multiplier *= axis.positions.len();
        }
        self.cells
            .get(ordinal)
            .ok_or_else(|| Error::Validation(format!("missing cell {ordinal}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cell_uses_mondrian_axis_zero_major_ordinals() {
        let axes = vec![
            Axis {
                ordinal: AxisOrdinal::Columns,
                positions: vec![Position::default(), Position::default()],
            },
            Axis {
                ordinal: AxisOrdinal::Rows,
                positions: vec![
                    Position::default(),
                    Position::default(),
                    Position::default(),
                ],
            },
        ];
        let cells = (0..6)
            .map(|ordinal| Cell {
                ordinal,
                value: ScalarValue::Integer(ordinal as i64),
                formatted_value: ordinal.to_string(),
                properties: BTreeMap::new(),
            })
            .collect();
        let result = QueryResult {
            axes,
            slicer: None,
            cells,
        };
        assert_eq!(result.cell(&[1, 2]).unwrap().value, ScalarValue::Integer(5));
        assert_eq!(result.cell(&[1, 0]).unwrap().value, ScalarValue::Integer(1));
        assert_eq!(result.cell(&[0, 1]).unwrap().value, ScalarValue::Integer(2));
    }
}
