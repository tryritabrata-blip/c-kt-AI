//! Generic schematic layout hygiene for generated edits.
//!
//! This pass is intentionally circuit-agnostic: it does not special-case LED
//! circuits, power trees, or any other topology. It measures each symbol's
//! rendered pin/body extents, adds a grid-derived clearance envelope, and
//! deterministically relaxes overlapping envelopes. Callers choose which
//! refdes are movable so applying a small generated edit does not reshuffle
//! unrelated user-drawn circuitry.

use std::collections::{HashMap, HashSet, VecDeque};

use egui::{pos2, vec2, Pos2, Rect, Vec2};

use crate::canvas::{
    sch_world_per_mm, sheet_bounds_world, snap_world_pos, symbol_hit_half_extents, Sym, GRID_PX,
    SCH_FIELD_FONT_MM,
};

const MIN_CLEARANCE_GRIDS: f32 = 2.0;
const MAX_RELAX_ITERS: usize = 80;
const MONO_FIELD_CHAR_WIDTH_EM: f32 = 0.62;
const FIELD_STACK_LINE_HEIGHTS: f32 = 2.4;
pub(crate) const GRAPH_COLUMN_GAP_GRIDS: f32 = 6.0;
const GRAPH_ROW_GAP_GRIDS: f32 = 4.0;
const GRAPH_COMPONENT_GAP_GRIDS: f32 = 8.0;

/// Spread overlapping symbols on the schematic grid.
///
/// `movable_refs == None` means every symbol may move (appropriate for a full
/// AI-generated replacement). `Some(set)` restricts motion to just those
/// generated/added symbols.
pub fn relax_symbol_layout(symbols: &mut [Sym], movable_refs: Option<&HashSet<String>>) -> bool {
    if symbols.len() < 2 {
        return false;
    }

    let movable = |sym: &Sym| {
        movable_refs
            .map(|refs| refs.contains(&sym.ref_des))
            .unwrap_or(true)
    };
    if !symbols.iter().any(movable) {
        return false;
    }

    let original: Vec<Pos2> = symbols.iter().map(|s| s.pos).collect();
    let mut positions = original.clone();
    let mut moved = false;

    for _ in 0..MAX_RELAX_ITERS {
        let mut changed_this_iter = false;
        for i in 0..symbols.len() {
            for j in (i + 1)..symbols.len() {
                let i_movable = movable(&symbols[i]);
                let j_movable = movable(&symbols[j]);
                if !i_movable && !j_movable {
                    continue;
                }

                let a = envelope(&symbols[i], positions[i]);
                let b = envelope(&symbols[j], positions[j]);
                let Some(push) = separation_vector(a, b, &symbols[i].ref_des, &symbols[j].ref_des)
                else {
                    continue;
                };

                match (i_movable, j_movable) {
                    (true, true) => {
                        positions[i] -= push * 0.5;
                        positions[j] += push * 0.5;
                    }
                    (true, false) => positions[i] -= push,
                    (false, true) => positions[j] += push,
                    (false, false) => {}
                }
                changed_this_iter = true;
                moved = true;
            }
        }

        for (idx, pos) in positions.iter_mut().enumerate() {
            if movable(&symbols[idx]) {
                *pos = clamp_to_sheet(*pos);
            }
        }

        if !changed_this_iter {
            break;
        }
    }

    if !moved {
        return false;
    }

    let mut committed = false;
    for (sym, pos) in symbols.iter_mut().zip(positions) {
        if !movable(sym) {
            continue;
        }
        let snapped = snap_world_pos(clamp_to_sheet(pos));
        if sym.pos.distance(snapped) > 0.5 {
            sym.pos = snapped;
            committed = true;
        }
    }
    committed
}

/// Arrange a fully generated schematic from connectivity alone.
///
/// This is intentionally not a circuit-template pass. It builds an instance
/// graph from shared nets, chooses a deterministic peripheral root per
/// connected component, then places BFS layers on the schematic grid with
/// measured symbol/field spacing.
pub fn arrange_symbols_by_connectivity(symbols: &mut [Sym], pin_nets: &[(String, String)]) -> bool {
    if symbols.len() < 2 {
        return false;
    }
    let adjacency = symbol_adjacency(symbols, pin_nets);
    if adjacency.iter().all(|neighbors| neighbors.is_empty()) {
        return false;
    }

    let components = connected_components(&adjacency);
    let mut placements: HashMap<usize, Pos2> = HashMap::new();
    let mut next_component_y = 0.0_f32;

    for component in components {
        if component.is_empty() {
            continue;
        }
        let component_positions = layout_component(symbols, &adjacency, &component);
        let bounds = positions_bounds(&component_positions);
        let component_center_y = (bounds.min.y + bounds.max.y) * 0.5;
        let y_offset = next_component_y - component_center_y;
        for (idx, mut pos) in component_positions {
            pos.y += y_offset;
            placements.insert(idx, pos);
        }
        next_component_y += bounds.height() + GRID_PX * GRAPH_COMPONENT_GAP_GRIDS;
    }

    if placements.is_empty() {
        return false;
    }

    let arranged_bounds = positions_bounds(
        &placements
            .iter()
            .map(|(idx, pos)| (*idx, *pos))
            .collect::<Vec<_>>(),
    );
    let center_shift = arranged_bounds.center().to_vec2();

    let mut moved = false;
    for (idx, pos) in placements {
        let snapped = snap_world_pos(clamp_to_sheet(pos - center_shift));
        if symbols[idx].pos.distance(snapped) > 0.5 {
            symbols[idx].pos = snapped;
            moved = true;
        }
    }
    moved
}

