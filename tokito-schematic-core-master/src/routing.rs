use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, BinaryHeap},
};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Coord, Grid, Orientation, Point, Vector};

pub const MAX_SPATIAL_BUCKETS_PER_OPERATION: usize = 1_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ObstacleId(pub Uuid);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub min: Point,
    pub max: Point,
}

impl Rect {
    pub fn new(first: Point, second: Point) -> Self {
        Self {
            min: Point::new(first.x.min(second.x), first.y.min(second.y)),
            max: Point::new(first.x.max(second.x), first.y.max(second.y)),
        }
    }

    pub fn expanded(self, amount: Coord) -> Self {
        Self {
            min: Point::new(
                self.min.x.saturating_sub(amount),
                self.min.y.saturating_sub(amount),
            ),
            max: Point::new(
                self.max.x.saturating_add(amount),
                self.max.y.saturating_add(amount),
            ),
        }
    }

    pub fn intersects(self, other: Self) -> bool {
        self.min.x <= other.max.x
            && self.max.x >= other.min.x
            && self.min.y <= other.max.y
            && self.max.y >= other.min.y
    }

    pub fn contains(self, point: Point) -> bool {
        point.x >= self.min.x
            && point.x <= self.max.x
            && point.y >= self.min.y
            && point.y <= self.max.y
    }
}

/// Deterministic integer bucket index for nearby obstacle queries.
#[derive(Debug, Clone)]
pub struct SpatialIndex {
    bucket_size: Coord,
    obstacles: BTreeMap<ObstacleId, Rect>,
    buckets: BTreeMap<(Coord, Coord), BTreeSet<ObstacleId>>,
}

impl SpatialIndex {
    pub fn new(bucket_size: Coord) -> Result<Self, RouteError> {
        if bucket_size <= 0 {
            return Err(RouteError::InvalidBucketSize(bucket_size));
        }
        Ok(Self {
            bucket_size,
            obstacles: BTreeMap::new(),
            buckets: BTreeMap::new(),
        })
    }

    pub fn insert(&mut self, id: ObstacleId, bounds: Rect) -> Result<(), RouteError> {
        self.remove(id);
        for bucket in self.covered_buckets(bounds)? {
            self.buckets.entry(bucket).or_default().insert(id);
        }
        self.obstacles.insert(id, bounds);
        Ok(())
    }

    pub fn remove(&mut self, id: ObstacleId) -> Option<Rect> {
        let bounds = self.obstacles.remove(&id)?;
        // Every inserted obstacle was accepted by `covered_buckets`, so this
        // cannot exceed the operation limit unless the index was corrupted.
        for bucket in self.covered_buckets(bounds).ok()? {
            if let Some(ids) = self.buckets.get_mut(&bucket) {
                ids.remove(&id);
                if ids.is_empty() {
                    self.buckets.remove(&bucket);
                }
            }
        }
        Some(bounds)
    }

    pub fn query(&self, bounds: Rect) -> Result<Vec<(ObstacleId, Rect)>, RouteError> {
        let mut ids = BTreeSet::new();
        for bucket in self.covered_buckets(bounds)? {
            if let Some(bucket_ids) = self.buckets.get(&bucket) {
                ids.extend(bucket_ids.iter().copied());
            }
        }
        Ok(ids
            .into_iter()
            .filter_map(|id| {
                let obstacle = *self.obstacles.get(&id)?;
                obstacle.intersects(bounds).then_some((id, obstacle))
            })
            .collect())
    }

