//! Shared helpers for the gateway chat client.

pub const DEFAULT_MAX_COMPLETION_TOKENS: i64 = 8192;

pub fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}
