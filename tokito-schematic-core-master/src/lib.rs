//! Pure, deterministic schematic geometry and canonical topology.
//!
//! This crate intentionally has no UI, rendering, persistence, database, or
//! network dependencies. Compatibility adapters belong to their format-owning
//! crates so dependencies remain acyclic.
#![forbid(unsafe_code)]

mod bus;
mod commands;
mod connectivity;
mod engine;
mod geometry;
mod limits;
mod migration;
mod model;
mod routing;
mod validation;

pub use bus::*;
pub use commands::*;
pub use connectivity::*;
pub use engine::*;
pub use geometry::*;
pub use limits::*;
pub use migration::*;
pub use model::*;
pub use routing::*;
pub use validation::*;

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use uuid::Uuid;

    use super::*;

    fn symbol(sheet: &mut Sheet, position: Point) -> (SymbolId, PinKey) {
        let id = SymbolId::new(Uuid::new_v4());
        let key = PinKey::new("1");
        sheet.symbols.insert(
            id,
            SymbolInstance {
                id,
                part_id: None,
                library_id: Some("Device:R".into()),
                reference: "R1".into(),
                value: Some("10k".into()),
                position,
                rotation: Rotation::R90,
                mirror: Mirror::Y,
                fields: BTreeMap::new(),
                footprint_ref: None,
                pins: BTreeMap::from([(
                    key.clone(),
                    Pin {
                        key: key.clone(),
                        number: Some("1".into()),
                        name: "A".into(),
                        electrical_type: ElectricalPinType::Passive,
                        offset: Point::new(40, 0),
                        orientation: Orientation::Right,
                        visible: true,
                    },
                )]),
                pin_order: vec![key.clone()],
                body: None,
            },
        );
        (id, key)
    }

    #[test]
    fn pin_anchor_uses_exact_mirror_then_rotation_transform() {
        let mut document = CoreDocument::empty();
        let sheet_id = SheetId::new("root");
        let mut sheet = Sheet::empty(sheet_id.clone(), "Root", "/");
        let (symbol_id, pin) = symbol(&mut sheet, Point::new(100, 100));
        document.sheets.insert(sheet_id, sheet);

        let anchor = Anchor::Pin(PinAnchor {
            symbol_id,
            pin,
            legacy: None,
        });
        document.sheet_order.push(SheetId::new("root"));
        assert_eq!(document.anchor_position(&anchor), Some(Point::new(100, 60)));
    }

    #[test]
    fn validation_rejects_implicit_or_misaligned_topology() {
        let mut document = CoreDocument::empty();
        let sheet_id = SheetId::new("root");
        let mut sheet = Sheet::empty(sheet_id.clone(), "Root", "/");
        let free_id = NodeId::new(Uuid::new_v4());
        sheet.nodes.insert(
            free_id,
            TopologyNode {
                id: free_id,
                kind: NodeKind::Free,
                position: Point::new(0, 0),
            },
        );
        let other_id = NodeId::new(Uuid::new_v4());
        sheet.nodes.insert(
            other_id,
            TopologyNode {
                id: other_id,
                kind: NodeKind::Free,
                position: Point::new(40, 40),
            },
        );
        let edge_id = WireEdgeId::new(Uuid::new_v4());
        let path_id = WirePathId::new(Uuid::new_v4());
        sheet.wire_paths.insert(
            path_id,
            WirePath {
                id: path_id,
                logical_net: None,
                edges: BTreeMap::from([(
                    edge_id,
                    WireEdge {
                        id: edge_id,
                        start: WireEndpoint {
                            position: Point::new(0, 1),
                            anchor: Anchor::Free(free_id),
                        },
                        end: WireEndpoint {
                            position: Point::new(40, 40),
                            anchor: Anchor::Free(other_id),
                        },
                    },
                )]),
                edge_order: vec![edge_id],
            },
        );
        document.sheets.insert(sheet_id, sheet);
        document.sheet_order.push(SheetId::new("root"));

        let errors = document.validate();
        assert!(errors
            .iter()
            .any(|error| matches!(error, ValidationError::AnchorPositionMismatch { .. })));
        assert!(errors
            .iter()
            .any(|error| matches!(error, ValidationError::NonOrthogonalEdge { .. })));
    }
}
