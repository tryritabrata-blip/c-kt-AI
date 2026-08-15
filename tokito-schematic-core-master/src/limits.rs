use crate::CoreDocument;

/// Conservative production limits applied before canonical documents are
/// published or retained in undo history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceLimits {
    pub max_sheets: usize,
    pub max_symbols: usize,
    pub max_nodes: usize,
    pub max_wire_paths: usize,
    pub max_wire_edges: usize,
    pub max_other_items: usize,
    pub max_string_bytes: usize,
    pub max_embedded_symbol_bytes: usize,
    /// Largest member span a single vector bus may declare (P5). Mirrors the
    /// parse-time cap [`crate::MAX_BUS_VECTOR_SPAN`].
    pub max_bus_vector_span: usize,
}

impl ResourceLimits {
    pub const PRODUCTION: Self = Self {
        max_sheets: 128,
        max_symbols: 100_000,
        max_nodes: 500_000,
        max_wire_paths: 500_000,
        max_wire_edges: 1_000_000,
        max_other_items: 500_000,
        max_string_bytes: 64 * 1024 * 1024,
        max_embedded_symbol_bytes: 64 * 1024 * 1024,
        max_bus_vector_span: crate::MAX_BUS_VECTOR_SPAN,
    };
}

impl Default for ResourceLimits {
    fn default() -> Self {
        Self::PRODUCTION
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResourceLimitError {
    #[error("{kind} count {actual} exceeds limit {limit}")]
    ItemCount {
        kind: &'static str,
        actual: usize,
        limit: usize,
    },
    #[error("document string data exceeds limit {limit} bytes")]
    StringBytes { limit: usize },
    #[error("embedded symbol data exceeds limit {limit} bytes")]
    EmbeddedSymbolBytes { limit: usize },
    #[error("a bus vector spans more than the limit {limit} members")]
    BusVectorSpan { limit: usize },
}

impl CoreDocument {
    pub fn check_resource_limits(&self, limits: ResourceLimits) -> Result<(), ResourceLimitError> {
        check_count("sheet", self.sheets.len(), limits.max_sheets)?;

        let mut symbols = 0_usize;
        let mut nodes = 0_usize;
        let mut paths = 0_usize;
        let mut edges = 0_usize;
        let mut other_items = 0_usize;
        let mut string_bytes = 0_usize;

        for (sheet_id, sheet) in &self.sheets {
            symbols = symbols.saturating_add(sheet.symbols.len());
            nodes = nodes.saturating_add(sheet.nodes.len());
            paths = paths.saturating_add(sheet.wire_paths.len());
            edges = edges.saturating_add(
                sheet
                    .wire_paths
                    .values()
                    .map(|path| path.edges.len())
                    .sum::<usize>(),
            );
            other_items = other_items.saturating_add(
                sheet
                    .labels
                    .len()
                    .saturating_add(sheet.power_ports.len())
                    .saturating_add(sheet.no_connects.len())
                    .saturating_add(sheet.text_items.len())
                    .saturating_add(sheet.buses.len())
                    .saturating_add(sheet.markers.len())
                    .saturating_add(sheet.sheet_symbols.len())
                    .saturating_add(
                        sheet
                            .sheet_symbols
                            .values()
                            .map(|instance| instance.pins.len())
                            .sum::<usize>(),
                    )
                    .saturating_add(sheet.hierarchical_ports.len())
                    .saturating_add(sheet.bus_paths.len())
                    .saturating_add(
                        sheet
                            .bus_paths
                            .values()
                            .map(|path| path.edges.len())
                            .sum::<usize>(),
                    )
                    .saturating_add(sheet.bus_entries.len()),
            );

            for path in sheet.bus_paths.values() {
                add_bytes(
                    &mut string_bytes,
                    path.name.to_string().len(),
                    limits.max_string_bytes,
                )?;
                if let Some(span) = path.name.vector_span() {
                    if span > limits.max_bus_vector_span {
                        return Err(ResourceLimitError::BusVectorSpan {
                            limit: limits.max_bus_vector_span,
                        });
                    }
                }
            }
            for entry in sheet.bus_entries.values() {
                add_bytes(
                    &mut string_bytes,
                    entry.member.len(),
                    limits.max_string_bytes,
                )?;
            }

            add_bytes(&mut string_bytes, sheet_id.0.len(), limits.max_string_bytes)?;
            add_bytes(&mut string_bytes, sheet.name.len(), limits.max_string_bytes)?;
            add_bytes(&mut string_bytes, sheet.path.len(), limits.max_string_bytes)?;
            for (key, value) in &sheet.title_block {
                add_bytes(
                    &mut string_bytes,
                    key.len().saturating_add(value.len()),
                    limits.max_string_bytes,
                )?;
            }
            for symbol in sheet.symbols.values() {
                add_bytes(
                    &mut string_bytes,
                    symbol
                        .reference
                        .len()
                        .saturating_add(symbol.value.as_deref().map_or(0, str::len))
                        .saturating_add(symbol.library_id.as_deref().map_or(0, str::len))
                        .saturating_add(symbol.footprint_ref.as_deref().map_or(0, str::len)),
                    limits.max_string_bytes,
                )?;
                for (key, value) in &symbol.fields {
                    add_bytes(
                        &mut string_bytes,
                        key.len().saturating_add(value.len()),
                        limits.max_string_bytes,
                    )?;
                }
                for pin in symbol.pins.values() {
                    add_bytes(
                        &mut string_bytes,
                        pin.key
                            .0
                            .len()
                            .saturating_add(pin.number.as_deref().map_or(0, str::len))
                            .saturating_add(pin.name.len()),
                        limits.max_string_bytes,
                    )?;
                }
            }
            for label in sheet.labels.values() {
                add_bytes(&mut string_bytes, label.name.len(), limits.max_string_bytes)?;
            }
            for port in sheet.power_ports.values() {
                add_bytes(&mut string_bytes, port.name.len(), limits.max_string_bytes)?;
            }
            for text in sheet.text_items.values() {
                add_bytes(&mut string_bytes, text.text.len(), limits.max_string_bytes)?;
            }
            for bus in sheet.buses.values() {
                add_bytes(
                    &mut string_bytes,
                    bus.name.as_deref().map_or(0, str::len),
                    limits.max_string_bytes,
                )?;
            }
            for marker in sheet.markers.values() {
                add_bytes(
                    &mut string_bytes,
                    marker
                        .severity
                        .len()
                        .saturating_add(marker.code.len())
                        .saturating_add(marker.message.len())
                        .saturating_add(marker.instance_ref.as_deref().map_or(0, str::len))
                        .saturating_add(marker.net_name.as_deref().map_or(0, str::len)),
                    limits.max_string_bytes,
                )?;
            }
            for instance in sheet.sheet_symbols.values() {
                add_bytes(
                    &mut string_bytes,
                    instance.child.0.len(),
                    limits.max_string_bytes,
                )?;
                for pin in instance.pins.values() {
                    add_bytes(&mut string_bytes, pin.name.len(), limits.max_string_bytes)?;
                }
            }
            for port in sheet.hierarchical_ports.values() {
                add_bytes(&mut string_bytes, port.name.len(), limits.max_string_bytes)?;
            }
        }

        check_count("symbol", symbols, limits.max_symbols)?;
        check_count("topology node", nodes, limits.max_nodes)?;
        check_count("wire path", paths, limits.max_wire_paths)?;
        check_count("wire edge", edges, limits.max_wire_edges)?;
        check_count("other item", other_items, limits.max_other_items)?;

        for net in self.logical_nets.values() {
            add_bytes(
                &mut string_bytes,
                net.name.as_deref().map_or(0, str::len),
                limits.max_string_bytes,
            )?;
        }

        let mut embedded_bytes = 0_usize;
        for (key, value) in &self.embedded_symbols {
            embedded_bytes = embedded_bytes
                .checked_add(key.len())
                .and_then(|total| total.checked_add(value.len()))
                .ok_or(ResourceLimitError::EmbeddedSymbolBytes {
                    limit: limits.max_embedded_symbol_bytes,
                })?;
            if embedded_bytes > limits.max_embedded_symbol_bytes {
                return Err(ResourceLimitError::EmbeddedSymbolBytes {
                    limit: limits.max_embedded_symbol_bytes,
                });
            }
        }
        Ok(())
    }

    /// Conservative in-memory size estimate used to bound snapshot history.
    pub fn estimated_size_bytes(&self) -> usize {
        let mut bytes = std::mem::size_of::<Self>();
        bytes = bytes.saturating_add(
            self.logical_nets
                .len()
                .saturating_mul(std::mem::size_of::<crate::LogicalNet>()),
        );
        for net in self.logical_nets.values() {
            bytes = bytes.saturating_add(net.name.as_deref().map_or(0, str::len));
        }
        for (sheet_id, sheet) in &self.sheets {
            bytes = bytes
                .saturating_add(std::mem::size_of::<crate::Sheet>())
                .saturating_add(sheet_id.0.len())
                .saturating_add(sheet.name.len())
                .saturating_add(sheet.path.len());
            for (key, value) in &sheet.title_block {
                bytes = bytes.saturating_add(key.len()).saturating_add(value.len());
            }
            for symbol in sheet.symbols.values() {
                bytes = bytes
                    .saturating_add(std::mem::size_of::<crate::SymbolInstance>())
                    .saturating_add(symbol.reference.len())
                    .saturating_add(symbol.value.as_deref().map_or(0, str::len))
                    .saturating_add(symbol.library_id.as_deref().map_or(0, str::len))
                    .saturating_add(symbol.footprint_ref.as_deref().map_or(0, str::len));
                for (key, value) in &symbol.fields {
                    bytes = bytes.saturating_add(key.len()).saturating_add(value.len());
                }
                for pin in symbol.pins.values() {
                    bytes = bytes
                        .saturating_add(std::mem::size_of::<crate::Pin>())
                        .saturating_add(pin.key.0.len())
                        .saturating_add(pin.number.as_deref().map_or(0, str::len))
                        .saturating_add(pin.name.len());
                }
                bytes = bytes.saturating_add(
                    symbol
                        .pin_order
                        .iter()
                        .map(|key| std::mem::size_of::<crate::PinKey>() + key.0.len())
                        .sum::<usize>(),
                );
            }
            bytes = bytes
                .saturating_add(
                    sheet
                        .nodes
                        .len()
                        .saturating_mul(std::mem::size_of::<crate::TopologyNode>()),
                )
                .saturating_add(
                    sheet
                        .labels
                        .len()
                        .saturating_mul(std::mem::size_of::<crate::NetLabel>()),
                )
                .saturating_add(
                    sheet
                        .power_ports
                        .len()
                        .saturating_mul(std::mem::size_of::<crate::PowerPort>()),
                )
                .saturating_add(
                    sheet
                        .no_connects
                        .len()
                        .saturating_mul(std::mem::size_of::<crate::NoConnect>()),
                )
                .saturating_add(
                    sheet
                        .text_items
                        .len()
                        .saturating_mul(std::mem::size_of::<crate::TextItem>()),
                )
                .saturating_add(
                    sheet
                        .buses
                        .len()
                        .saturating_mul(std::mem::size_of::<crate::Bus>()),
                )
                .saturating_add(
                    sheet
                        .markers
                        .len()
                        .saturating_mul(std::mem::size_of::<crate::CompatibilityMarker>()),
                );
            for path in sheet.wire_paths.values() {
                bytes = bytes
                    .saturating_add(std::mem::size_of::<crate::WirePath>())
                    .saturating_add(
                        path.edges
                            .len()
                            .saturating_mul(std::mem::size_of::<crate::WireEdge>()),
                    )
                    .saturating_add(
                        path.edge_order
                            .len()
                            .saturating_mul(std::mem::size_of::<crate::WireEdgeId>()),
                    );
            }
            bytes = bytes.saturating_add(
                sheet
                    .labels
                    .values()
                    .map(|item| item.name.len())
                    .sum::<usize>(),
            );
            bytes = bytes.saturating_add(
                sheet
                    .power_ports
                    .values()
                    .map(|item| item.name.len())
                    .sum::<usize>(),
            );
            bytes = bytes.saturating_add(
                sheet
                    .text_items
                    .values()
                    .map(|item| item.text.len())
                    .sum::<usize>(),
            );
            bytes = bytes.saturating_add(
                sheet
                    .buses
                    .values()
                    .map(|item| item.name.as_deref().map_or(0, str::len))
                    .sum::<usize>(),
            );
            for marker in sheet.markers.values() {
                bytes = bytes
                    .saturating_add(marker.severity.len())
                    .saturating_add(marker.code.len())
                    .saturating_add(marker.message.len())
                    .saturating_add(marker.instance_ref.as_deref().map_or(0, str::len))
                    .saturating_add(marker.net_name.as_deref().map_or(0, str::len));
            }
            for instance in sheet.sheet_symbols.values() {
                bytes = bytes
                    .saturating_add(std::mem::size_of::<crate::SheetSymbol>())
                    .saturating_add(instance.child.0.len());
                for pin in instance.pins.values() {
                    bytes = bytes
                        .saturating_add(std::mem::size_of::<crate::SheetPin>())
                        .saturating_add(pin.name.len());
                }
                bytes = bytes.saturating_add(
                    instance
                        .pin_order
                        .len()
                        .saturating_mul(std::mem::size_of::<crate::SheetPinId>()),
                );
            }
            for port in sheet.hierarchical_ports.values() {
                bytes = bytes
                    .saturating_add(std::mem::size_of::<crate::HierarchicalPort>())
                    .saturating_add(port.name.len());
            }
            for path in sheet.bus_paths.values() {
                bytes = bytes
                    .saturating_add(std::mem::size_of::<crate::BusPath>())
                    .saturating_add(path.name.to_string().len())
                    .saturating_add(
                        path.edges
                            .len()
                            .saturating_mul(std::mem::size_of::<crate::BusEdge>()),
                    )
                    .saturating_add(
                        path.edge_order
                            .len()
                            .saturating_mul(std::mem::size_of::<crate::BusEdgeId>()),
                    );
            }
            for entry in sheet.bus_entries.values() {
                bytes = bytes
                    .saturating_add(std::mem::size_of::<crate::BusEntry>())
                    .saturating_add(entry.member.len());
            }
        }
        for (key, value) in &self.embedded_symbols {
            bytes = bytes.saturating_add(key.len()).saturating_add(value.len());
        }
        // Allow for B-tree nodes, allocator metadata, and spare vector capacity.
        bytes.saturating_mul(2)
    }
}

fn check_count(kind: &'static str, actual: usize, limit: usize) -> Result<(), ResourceLimitError> {
    if actual > limit {
        return Err(ResourceLimitError::ItemCount {
            kind,
            actual,
            limit,
        });
    }
    Ok(())
}

fn add_bytes(total: &mut usize, amount: usize, limit: usize) -> Result<(), ResourceLimitError> {
    *total = total
        .checked_add(amount)
        .ok_or(ResourceLimitError::StringBytes { limit })?;
    if *total > limit {
        return Err(ResourceLimitError::StringBytes { limit });
    }
    Ok(())
}
