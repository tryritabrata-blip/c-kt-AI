//! Plan entitlements: which models a plan may call and how many tokens it may
//! spend per calendar month. Parsed once from the environment at startup and
//! then applied as pure functions so the decision logic is fully unit-testable.

/// The two shipping plans. Unknown JWT `plan` strings degrade to [`Plan::Free`]
/// (fail closed to the more restrictive tier).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    Free,
    Pro,
}

impl Plan {
    /// Map a JWT `plan` claim to a [`Plan`], defaulting to `Free`.
    pub fn from_claim(plan: &str) -> Self {
        match plan.trim().to_ascii_lowercase().as_str() {
            "pro" => Plan::Pro,
            _ => Plan::Free,
        }
    }
}

/// Why a request was refused. Maps to the OpenAI-style error bodies in the api
/// crate (403 `model_not_allowed`, 429 `budget_exhausted`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Denial {
    ModelNotAllowed,
    BudgetExhausted,
}

/// A parsed per-plan policy: an optional model allowlist (empty = all allowed)
/// and a monthly token cap (0 = unlimited).
#[derive(Debug, Clone, PartialEq, Eq)]
struct PlanPolicy {
    /// Allowed models. Empty means every model is allowed.
    models: Vec<String>,
    /// Monthly token cap. 0 means unlimited.
    monthly_tokens: i64,
    requests_per_window: i64,
}

impl PlanPolicy {
    fn model_allowed(&self, model: &str) -> bool {
        self.models.is_empty() || self.models.iter().any(|m| m == model)
    }

    /// True if a request may proceed given tokens already used this month.
    /// The cap is a ceiling on *starting* a request: a user at or over the cap
    /// is blocked; unlimited (0) never blocks.
    fn within_budget(&self, used_this_month: i64) -> bool {
        self.monthly_tokens == 0 || used_this_month < self.monthly_tokens
    }
}

/// Startup entitlement configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entitlements {
    /// When true, proxy routes require a valid JWT. When false, anonymous
    /// requests behave as today, but a presented valid JWT is still metered and
    /// enforced (soft rollout).
    pub require_auth: bool,
    free: PlanPolicy,
    pro: PlanPolicy,
    request_window_seconds: i64,
}

impl Entitlements {
    /// Build from environment variables. The binary default permits an
    /// intentionally open development gateway; production deployment sets
    /// `require_auth` on. Model restrictions default open, free cap 500k, pro
    /// unlimited.
    pub fn from_env() -> Self {
        let require_auth = env_bool("TOKITO_AI_REQUIRE_AUTH");
        let free_models = env_csv("TOKITO_AI_FREE_MODELS");
        let pro_models = env_csv("TOKITO_AI_PRO_MODELS");
        let free_tokens = env_i64("TOKITO_AI_FREE_MONTHLY_TOKENS", 500_000);
        let pro_tokens = env_i64("TOKITO_AI_PRO_MONTHLY_TOKENS", 0);
        let free_requests = env_i64("TOKITO_AI_FREE_REQUESTS_PER_WINDOW", 30).max(0);
        let pro_requests = env_i64("TOKITO_AI_PRO_REQUESTS_PER_WINDOW", 120).max(0);
        let request_window_seconds = env_i64("TOKITO_AI_REQUEST_WINDOW_SECONDS", 60).max(1);
        Self {
            require_auth,
            free: PlanPolicy {
                models: free_models,
                monthly_tokens: free_tokens,
                requests_per_window: free_requests,
            },
            pro: PlanPolicy {
                models: pro_models,
                monthly_tokens: pro_tokens,
                requests_per_window: pro_requests,
            },
            request_window_seconds,
        }
    }

    /// Build entitlements explicitly (tests, or non-env callers). `free_models`
    /// / `pro_models` empty means all models allowed; a `0` cap means unlimited.
    pub fn new(
        require_auth: bool,
        free_models: Vec<String>,
        free_monthly_tokens: i64,
        pro_models: Vec<String>,
        pro_monthly_tokens: i64,
    ) -> Self {
        Self {
            require_auth,
            free: PlanPolicy {
                models: free_models,
                monthly_tokens: free_monthly_tokens,
                requests_per_window: 0,
            },
            pro: PlanPolicy {
                models: pro_models,
                monthly_tokens: pro_monthly_tokens,
                requests_per_window: 0,
            },
            request_window_seconds: 60,
        }
    }

    /// Override request-rate policies. A zero plan limit disables that plan's
    /// limiter; `window_seconds` is clamped to at least one second.
    pub fn with_rate_limits(
        mut self,
        free_requests: i64,
        pro_requests: i64,
        window_seconds: i64,
    ) -> Self {
        self.free.requests_per_window = free_requests.max(0);
        self.pro.requests_per_window = pro_requests.max(0);
        self.request_window_seconds = window_seconds.max(1);
        self
    }

    pub fn request_limit(&self, plan: Plan) -> i64 {
        self.policy(plan).requests_per_window
    }

    pub fn request_window_seconds(&self) -> i64 {
        self.request_window_seconds
    }

