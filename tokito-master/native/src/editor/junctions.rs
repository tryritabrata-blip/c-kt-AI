//! Junction detection for implicit wire T-connections.

use egui::Pos2;

use crate::canvas::{Junction, WireSegment};

/// Insert junction dots where a wire endpoint lands on another wire interior.
///
/// Pure `+` crossings are not connections in a schematic unless the user places
/// a junction. Auto-joining them during symbol/terminal moves makes unrelated
/// routes latch together just because they crossed.
///
/// Only true wire terminations qualify: a point where two segments meet
/// end-to-end is a polyline continuation (bend corner or collinear chain
/// node), not a termination — a rerouted path stepping across foreign copper
/// must never weld the nets just because a chain node landed on it (§2.4,
/// tokito#318). The junction position conducts in the connectivity
/// union-find, so a wrong dot here is a real electrical merge.
pub fn ensure_junctions_at_crossings(segments: &[WireSegment], junctions: &mut Vec<Junction>) {
    let endpoints: Vec<Pos2> = segments.iter().flat_map(|s| [s.start, s.end]).collect();
    // Coincidence must be EXACT (electrical coordinates are integers on a
    // 40-unit grid, so 0.5 is exact in practice). A loose radius here counts
    // an unrelated wire's endpoint that merely lands nearby as if it were the
    // same node, so two independent branches Ting onto the same wire a couple
    // of units apart cancel each other out and BOTH lose their junction —
    // a silent disconnection. Matches the core's exact-point degree rule.
    let is_termination = |p: Pos2| endpoints.iter().filter(|e| e.distance(p) <= 0.5).count() == 1;
    for i in 0..segments.len() {
        for j in (i + 1)..segments.len() {
            for p in t_connection_points(&segments[i], &segments[j]) {
                if is_termination(p) && !junctions.iter().any(|j| j.pos.distance(p) <= 0.5) {
                    junctions.push(Junction::at(p));
                }
            }
        }
    }
}

fn t_connection_points(a: &WireSegment, b: &WireSegment) -> Vec<Pos2> {
    let mut out = Vec::new();
    for p in [a.start, a.end] {
        if point_on_segment_interior(p, b) {
            out.push(p);
        }
    }
    for p in [b.start, b.end] {
        if point_on_segment_interior(p, a)
            && !out
                .iter()
                .any(|existing: &Pos2| existing.distance(p) <= 0.5)
        {
            out.push(p);
        }
    }
    out
}

fn point_on_segment_interior(p: Pos2, seg: &WireSegment) -> bool {
    if p.distance(seg.start) <= 0.5 || p.distance(seg.end) <= 0.5 {
        return false;
    }
    point_on_segment(p, seg)
}

fn point_on_segment(p: Pos2, seg: &WireSegment) -> bool {
    let min_x = seg.start.x.min(seg.end.x) - 0.5;
    let max_x = seg.start.x.max(seg.end.x) + 0.5;
    let min_y = seg.start.y.min(seg.end.y) - 0.5;
    let max_y = seg.start.y.max(seg.end.y) + 0.5;
    if p.x < min_x || p.x > max_x || p.y < min_y || p.y > max_y {
        return false;
    }
    let horizontal = (seg.start.y - seg.end.y).abs() < 0.5;
    if horizontal {
        (p.y - seg.start.y).abs() < 0.5
    } else {
        (p.x - seg.start.x).abs() < 0.5
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_endpoint_t_connection() {
        let segs = vec![
            WireSegment::new(Pos2::new(0.0, 40.0), Pos2::new(80.0, 40.0), "N"),
            WireSegment::new(Pos2::new(40.0, 40.0), Pos2::new(40.0, 80.0), "N"),
        ];
        let mut junctions = vec![];
        ensure_junctions_at_crossings(&segs, &mut junctions);
        assert_eq!(junctions.len(), 1);
        assert!((junctions[0].pos.x - 40.0).abs() < 1.0);
        assert!((junctions[0].pos.y - 40.0).abs() < 1.0);
    }

    #[test]
    fn pure_crossing_does_not_auto_junction() {
        let segs = vec![
            WireSegment::new(Pos2::new(0.0, 40.0), Pos2::new(80.0, 40.0), "N1"),
            WireSegment::new(Pos2::new(40.0, 0.0), Pos2::new(40.0, 80.0), "N2"),
        ];
        let mut junctions = vec![];
        ensure_junctions_at_crossings(&segs, &mut junctions);
        assert!(junctions.is_empty());
    }

    // tokito#318 follow-up: two INDEPENDENT branches that T onto the same
    // wire a couple of units apart must each get their own junction. A loose
    // coincidence radius made them cancel each other out and both connections
    // silently vanished.
    #[test]
    fn nearby_independent_branches_each_get_a_junction() {
        let segs = vec![
            WireSegment::new(Pos2::new(0.0, 40.0), Pos2::new(80.0, 40.0), "BAR"),
            WireSegment::new(Pos2::new(40.0, 40.0), Pos2::new(40.0, 80.0), "B1"),
            WireSegment::new(Pos2::new(42.0, 40.0), Pos2::new(42.0, 80.0), "B2"),
        ];
        let mut junctions = vec![];
        ensure_junctions_at_crossings(&segs, &mut junctions);
        assert_eq!(
            junctions.len(),
            2,
            "each independent branch keeps its own junction"
        );
    }

    // tokito#318: a polyline stepping ACROSS a foreign wire — two chained
    // segments whose shared node lands on the foreign interior — is passage,
    // not a termination. It must not get a dot (a dot here conducts in the
    // union-find and silently welds the nets on symbol move).
    #[test]
    fn pass_through_chain_node_does_not_auto_junction() {
        let segs = vec![
            WireSegment::new(Pos2::new(0.0, 0.0), Pos2::new(80.0, 0.0), "N1"),
            WireSegment::new(Pos2::new(40.0, -40.0), Pos2::new(40.0, 0.0), "N2"),
            WireSegment::new(Pos2::new(40.0, 0.0), Pos2::new(40.0, 40.0), "N2"),
        ];
        let mut junctions = vec![];
        ensure_junctions_at_crossings(&segs, &mut junctions);
        assert!(
            junctions.is_empty(),
            "a chain node passing over a foreign wire must not weld"
        );
    }
}
