//! Razorpay webhook signature verification.
//!
//! Razorpay signs each webhook delivery with `X-Razorpay-Signature`: a hex
//! HMAC-SHA256 of the *raw* request body, keyed with the webhook secret
//! configured in the Razorpay dashboard. See
//! <https://razorpay.com/docs/webhooks/validate-test/>.

use hmac::{Hmac, Mac};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

/// Verify `signature` (the `X-Razorpay-Signature` header value, expected to
/// be lowercase hex) against an HMAC-SHA256 of `body` keyed with `secret`.
///
/// Comparison is constant-time over the decoded bytes: we never short-circuit
/// on a mismatched hex string, and `Mac::verify_slice` internally compares in
/// constant time.
pub fn verify_signature(secret: &str, body: &[u8], signature: &str) -> bool {
    let Ok(expected_bytes) = hex::decode(signature.trim()) else {
        return false;
    };
    let Ok(mut mac) = HmacSha256::new_from_slice(secret.as_bytes()) else {
        // HMAC accepts any key length, so this only fails on an allocation
        // error — treat as "cannot verify" rather than panic.
        return false;
    };
    mac.update(body);
    mac.verify_slice(&expected_bytes).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use hmac::Mac;

    fn sign(secret: &str, body: &[u8]) -> String {
        let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).unwrap();
        mac.update(body);
        hex::encode(mac.finalize().into_bytes())
    }

    #[test]
    fn valid_signature_passes() {
        let body = br#"{"event":"subscription.activated"}"#;
        let sig = sign("whsec", body);
        assert!(verify_signature("whsec", body, &sig));
    }

    #[test]
    fn wrong_secret_fails() {
        let body = br#"{"event":"subscription.activated"}"#;
        let sig = sign("whsec", body);
        assert!(!verify_signature("other-secret", body, &sig));
    }

    #[test]
    fn tampered_body_fails() {
        let body = br#"{"event":"subscription.activated"}"#;
        let sig = sign("whsec", body);
        let tampered = br#"{"event":"subscription.cancelled"}"#;
        assert!(!verify_signature("whsec", tampered, &sig));
    }

    #[test]
    fn malformed_signature_fails() {
        let body = br#"{"event":"subscription.activated"}"#;
        assert!(!verify_signature("whsec", body, "not-hex!!"));
        assert!(!verify_signature("whsec", body, ""));
        assert!(!verify_signature("whsec", body, "deadbeef"));
    }
}