    fn policy(&self, plan: Plan) -> &PlanPolicy {
        match plan {
            Plan::Free => &self.free,
            Plan::Pro => &self.pro,
        }
    }

    /// The monthly token cap for a plan (0 = unlimited). Callers can skip the
    /// usage query entirely when this is 0.
    pub fn monthly_cap(&self, plan: Plan) -> i64 {
        self.policy(plan).monthly_tokens
    }

    /// Does this plan have a finite monthly cap worth querying usage for?
    pub fn has_budget_cap(&self, plan: Plan) -> bool {
        self.policy(plan).monthly_tokens > 0
    }

    /// Decide whether a request for `model` on `plan`, with `used_this_month`
    /// tokens already spent, may proceed. `Ok(())` means allowed.
    pub fn check(&self, plan: Plan, model: &str, used_this_month: i64) -> Result<(), Denial> {
        let policy = self.policy(plan);
        if !policy.model_allowed(model) {
            return Err(Denial::ModelNotAllowed);
        }
        if !policy.within_budget(used_this_month) {
            return Err(Denial::BudgetExhausted);
        }
        Ok(())
    }
}

/// Parse a boolean env var: `1`/`true` (case-insensitive) = true; anything else
/// (including unset) = false.
fn env_bool(key: &str) -> bool {
    std::env::var(key)
        .ok()
        .map(|v| {
            let v = v.trim().to_ascii_lowercase();
            v == "1" || v == "true"
        })
        .unwrap_or(false)
}

/// Parse a comma-separated allowlist; trims, drops empties.
fn env_csv(key: &str) -> Vec<String> {
    std::env::var(key)
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// Parse an i64 env var, falling back to `default` when unset or unparseable.
fn env_i64(key: &str, default: i64) -> i64 {
    std::env::var(key)
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(default)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ent(free_models: &[&str], free_cap: i64, pro_models: &[&str], pro_cap: i64) -> Entitlements {
        Entitlements {
            require_auth: true,
            free: PlanPolicy {
                models: free_models.iter().map(|s| s.to_string()).collect(),
                monthly_tokens: free_cap,
                requests_per_window: 0,
            },
            pro: PlanPolicy {
                models: pro_models.iter().map(|s| s.to_string()).collect(),
                monthly_tokens: pro_cap,
                requests_per_window: 0,
            },
            request_window_seconds: 60,
        }
    }

    #[test]
    fn plan_from_claim_defaults_free() {
        assert_eq!(Plan::from_claim("pro"), Plan::Pro);
        assert_eq!(Plan::from_claim("PRO"), Plan::Pro);
        assert_eq!(Plan::from_claim("free"), Plan::Free);
        assert_eq!(Plan::from_claim("enterprise"), Plan::Free);
        assert_eq!(Plan::from_claim(""), Plan::Free);
    }

    #[test]
    fn empty_allowlist_allows_all_models() {
        let e = ent(&[], 0, &[], 0);
        assert_eq!(e.check(Plan::Free, "anything", 0), Ok(()));
        assert_eq!(e.check(Plan::Pro, "grok-4-heavy", 0), Ok(()));
    }

    #[test]
    fn free_allowlist_blocks_unlisted_model() {
        let e = ent(&["grok-3-mini"], 0, &[], 0);
        assert_eq!(e.check(Plan::Free, "grok-3-mini", 0), Ok(()));
        assert_eq!(
            e.check(Plan::Free, "grok-4-heavy", 0),
            Err(Denial::ModelNotAllowed)
        );
        // Pro has an empty allowlist, so it may call the same model.
        assert_eq!(e.check(Plan::Pro, "grok-4-heavy", 0), Ok(()));
    }

    #[test]
    fn budget_cap_blocks_at_or_over() {
        let e = ent(&[], 1000, &[], 0);
        assert_eq!(e.check(Plan::Free, "m", 999), Ok(()));
        assert_eq!(e.check(Plan::Free, "m", 1000), Err(Denial::BudgetExhausted));
        assert_eq!(e.check(Plan::Free, "m", 5000), Err(Denial::BudgetExhausted));
    }

    #[test]
    fn zero_cap_is_unlimited() {
        let e = ent(&[], 0, &[], 0);
        assert_eq!(e.check(Plan::Free, "m", 10_000_000), Ok(()));
        assert!(!e.has_budget_cap(Plan::Free));
        assert_eq!(e.monthly_cap(Plan::Free), 0);
    }

    #[test]
    fn model_denial_takes_precedence_over_budget() {
        // Both would fail; model check runs first.
        let e = ent(&["only-this"], 1, &[], 0);
        assert_eq!(
            e.check(Plan::Free, "other", 9999),
            Err(Denial::ModelNotAllowed)
        );
    }

    #[test]
    fn pro_has_separate_cap() {
        let e = ent(&[], 100, &[], 1000);
        assert_eq!(e.check(Plan::Pro, "m", 500), Ok(()));
        assert_eq!(e.check(Plan::Pro, "m", 1000), Err(Denial::BudgetExhausted));
        assert!(e.has_budget_cap(Plan::Pro));
    }
}