    pub fn obstacles(&self) -> impl Iterator<Item = (ObstacleId, Rect)> + '_ {
        self.obstacles.iter().map(|(id, bounds)| (*id, *bounds))
    }

    fn covered_buckets(&self, bounds: Rect) -> Result<Vec<(Coord, Coord)>, RouteError> {
        let min_x = bounds.min.x.div_euclid(self.bucket_size);
        let max_x = bounds.max.x.div_euclid(self.bucket_size);
        let min_y = bounds.min.y.div_euclid(self.bucket_size);
        let max_y = bounds.max.y.div_euclid(self.bucket_size);
        let width = max_x
            .checked_sub(min_x)
            .and_then(|value| value.checked_add(1))
            .and_then(|value| usize::try_from(value).ok())
            .ok_or(RouteError::SpatialQueryTooLarge)?;
        let height = max_y
            .checked_sub(min_y)
            .and_then(|value| value.checked_add(1))
            .and_then(|value| usize::try_from(value).ok())
            .ok_or(RouteError::SpatialQueryTooLarge)?;
        let count = width
            .checked_mul(height)
            .ok_or(RouteError::SpatialQueryTooLarge)?;
        if count > MAX_SPATIAL_BUCKETS_PER_OPERATION {
            return Err(RouteError::SpatialQueryTooLarge);
        }
        let mut buckets = Vec::with_capacity(count);
        for x in min_x..=max_x {
            for y in min_y..=max_y {
                buckets.push((x, y));
            }
        }
        Ok(buckets)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BendMode {
    HorizontalFirst,
    VerticalFirst,
    #[default]
    Auto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteEndpoint {
    pub point: Point,
    /// Direction away from a pin body. `None` means an unconstrained endpoint.
    pub exit: Option<Orientation>,
}

impl RouteEndpoint {
    pub const fn free(point: Point) -> Self {
        Self { point, exit: None }
    }

    pub const fn pin(point: Point, exit: Orientation) -> Self {
        Self {
            point,
            exit: Some(exit),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RouteRequest {
    pub start: RouteEndpoint,
    pub end: RouteEndpoint,
    pub grid: Grid,
    pub bend_mode: BendMode,
    pub clearance: Coord,
    pub max_expansions: usize,
}

impl RouteRequest {
    pub fn new(start: RouteEndpoint, end: RouteEndpoint, grid: Grid) -> Self {
        Self {
            start,
            end,
            grid,
            bend_mode: BendMode::Auto,
            clearance: 0,
            max_expansions: 50_000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RouteError {
    #[error("spatial bucket size must be positive, got {0}")]
    InvalidBucketSize(Coord),
    #[error("route endpoints must be on the requested grid")]
    EndpointOffGrid,
    #[error("clearance must not be negative")]
    NegativeClearance,
    #[error("route coordinate overflow")]
    CoordinateOverflow,
    #[error("spatial operation covers too many buckets")]
    SpatialQueryTooLarge,
    #[error("no route found within the expansion limit")]
    NoPath,
}

/// Routes one local orthogonal connection without mutating document topology.
pub fn route(request: RouteRequest, obstacles: &SpatialIndex) -> Result<Vec<Point>, RouteError> {
    let spacing = request.grid.spacing();
    if request.grid.snap(request.start.point) != request.start.point
        || request.grid.snap(request.end.point) != request.end.point
    {
        return Err(RouteError::EndpointOffGrid);
    }
    if request.clearance < 0 {
        return Err(RouteError::NegativeClearance);
    }

    let start_exit = exit_point(request.start, spacing)?;
    let end_exit = exit_point(request.end, spacing)?;
    // Perf (plan §4.9): a clearance-0 route needs no expanded-index work at all;
    // the source obstacle set already encodes exact clearances, so borrow it.
    let expanded_storage;
    let expanded: &SpatialIndex = if request.clearance == 0 {
        obstacles
    } else {
        expanded_storage = expanded_index(obstacles, request.clearance, spacing)?;
        &expanded_storage
    };
    let allowed = BTreeSet::from([request.start.point, start_exit, end_exit, request.end.point]);
    if !segment_clear(request.start.point, start_exit, expanded, &allowed)?
        || !segment_clear(end_exit, request.end.point, expanded, &allowed)?
    {
        return Err(RouteError::NoPath);
    }

    let middle = search(
        start_exit,
        end_exit,
        spacing,
        request.bend_mode,
        request.max_expansions,
        expanded,
        &allowed,
    )?;
    let mut points = Vec::with_capacity(middle.len() + 2);
    points.push(request.start.point);
    points.extend(middle);
    points.push(request.end.point);
    Ok(normalize(points))
}

fn expanded_index(
    source: &SpatialIndex,
    clearance: Coord,
    spacing: Coord,
) -> Result<SpatialIndex, RouteError> {
    let mut index = SpatialIndex::new(source.bucket_size.max(spacing))?;
    for (id, bounds) in source.obstacles() {
        index.insert(id, bounds.expanded(clearance))?;
    }
    Ok(index)
}

fn exit_point(endpoint: RouteEndpoint, spacing: Coord) -> Result<Point, RouteError> {
    let Some(direction) = endpoint.exit else {
        return Ok(endpoint.point);
    };
    let unit = direction.as_vector();
    endpoint
        .point
        .checked_add(Vector::new(
            unit.dx
                .checked_mul(spacing)
                .ok_or(RouteError::CoordinateOverflow)?,
            unit.dy
                .checked_mul(spacing)
                .ok_or(RouteError::CoordinateOverflow)?,
        ))
        .ok_or(RouteError::CoordinateOverflow)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Direction {
    None,
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct QueueKey {
    estimated_steps: u64,
    bends: u64,
    direction_preference: u8,
    steps: u64,
    y: Coord,
    x: Coord,
    direction: Direction,
}

fn search(
    start: Point,
    end: Point,
    spacing: Coord,
    bend_mode: BendMode,
    max_expansions: usize,
    obstacles: &SpatialIndex,
    allowed: &BTreeSet<Point>,
) -> Result<Vec<Point>, RouteError> {
    if start == end {
        return Ok(vec![start]);
    }
    let start_state = (start, Direction::None);
    let mut frontier = BinaryHeap::new();
    frontier.push(Reverse(queue_key(
        start,
        end,
        Direction::None,
        0,
        0,
        spacing,
        bend_mode,
    )));
    let mut key_to_state = BTreeMap::from([(
        queue_key(start, end, Direction::None, 0, 0, spacing, bend_mode),
        start_state,
    )]);
    let mut costs = BTreeMap::from([(start_state, (0_u64, 0_u64))]);
    let mut previous = BTreeMap::<(Point, Direction), (Point, Direction)>::new();

    for _ in 0..max_expansions {
        let Some(Reverse(key)) = frontier.pop() else {
            break;
        };
        let Some(state) = key_to_state.remove(&key) else {
            continue;
        };
        let (point, direction) = state;
        let Some(&(steps, bends)) = costs.get(&state) else {
            continue;
        };
        if point == end {
            return Ok(reconstruct(state, start_state, &previous));
        }

        for (next_direction, delta) in neighbor_order(bend_mode) {
            let next = point
                .checked_add(Vector::new(
                    delta
                        .dx
                        .checked_mul(spacing)
                        .ok_or(RouteError::CoordinateOverflow)?,
                    delta
                        .dy
                        .checked_mul(spacing)
                        .ok_or(RouteError::CoordinateOverflow)?,
                ))
                .ok_or(RouteError::CoordinateOverflow)?;
            if !segment_clear(point, next, obstacles, allowed)? {
                continue;
            }
            let next_steps = steps + 1;
            let next_bends = bends
                + u64::from(direction != Direction::None && direction != next_direction)
                + u64::from(
                    direction == Direction::None
                        && matches!(
                            (bend_mode, next_direction),
                            (BendMode::HorizontalFirst, Direction::Vertical)
                                | (BendMode::VerticalFirst, Direction::Horizontal)
                        ),
                );
            let next_state = (next, next_direction);
            let next_cost = (next_steps, next_bends);
            if costs
                .get(&next_state)
                .is_some_and(|existing| *existing <= next_cost)
            {
                continue;
            }
            costs.insert(next_state, next_cost);
            previous.insert(next_state, state);
            let queue_key = queue_key(
                next,
                end,
                next_direction,
                next_steps,
                next_bends,
                spacing,
                bend_mode,
            );
            key_to_state.insert(queue_key, next_state);
            frontier.push(Reverse(queue_key));
        }
    }
    Err(RouteError::NoPath)
}

fn queue_key(
    point: Point,
    end: Point,
    direction: Direction,
    steps: u64,
    bends: u64,
    spacing: Coord,
    bend_mode: BendMode,
) -> QueueKey {
    let distance = point
        .x
        .abs_diff(end.x)
        .saturating_add(point.y.abs_diff(end.y));
    QueueKey {
        estimated_steps: steps.saturating_add(distance / spacing as u64),
        bends,
        direction_preference: match (bend_mode, direction) {
            (BendMode::HorizontalFirst, Direction::Vertical)
            | (BendMode::VerticalFirst, Direction::Horizontal) => 1,
            _ => 0,
        },
        steps,
        y: point.y,
        x: point.x,
        direction,
    }
}

fn neighbor_order(mode: BendMode) -> [(Direction, Vector); 4] {
    let horizontal = [
        (Direction::Horizontal, Vector::new(1, 0)),
        (Direction::Horizontal, Vector::new(-1, 0)),
    ];
    let vertical = [
        (Direction::Vertical, Vector::new(0, 1)),
        (Direction::Vertical, Vector::new(0, -1)),
    ];
    match mode {
        BendMode::VerticalFirst => [vertical[0], vertical[1], horizontal[0], horizontal[1]],
        BendMode::HorizontalFirst | BendMode::Auto => {
            [horizontal[0], horizontal[1], vertical[0], vertical[1]]
        }
    }
}

fn segment_clear(
    start: Point,
    end: Point,
    obstacles: &SpatialIndex,
    allowed: &BTreeSet<Point>,
) -> Result<bool, RouteError> {
    let bounds = Rect::new(start, end);
    Ok(obstacles.query(bounds)?.into_iter().all(|(_, obstacle)| {
        !obstacle.intersects(bounds)
            || (start == end && allowed.contains(&start))
            || (allowed.contains(&start)
                && obstacle.contains(start)
                && !obstacle.contains(end)
                && bounds != obstacle)
            || (allowed.contains(&end)
                && obstacle.contains(end)
                && !obstacle.contains(start)
                && bounds != obstacle)
    }))
}

fn reconstruct(
    mut state: (Point, Direction),
    start: (Point, Direction),
    previous: &BTreeMap<(Point, Direction), (Point, Direction)>,
) -> Vec<Point> {
    let mut points = vec![state.0];
    while state != start {
        let Some(parent) = previous.get(&state) else {
            break;
        };
        state = *parent;
        points.push(state.0);
    }
    points.reverse();
    points
}

/// Collapses duplicate and colinear points so a polyline keeps only its
/// corners. Exposed (plan §4.6, gateway ruling) so `simplify_wire_paths` can
/// reuse the router's exact bend-reduction rule instead of duplicating it.
pub fn normalize(points: Vec<Point>) -> Vec<Point> {
    let mut result = Vec::new();
    for point in points {
        if result.last() == Some(&point) {
            continue;
        }
        if result.len() >= 2 {
            let a: Point = result[result.len() - 2];
            let b: Point = result[result.len() - 1];
            if (a.x == b.x && b.x == point.x) || (a.y == b.y && b.y == point.y) {
                result.pop();
            }
        }
        result.push(point);
    }
    result
}
