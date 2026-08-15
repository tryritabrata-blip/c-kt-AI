use serde::Serialize;
use uuid::Uuid;

pub const TRACEPARENT_HEADER: &str = "traceparent";

/// A validated W3C trace context. Tokito supports version 00 and deliberately
/// stores no vendor `tracestate`, so durable jobs never retain caller metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TraceContext(String);

impl TraceContext {
    pub fn generate() -> Self {
        Self::from_parts(random_nonzero_hex(32), random_nonzero_hex(16), "01")
    }

    pub fn parse(value: &str) -> Option<Self> {
        if value.len() != 55
            || value.as_bytes().get(2) != Some(&b'-')
            || value.as_bytes().get(35) != Some(&b'-')
            || value.as_bytes().get(52) != Some(&b'-')
        {
            return None;
        }
        let version = &value[0..2];
        let trace_id = &value[3..35];
        let parent_id = &value[36..52];
        let flags = &value[53..55];
        if version != "00"
            || !lower_hex(trace_id)
            || !lower_hex(parent_id)
            || !lower_hex(flags)
            || trace_id.bytes().all(|byte| byte == b'0')
            || parent_id.bytes().all(|byte| byte == b'0')
        {
            return None;
        }
        Some(Self(value.to_owned()))
    }

    pub fn child(&self) -> Self {
        Self::from_parts(
            self.trace_id().to_owned(),
            random_nonzero_hex(16),
            self.flags(),
        )
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
    pub fn trace_id(&self) -> &str {
        &self.0[3..35]
    }
    pub fn flags(&self) -> &str {
        &self.0[53..55]
    }

    fn from_parts(trace_id: String, parent_id: String, flags: &str) -> Self {
        Self(format!("00-{trace_id}-{parent_id}-{flags}"))
    }
}

fn random_nonzero_hex(length: usize) -> String {
    loop {
        let value = Uuid::new_v4().simple().to_string();
        let selected = &value[..length];
        if !selected.bytes().all(|byte| byte == b'0') {
            return selected.to_owned();
        }
    }
}

fn lower_hex(value: &str) -> bool {
    value
        .bytes()
        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_parser_rejects_malformed_and_zero_ids() {
        assert!(
            TraceContext::parse("00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01")
                .is_some()
        );
        for invalid in [
            "00-4BF92F3577B34DA6A3CE929D0E0E4736-00f067aa0ba902b7-01",
            "00-00000000000000000000000000000000-00f067aa0ba902b7-01",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-0000000000000000-01",
            "01-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01-extra",
        ] {
            assert!(TraceContext::parse(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn children_keep_trace_and_flags_but_rotate_parent() {
        let root = TraceContext::generate();
        let child = root.child();
        assert_eq!(root.trace_id(), child.trace_id());
        assert_eq!(root.flags(), child.flags());
        assert_ne!(root.as_str(), child.as_str());
    }
}