fn symbol_adjacency(symbols: &[Sym], pin_nets: &[(String, String)]) -> Vec<HashSet<usize>> {
    let by_ref: HashMap<&str, usize> = symbols
        .iter()
        .enumerate()
        .map(|(idx, sym)| (sym.ref_des.as_str(), idx))
        .collect();
    let mut by_net: HashMap<&str, Vec<usize>> = HashMap::new();
    for (ref_des, net) in pin_nets {
        let Some(idx) = by_ref.get(ref_des.as_str()).copied() else {
            continue;
        };
        let entries = by_net.entry(net.as_str()).or_default();
        if !entries.contains(&idx) {
            entries.push(idx);
        }
    }

    let mut adjacency = vec![HashSet::new(); symbols.len()];
    for indices in by_net.values() {
        for i in 0..indices.len() {
            for j in (i + 1)..indices.len() {
                let a = indices[i];
                let b = indices[j];
                adjacency[a].insert(b);
                adjacency[b].insert(a);
            }
        }
    }
    adjacency
}

fn connected_components(adjacency: &[HashSet<usize>]) -> Vec<Vec<usize>> {
    let mut seen = vec![false; adjacency.len()];
    let mut out = Vec::new();
    for start in 0..adjacency.len() {
        if seen[start] {
            continue;
        }
        let mut queue = VecDeque::from([start]);
        seen[start] = true;
        let mut component = Vec::new();
        while let Some(idx) = queue.pop_front() {
            component.push(idx);
            for &next in &adjacency[idx] {
                if !seen[next] {
                    seen[next] = true;
                    queue.push_back(next);
                }
            }
        }
        out.push(component);
    }
    out.sort_by_key(|component| component.iter().copied().min().unwrap_or(usize::MAX));
    out
}

fn layout_component(
    symbols: &[Sym],
    adjacency: &[HashSet<usize>],
    component: &[usize],
) -> Vec<(usize, Pos2)> {
    if component.len() == 1 {
        return vec![(component[0], Pos2::ZERO)];
    }

    let root = peripheral_root(symbols, adjacency, component);
    let distances = bfs_distances(adjacency, root);
    let mut layers: Vec<Vec<usize>> = Vec::new();
    for &idx in component {
        let layer = distances[idx].unwrap_or(0);
        if layers.len() <= layer {
            layers.resize_with(layer + 1, Vec::new);
        }
        layers[layer].push(idx);
    }

    for layer in &mut layers {
        layer.sort_by(|a, b| symbols[*a].ref_des.cmp(&symbols[*b].ref_des));
    }
    order_layers_by_barycenter(symbols, adjacency, &mut layers);

    let layer_widths: Vec<f32> = layers
        .iter()
        .map(|layer| {
            layer
                .iter()
                .map(|idx| symbol_layout_half_extents(&symbols[*idx]).0)
                .fold(GRID_PX, f32::max)
        })
        .collect();

    let mut layer_x = vec![0.0; layers.len()];
    for i in 1..layers.len() {
        layer_x[i] = layer_x[i - 1]
            + layer_widths[i - 1]
            + layer_widths[i]
            + GRID_PX * GRAPH_COLUMN_GAP_GRIDS;
    }

    let mut out = Vec::new();
    for (layer_idx, layer) in layers.iter().enumerate() {
        let mut total_h = 0.0_f32;
        let halves: Vec<f32> = layer
            .iter()
            .map(|idx| symbol_layout_half_extents(&symbols[*idx]).1)
            .collect();
        for (i, half) in halves.iter().enumerate() {
            total_h += half * 2.0;
            if i + 1 < halves.len() {
                total_h += GRID_PX * GRAPH_ROW_GAP_GRIDS;
            }
        }
        let mut y = -total_h * 0.5;
        for (idx, half_h) in layer.iter().zip(halves) {
            y += half_h;
            out.push((*idx, snap_world_pos(pos2(layer_x[layer_idx], y))));
            y += half_h + GRID_PX * GRAPH_ROW_GAP_GRIDS;
        }
    }
    out
}

