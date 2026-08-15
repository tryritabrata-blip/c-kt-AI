//! Live schematic connectivity: shared union-find graph.

use crate::canvas::{
    symbol_pin_world, Junction, NetLabel, NoConnect, PowerSymbol, Sym, WireSegment,
};
use tokito::connectivity::{
    rebuild_connectivity, ConnLabel, ConnPin, ConnPoint, ConnPower, ConnSegment, ConnectivityInput,
    LabelKind,
};
use tokito::models::NetLabelKind as DocLabelKind;

pub struct ConnectivitySnapshot {
    pub pin_net: std::collections::HashMap<(String, String), uuid::Uuid>,
    pub net_names: std::collections::HashMap<uuid::Uuid, String>,
}

/// Sync existing anchors and rebuild topological nets.
///
/// Connectivity refreshes must not create new pin ownership (plan §2.4):
/// wire endpoints conduct through the anchors they already carry, never
/// through positional proximity to a pin.
pub fn refresh_connectivity(
    symbols: &[Sym],
    segments: &mut [WireSegment],
    junctions: &mut Vec<Junction>,
    net_labels: &[NetLabel],
    power_symbols: &[PowerSymbol],
    no_connects: &[NoConnect],
) -> ConnectivitySnapshot {
    crate::canvas::sync_anchored_wire_endpoints(segments, symbols);
    super::junctions::ensure_junctions_at_crossings(segments, junctions);
    apply_connectivity_graph(
        symbols,
        segments,
        junctions,
        net_labels,
        power_symbols,
        no_connects,
    )
}

fn apply_connectivity_graph(
    symbols: &[Sym],
    segments: &mut [WireSegment],
    junctions: &[Junction],
    net_labels: &[NetLabel],
    power_symbols: &[PowerSymbol],
    no_connects: &[NoConnect],
) -> ConnectivitySnapshot {
    let input = build_connectivity_input(
        symbols,
        segments,
        junctions,
        net_labels,
        power_symbols,
        no_connects,
    );
    let result = rebuild_connectivity(&input);
    for (i, seg) in segments.iter_mut().enumerate() {
        if let Some((net_id, name)) = result.segment_nets.get(i) {
            seg.net_id = *net_id;
            seg.net = name.clone();
        }
    }
    ConnectivitySnapshot {
        pin_net: result.pin_net,
        net_names: result.display_name,
    }
}

fn build_connectivity_input(
    symbols: &[Sym],
    segments: &[WireSegment],
    junctions: &[Junction],
    net_labels: &[NetLabel],
    power_symbols: &[PowerSymbol],
    no_connects: &[NoConnect],
) -> ConnectivityInput {
    let mut pins = Vec::new();
    for sym in symbols {
        if sym.pin_layout.is_empty() {
            for pin_name in &sym.pins {
                let pw = symbol_pin_world(sym, pin_name);
                pins.push(ConnPin {
                    ref_des: sym.ref_des.clone(),
                    pin_name: pin_name.clone(),
                    position: ConnPoint {
                        x: pw.x as f64,
                        y: pw.y as f64,
                    },
                });
            }
            continue;
        }

        for (pin_name, _, _) in &sym.pin_layout {
            let pw = symbol_pin_world(sym, pin_name);
            pins.push(ConnPin {
                ref_des: sym.ref_des.clone(),
                pin_name: pin_name.clone(),
                position: ConnPoint {
                    x: pw.x as f64,
                    y: pw.y as f64,
                },
            });
        }
    }

    let segments_in: Vec<ConnSegment> = segments
        .iter()
        .map(|s| ConnSegment {
            start: ConnPoint {
                x: s.start.x as f64,
                y: s.start.y as f64,
            },
            end: ConnPoint {
                x: s.end.x as f64,
                y: s.end.y as f64,
            },
            net_hint: (!s.net.trim().is_empty()).then(|| s.net.clone()),
            prior_net_id: Some(s.net_id),
        })
        .collect();

    ConnectivityInput {
        pins,
        segments: segments_in,
        junctions: junctions
            .iter()
            .map(|j| ConnPoint {
                x: j.pos.x as f64,
                y: j.pos.y as f64,
            })
            .collect(),
        labels: net_labels
            .iter()
            .map(|l| ConnLabel {
                position: ConnPoint {
                    x: l.pos.x as f64,
                    y: l.pos.y as f64,
                },
                name: l.name.clone(),
                kind: label_kind(l.kind),
            })
            .collect(),
        power: power_symbols
            .iter()
            .map(|p| ConnPower {
                position: ConnPoint {
                    x: p.pos.x as f64,
                    y: p.pos.y as f64,
                },
                name: p.name.clone(),
            })
            .collect(),
        no_connects: no_connects
            .iter()
            .map(|n| ConnPoint {
                x: n.pos.x as f64,
                y: n.pos.y as f64,
            })
            .collect(),
    }
}

fn label_kind(k: DocLabelKind) -> LabelKind {
    match k {
        DocLabelKind::Global => LabelKind::Global,
        DocLabelKind::Hierarchical => LabelKind::Hierarchical,
        DocLabelKind::Local | DocLabelKind::NetClassDirective => LabelKind::Local,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::WireSegment;
    use egui::Pos2;

    #[test]
    fn graph_unifies_touching_segments_by_net_id() {
        let symbols: Vec<Sym> = vec![];
        let mut segs = vec![
            WireSegment::new(Pos2::new(0.0, 0.0), Pos2::new(40.0, 0.0), "NET_A"),
            WireSegment::new(Pos2::new(40.0, 0.0), Pos2::new(80.0, 0.0), "NET_B"),
        ];
        refresh_connectivity(&symbols, &mut segs, &mut vec![], &[], &[], &[]);
        assert_eq!(segs[0].net_id, segs[1].net_id);
        assert_eq!(segs[0].net, segs[1].net);
    }

    // §2.4 regression: a refresh must never mint pin anchors from positional
    // coincidence — a wire endpoint sitting exactly on a pin stays unanchored
    // unless a deliberate edit anchored it.
    #[test]
    fn refresh_never_creates_pin_anchors_from_coincidence() {
        let symbols = vec![Sym {
            uid: uuid::Uuid::new_v4(),
            ref_des: "R1".into(),
            part_id: None,
            pos: Pos2::new(40.0, 0.0),
            rotation_deg: 0.0,
            mirror: tokito::models::MirrorMode::None,
            pins: vec!["1".into()],
            footprint_ref: None,
            symbol_id: None,
            pin_layout: vec![("1".into(), 0.0, 0.0)],
            pin_electrical: std::collections::HashMap::new(),
            value: String::new(),
            fields: Default::default(),
        }];
        let mut segs = vec![WireSegment::new(
            Pos2::new(0.0, 0.0),
            Pos2::new(40.0, 0.0),
            "N",
        )];

        refresh_connectivity(&symbols, &mut segs, &mut vec![], &[], &[], &[]);

        assert!(segs[0].start_pin.is_none());
        assert!(segs[0].end_pin.is_none());
    }
}
