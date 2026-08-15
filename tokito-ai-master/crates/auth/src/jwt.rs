//! HS256 JWT issuing + validation for OTP-authenticated sessions.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

const HEADER: &[u8] = br#"{"alg":"HS256","typ":"JWT"}"#;
const MAX_TOKEN_BYTES: usize = 16 * 1_024;

/// Session lifetime, in seconds (30 days).
pub const TOKEN_TTL_SECS: i64 = 30 * 24 * 60 * 60;

/// Signed session claims. `sub` is the normalized email.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Claims {
    pub sub: String,
    pub plan: String,
    pub iat: i64,
    pub exp: i64,
}

/// Mint a 30-day HS256 token for `email`/`plan`. `now` is unix seconds.
pub fn issue_token(secret: &str, email: &str, plan: &str, now: i64) -> Result<String, JwtError> {
    if secret.is_empty() {
        return Err(JwtError::Encode);
    }
    let claims = Claims {
        sub: email.to_string(),
        plan: plan.to_string(),
        iat: now,
        exp: now.checked_add(TOKEN_TTL_SECS).ok_or(JwtError::Encode)?,
    };
    let header = URL_SAFE_NO_PAD.encode(HEADER);
    let payload =
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).map_err(|_| JwtError::Encode)?);
    let signing_input = format!("{header}.{payload}");
    let mut mac =
        Hmac::<Sha256>::new_from_slice(secret.as_bytes()).map_err(|_| JwtError::Encode)?;
    mac.update(signing_input.as_bytes());
    let signature = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
    Ok(format!("{signing_input}.{signature}"))
}

/// Validate signature + expiry and return the claims.
///
/// This is the stable surface the entitlement-middleware slice consumes: give
/// it the shared `TOKITO_AI_JWT_SECRET` and a bearer token, get back the plan.
pub fn validate_token(secret: &str, token: &str) -> Result<Claims, JwtError> {
    if secret.is_empty() || token.len() > MAX_TOKEN_BYTES {
        return Err(JwtError::Invalid);
    }
    let mut segments = token.split('.');
    let (Some(header), Some(payload), Some(signature), None) = (
        segments.next(),
        segments.next(),
        segments.next(),
        segments.next(),
    ) else {
        return Err(JwtError::Invalid);
    };
    if header.is_empty() || payload.is_empty() || signature.is_empty() {
        return Err(JwtError::Invalid);
    }
    let signature = URL_SAFE_NO_PAD
        .decode(signature)
        .map_err(|_| JwtError::Invalid)?;
    let mut mac =
        Hmac::<Sha256>::new_from_slice(secret.as_bytes()).map_err(|_| JwtError::Invalid)?;
    mac.update(format!("{header}.{payload}").as_bytes());
    mac.verify_slice(&signature)
        .map_err(|_| JwtError::Invalid)?;

    let decoded_header: JwtHeader = serde_json::from_slice(
        &URL_SAFE_NO_PAD
            .decode(header)
            .map_err(|_| JwtError::Invalid)?,
    )
    .map_err(|_| JwtError::Invalid)?;
    if decoded_header.alg != "HS256" || decoded_header.typ.as_deref() != Some("JWT") {
        return Err(JwtError::Invalid);
    }
    let claims: Claims = serde_json::from_slice(
        &URL_SAFE_NO_PAD
            .decode(payload)
            .map_err(|_| JwtError::Invalid)?,
    )
    .map_err(|_| JwtError::Invalid)?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| JwtError::Invalid)?
        .as_secs()
        .try_into()
        .map_err(|_| JwtError::Invalid)?;
    if claims.sub.is_empty() || claims.exp <= now {
        return Err(JwtError::Invalid);
    }
    Ok(claims)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JwtHeader {
    alg: String,
    typ: Option<String>,
}

/// Opaque JWT failure. Callers map both variants to 401.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JwtError {
    Encode,
    Invalid,
}

impl std::fmt::Display for JwtError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            JwtError::Encode => write!(f, "failed to encode token"),
            JwtError::Invalid => write!(f, "invalid or expired token"),
        }
    }
}

impl std::error::Error for JwtError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn now_secs() -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64
    }

    #[test]
    fn roundtrip() {
        let now = now_secs();
        let token = issue_token("secret", "joel@example.com", "pro", now).unwrap();
        let claims = validate_token("secret", &token).unwrap();
        assert_eq!(claims.sub, "joel@example.com");
        assert_eq!(claims.plan, "pro");
        assert_eq!(claims.exp, now + TOKEN_TTL_SECS);
    }

    #[test]
    fn wrong_secret_rejected() {
        let token = issue_token("secret", "a@b.co", "free", 1_000_000).unwrap();
        assert_eq!(validate_token("other", &token), Err(JwtError::Invalid));
    }

    #[test]
    fn expired_token_rejected() {
        // iat/exp both far in the past.
        let token = issue_token("secret", "a@b.co", "free", 0).unwrap();
        assert_eq!(validate_token("secret", &token), Err(JwtError::Invalid));
    }

    #[test]
    fn garbage_token_rejected() {
        assert_eq!(
            validate_token("secret", "not.a.jwt"),
            Err(JwtError::Invalid)
        );
    }

    #[test]
    fn algorithm_confusion_and_oversized_tokens_are_rejected() {
        let now = now_secs();
        let token = issue_token("secret", "a@b.co", "free", now).unwrap();
        let (_, rest) = token.split_once('.').unwrap();
        let none_header = URL_SAFE_NO_PAD.encode(br#"{"alg":"none","typ":"JWT"}"#);
        assert_eq!(
            validate_token("secret", &format!("{none_header}.{rest}")),
            Err(JwtError::Invalid)
        );
        assert_eq!(
            validate_token("secret", &"a".repeat(MAX_TOKEN_BYTES + 1)),
            Err(JwtError::Invalid)
        );
    }

    #[test]
    fn legacy_header_order_remains_compatible() {
        let now = now_secs();
        let claims = Claims {
            sub: "a@b.co".into(),
            plan: "free".into(),
            iat: now,
            exp: now + 60,
        };
        let header = URL_SAFE_NO_PAD.encode(br#"{"typ":"JWT","alg":"HS256"}"#);
        let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).unwrap());
        let signing_input = format!("{header}.{payload}");
        let mut mac = Hmac::<Sha256>::new_from_slice(b"secret").unwrap();
        mac.update(signing_input.as_bytes());
        let signature = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
        assert_eq!(
            validate_token("secret", &format!("{signing_input}.{signature}")),
            Ok(claims)
        );
    }

    #[test]
    fn empty_secret_and_expiry_overflow_are_rejected() {
        assert_eq!(issue_token("", "a@b.co", "free", 0), Err(JwtError::Encode));
        assert_eq!(
            issue_token("secret", "a@b.co", "free", i64::MAX),
            Err(JwtError::Encode)
        );
    }
}