fn peripheral_root(symbols: &[Sym], adjacency: &[HashSet<usize>], component: &[usize]) -> usize {
    component
        .iter()
        .copied()
        .max_by(|a, b| {
            let da = bfs_distances(adjacency, *a);
            let db = bfs_distances(adjacency, *b);
            let score_a = root_score(component, adjacency, &da, *a);
            let score_b = root_score(component, adjacency, &db, *b);
            score_a
                .cmp(&score_b)
                .then_with(|| symbols[*b].ref_des.cmp(&symbols[*a].ref_des))
        })
        .unwrap_or(component[0])
}

fn root_score(
    component: &[usize],
    adjacency: &[HashSet<usize>],
    distances: &[Option<usize>],
    idx: usize,
) -> (usize, usize, std::cmp::Reverse<usize>) {
    let distance_sum = component.iter().filter_map(|i| distances[*i]).sum();
    let eccentricity = component
        .iter()
        .filter_map(|i| distances[*i])
        .max()
        .unwrap_or(0);
    (
        eccentricity,
        distance_sum,
        std::cmp::Reverse(adjacency[idx].len()),
    )
}

fn bfs_distances(adjacency: &[HashSet<usize>], root: usize) -> Vec<Option<usize>> {
    let mut distances = vec![None; adjacency.len()];
    let mut queue = VecDeque::from([root]);
    distances[root] = Some(0);
    while let Some(idx) = queue.pop_front() {
        let next_distance = distances[idx].unwrap_or(0) + 1;
        let mut neighbors: Vec<usize> = adjacency[idx].iter().copied().collect();
        neighbors.sort_unstable();
        for next in neighbors {
            if distances[next].is_none() {
                distances[next] = Some(next_distance);
                queue.push_back(next);
            }
        }
    }
    distances
}

fn order_layers_by_barycenter(
    symbols: &[Sym],
    adjacency: &[HashSet<usize>],
    layers: &mut [Vec<usize>],
) {
    for layer_idx in 1..layers.len() {
        let previous_order: HashMap<usize, usize> = layers[layer_idx - 1]
            .iter()
            .enumerate()
            .map(|(order, idx)| (*idx, order))
            .collect();
        layers[layer_idx].sort_by(|a, b| {
            let ba = neighbor_barycenter(*a, adjacency, &previous_order);
            let bb = neighbor_barycenter(*b, adjacency, &previous_order);
            ba.total_cmp(&bb)
                .then_with(|| symbols[*a].ref_des.cmp(&symbols[*b].ref_des))
        });
    }
}

fn neighbor_barycenter(
    idx: usize,
    adjacency: &[HashSet<usize>],
    previous_order: &HashMap<usize, usize>,
) -> f32 {
    let mut sum = 0.0_f32;
    let mut count = 0.0_f32;
    for next in &adjacency[idx] {
        if let Some(order) = previous_order.get(next) {
            sum += *order as f32;
            count += 1.0;
        }
    }
    if count > 0.0 {
        sum / count
    } else {
        f32::MAX
    }
}

fn positions_bounds(positions: &[(usize, Pos2)]) -> Rect {
    let mut bounds = Rect::NOTHING;
    for (_, pos) in positions {
        bounds = bounds.union(Rect::from_center_size(*pos, Vec2::splat(GRID_PX)));
    }
    bounds
}

fn envelope(sym: &Sym, center: Pos2) -> Rect {
    let (hx, hy) = symbol_layout_half_extents(sym);
    let clearance = GRID_PX * MIN_CLEARANCE_GRIDS;
    Rect::from_center_size(center, vec2((hx * 2.0) + clearance, (hy * 2.0) + clearance))
}

fn symbol_layout_half_extents(sym: &Sym) -> (f32, f32) {
    let (body_hx, body_hy) = symbol_hit_half_extents(sym);
    let wpm = sch_world_per_mm();
    let field_h = SCH_FIELD_FONT_MM.max(0.9) * wpm;
    // At low zoom the fields render as a single "RefDes · Value" LOD line, which
    // is wider than either field alone — size the layout for that worst case so
    // labels don't collide when zoomed out (#160 Phase 4). The " · " separator
    // is ~3 chars.
    let combined_field = (sym.ref_des.chars().count() + sym.value.chars().count() + 3) as f32;
    let field_half_w = combined_field * field_h * MONO_FIELD_CHAR_WIDTH_EM * 0.5;
    let field_stack_h = field_h * FIELD_STACK_LINE_HEIGHTS;
    (body_hx.max(field_half_w), body_hy + field_stack_h)
}

