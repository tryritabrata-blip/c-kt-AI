use serde::{Deserialize, Serialize};

/// One exact schematic world unit.
pub type Coord = i64;

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct Point {
    pub x: Coord,
    pub y: Coord,
}

impl Point {
    pub const ORIGIN: Self = Self { x: 0, y: 0 };

    pub const fn new(x: Coord, y: Coord) -> Self {
        Self { x, y }
    }

    pub fn checked_add(self, offset: Vector) -> Option<Self> {
        Some(Self {
            x: self.x.checked_add(offset.dx)?,
            y: self.y.checked_add(offset.dy)?,
        })
    }

    pub fn is_on_orthogonal_segment(self, start: Self, end: Self) -> bool {
        (start.x == end.x
            && self.x == start.x
            && self.y >= start.y.min(end.y)
            && self.y <= start.y.max(end.y))
            || (start.y == end.y
                && self.y == start.y
                && self.x >= start.x.min(end.x)
                && self.x <= start.x.max(end.x))
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Vector {
    pub dx: Coord,
    pub dy: Coord,
}

impl Vector {
    pub const fn new(dx: Coord, dy: Coord) -> Self {
        Self { dx, dy }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grid {
    spacing: Coord,
}

impl Grid {
    pub fn new(spacing: Coord) -> Result<Self, GeometryError> {
        if spacing <= 0 {
            return Err(GeometryError::InvalidGridSpacing(spacing));
        }
        Ok(Self { spacing })
    }

    pub const fn spacing(self) -> Coord {
        self.spacing
    }

    pub fn snap(self, point: Point) -> Point {
        Point {
            x: snap_coord(point.x, self.spacing),
            y: snap_coord(point.y, self.spacing),
        }
    }
}

impl Default for Grid {
    fn default() -> Self {
        Self { spacing: 40 }
    }
}

fn snap_coord(value: Coord, spacing: Coord) -> Coord {
    let quotient = value.div_euclid(spacing);
    let remainder = value.rem_euclid(spacing);
    if remainder.saturating_mul(2) < spacing {
        quotient.saturating_mul(spacing)
    } else {
        quotient.saturating_add(1).saturating_mul(spacing)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rotation {
    #[default]
    R0,
    R90,
    R180,
    R270,
}

impl Rotation {
    pub const fn quarter_turns(self) -> u8 {
        match self {
            Self::R0 => 0,
            Self::R90 => 1,
            Self::R180 => 2,
            Self::R270 => 3,
        }
    }

    pub const fn degrees(self) -> i16 {
        self.quarter_turns() as i16 * 90
    }

    pub const fn from_quarter_turns(turns: i64) -> Self {
        match turns.rem_euclid(4) {
            1 => Self::R90,
            2 => Self::R180,
            3 => Self::R270,
            _ => Self::R0,
        }
    }

    pub const fn apply(self, vector: Vector) -> Vector {
        match self {
            Self::R0 => vector,
            Self::R90 => Vector::new(-vector.dy, vector.dx),
            Self::R180 => Vector::new(-vector.dx, -vector.dy),
            Self::R270 => Vector::new(vector.dy, -vector.dx),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mirror {
    #[default]
    None,
    X,
    Y,
}

impl Mirror {
    pub const fn apply(self, vector: Vector) -> Vector {
        match self {
            Self::None => vector,
            Self::X => Vector::new(vector.dx, -vector.dy),
            Self::Y => Vector::new(-vector.dx, vector.dy),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Orientation {
    Up,
    Down,
    #[default]
    Left,
    Right,
}

impl Orientation {
    pub const fn as_vector(self) -> Vector {
        match self {
            Self::Up => Vector::new(0, -1),
            Self::Down => Vector::new(0, 1),
            Self::Left => Vector::new(-1, 0),
            Self::Right => Vector::new(1, 0),
        }
    }

    pub const fn transformed(self, mirror: Mirror, rotation: Rotation) -> Self {
        let vector = rotation.apply(mirror.apply(self.as_vector()));
        match (vector.dx, vector.dy) {
            (0, -1) => Self::Up,
            (0, 1) => Self::Down,
            (-1, 0) => Self::Left,
            _ => Self::Right,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum GeometryError {
    #[error("grid spacing must be positive, got {0}")]
    InvalidGridSpacing(Coord),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirror_is_applied_before_rotation() {
        let offset = Vector::new(20, 10);
        assert_eq!(
            Rotation::R90.apply(Mirror::Y.apply(offset)),
            Vector::new(-10, -20)
        );
    }

    #[test]
    fn snapping_is_symmetric_for_negative_coordinates() {
        let grid = Grid::new(40).unwrap();
        assert_eq!(grid.snap(Point::new(19, -19)), Point::new(0, 0));
        assert_eq!(grid.snap(Point::new(20, -20)), Point::new(40, 0));
        assert_eq!(grid.snap(Point::new(-21, -21)), Point::new(-40, -40));
    }
}