fn separation_vector(a: Rect, b: Rect, a_ref: &str, b_ref: &str) -> Option<Vec2> {
    let overlap_x = a.max.x.min(b.max.x) - a.min.x.max(b.min.x);
    let overlap_y = a.max.y.min(b.max.y) - a.min.y.max(b.min.y);
    if overlap_x <= 0.0 || overlap_y <= 0.0 {
        return None;
    }

    let delta = b.center() - a.center();
    let sign_x = signed_axis(delta.x, a_ref, b_ref, true);
    let sign_y = signed_axis(delta.y, a_ref, b_ref, false);
    let extra = GRID_PX;
    if overlap_x <= overlap_y {
        Some(vec2(sign_x * (overlap_x + extra), 0.0))
    } else {
        Some(vec2(0.0, sign_y * (overlap_y + extra)))
    }
}

fn signed_axis(delta: f32, a_ref: &str, b_ref: &str, horizontal: bool) -> f32 {
    if delta.abs() > 0.5 {
        return delta.signum();
    }
    let key = format!("{a_ref}:{b_ref}:{horizontal}");
    if stable_hash(&key) & 1 == 0 {
        1.0
    } else {
        -1.0
    }
}

fn stable_hash(s: &str) -> u64 {
    let mut h = 0xcbf29ce484222325_u64;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn clamp_to_sheet(pos: Pos2) -> Pos2 {
    let bounds = sheet_bounds_world().shrink(GRID_PX * 2.0);
    pos2(
        pos.x.clamp(bounds.left(), bounds.right()),
        pos.y.clamp(bounds.top(), bounds.bottom()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::Sym;

    fn sym(ref_des: &str, x: f32, y: f32) -> Sym {
        Sym::new_placed(
            ref_des.to_string(),
            Some("Device:R".into()),
            "R".into(),
            pos2(x, y),
            vec!["1".into(), "2".into()],
            vec![("1".into(), 0.0, -120.0), ("2".into(), 0.0, 120.0)],
        )
    }

    #[test]
    fn relax_spreads_overlapping_symbols_without_circuit_specific_rules() {
        let mut symbols = vec![
            sym("R1", 0.0, 0.0),
            sym("R2", 0.0, 0.0),
            sym("R3", 0.0, 0.0),
        ];

        assert!(relax_symbol_layout(&mut symbols, None));

        for i in 0..symbols.len() {
            for j in (i + 1)..symbols.len() {
                assert!(
                    !envelope(&symbols[i], symbols[i].pos)
                        .intersects(envelope(&symbols[j], symbols[j].pos)),
                    "{} still overlaps {}",
                    symbols[i].ref_des,
                    symbols[j].ref_des
                );
            }
        }
    }

    #[test]
    fn relax_only_moves_allowed_generated_symbols() {
        let mut symbols = vec![sym("R1", 0.0, 0.0), sym("R2", 0.0, 0.0)];
        let mut movable = HashSet::new();
        movable.insert("R2".to_string());
        let old = symbols[0].pos;

        assert!(relax_symbol_layout(&mut symbols, Some(&movable)));

        assert_eq!(symbols[0].pos, old);
        assert!(symbols[1].pos.distance(old) > GRID_PX);
    }

    #[test]
    fn connectivity_layout_places_chain_in_separate_layers() {
        let mut symbols = vec![
            sym("R1", 0.0, 0.0),
            sym("R2", 0.0, 0.0),
            sym("R3", 0.0, 0.0),
            sym("R4", 0.0, 0.0),
        ];
        let pin_nets = vec![
            ("R1".to_string(), "N12".to_string()),
            ("R2".to_string(), "N12".to_string()),
            ("R2".to_string(), "N23".to_string()),
            ("R3".to_string(), "N23".to_string()),
            ("R3".to_string(), "N34".to_string()),
            ("R4".to_string(), "N34".to_string()),
        ];

        assert!(arrange_symbols_by_connectivity(&mut symbols, &pin_nets));

        let mut xs: Vec<f32> = symbols.iter().map(|s| s.pos.x).collect();
        xs.sort_by(f32::total_cmp);
        xs.dedup_by(|a, b| (*a - *b).abs() < 0.5);
        assert!(xs.len() >= 4, "chain should become layered left-to-right");
        for i in 0..symbols.len() {
            for j in (i + 1)..symbols.len() {
                assert!(
                    !envelope(&symbols[i], symbols[i].pos)
                        .intersects(envelope(&symbols[j], symbols[j].pos)),
                    "{} still overlaps {}",
                    symbols[i].ref_des,
                    symbols[j].ref_des
                );
            }
        }
    }
}
