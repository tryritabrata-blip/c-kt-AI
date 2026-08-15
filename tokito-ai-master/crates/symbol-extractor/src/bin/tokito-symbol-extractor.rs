//! `tokito-symbol-extractor` — evidence bundle in, `tokito.symbol-spec.v1` out.
//!
//! ```text
//! tokito-symbol-extractor extract --evidence <bundle.json> --out <spec.json>
//! ```
//!
//! The flag shape is fixed by the slice's demo runner
//! (`tokito-dsvire/scripts/demo_run.py`), which invokes this binary as the
//! `extract` stage.
//!
//! Exit codes are distinct because the runner and CI need to tell a *product*
//! outcome from a *plumbing* one:
//!
//! | code | meaning |
//! |---|---|
//! | 0 | a spec was written |
//! | 2 | bad invocation |
//! | 3 | extraction abstained (a normal outcome to record and move on from) |
//! | 4 | evidence rejected, readings conflicted, or the spec failed validation |
//! | 5 | configuration or transport failure — nothing was read |

use std::path::PathBuf;
use std::process::ExitCode;

use tokito_ai_symbol_extractor::{
    AnthropicClient, AnthropicConfig, ExtractError, Extractor, FileCropStore, SpecOverrides,
    DEFAULT_MAX_TOKENS, DEFAULT_MODEL,
};
use tokito_catalog::pipeline::evidence::EvidenceBundle;
use tokito_catalog::PipelineError;

const USAGE: &str = "\
usage: tokito-symbol-extractor extract --evidence <bundle.json> --out <spec.json>
                                       [--crop-root <dir>] [--model <id>]
                                       [--datasheet-url <url>] [--footprint <name>]
                                       [--max-tokens <n>] [--base-url <url>]

environment:
  ANTHROPIC_API_KEY            required (or TOKITO_AI_EXTRACTOR_API_KEY)
  TOKITO_DSVIRE_CROP_ROOT      default crop root when --crop-root is absent
  TOKITO_AI_EXTRACTOR_MODEL    default model when --model is absent
  ANTHROPIC_BASE_URL           override the API base URL";

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match Args::parse(&args) {
        Ok(args) => run(args).await,
        Err(message) => {
            eprintln!("{message}\n\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

async fn run(args: Args) -> ExitCode {
    let bundle_text = match std::fs::read_to_string(&args.evidence) {
        Ok(text) => text,
        Err(e) => {
            eprintln!(
                "cannot read evidence bundle {}: {e}",
                args.evidence.display()
            );
            return ExitCode::from(5);
        }
    };
    let bundle: EvidenceBundle = match serde_json::from_str(&bundle_text) {
        Ok(bundle) => bundle,
        Err(e) => {
            eprintln!(
                "{} is not a valid dsvire.symbol-evidence.v2 bundle: {e}",
                args.evidence.display()
            );
            return ExitCode::from(4);
        }
    };

    let api_key = match std::env::var("ANTHROPIC_API_KEY")
        .or_else(|_| std::env::var("TOKITO_AI_EXTRACTOR_API_KEY"))
    {
        Ok(key) if !key.trim().is_empty() => key,
        _ => {
            eprintln!(
                "ANTHROPIC_API_KEY is not set — the extractor reads datasheet crops \
                 with a vision model and cannot run offline."
            );
            return ExitCode::from(5);
        }
    };

    let mut config = AnthropicConfig::new(api_key);
    config.model = args
        .model
        .clone()
        .or_else(|| std::env::var("TOKITO_AI_EXTRACTOR_MODEL").ok())
        .unwrap_or_else(|| DEFAULT_MODEL.to_string());
    config.max_tokens = args.max_tokens.unwrap_or(DEFAULT_MAX_TOKENS);
    if let Some(base) = args
        .base_url
        .clone()
        .or_else(|| std::env::var("ANTHROPIC_BASE_URL").ok())
    {
        config.base_url = base;
    }

    let crop_root = match args.crop_root.clone().or_else(|| {
        std::env::var("TOKITO_DSVIRE_CROP_ROOT")
            .ok()
            .map(PathBuf::from)
    }) {
        Some(root) => root,
        None => {
            eprintln!(
                "no crop root: pass --crop-root or set TOKITO_DSVIRE_CROP_ROOT to the \
                 directory holding the evidence crops (tokito-dsvire/fixtures/crops)."
            );
            return ExitCode::from(5);
        }
    };

    let client = match AnthropicClient::new(config) {
        Ok(client) => client,
        Err(e) => {
            eprintln!("cannot build the Anthropic client: {e}");
            return ExitCode::from(5);
        }
    };

    eprintln!(
        "extracting {} ({}) with {} from crops in {}",
        bundle.datasheet.mpn,
        bundle.datasheet.package,
        client.model(),
        crop_root.display()
    );

    let extractor = Extractor::new(client, FileCropStore::new(crop_root));
    let overrides = SpecOverrides {
        datasheet_url: args.datasheet_url.clone(),
        footprint: args.footprint.clone(),
    };

    let spec = match extractor.extract(&bundle, &overrides).await {
        Ok(spec) => spec,
        Err(e) => return report(e),
    };

    let mut json = match serde_json::to_string_pretty(&spec) {
        Ok(json) => json,
        Err(e) => {
            eprintln!("cannot serialize the spec: {e}");
            return ExitCode::from(5);
        }
    };
    json.push('\n');

    if let Some(parent) = args.out.parent() {
        if !parent.as_os_str().is_empty() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                eprintln!("cannot create {}: {e}", parent.display());
                return ExitCode::from(5);
            }
        }
    }
    if let Err(e) = std::fs::write(&args.out, json.as_bytes()) {
        eprintln!("cannot write {}: {e}", args.out.display());
        return ExitCode::from(5);
    }

    eprintln!(
        "wrote {} ({} pins, reference prefix {})",
        args.out.display(),
        spec.pins.len(),
        spec.reference_prefix
    );
    ExitCode::SUCCESS
}

/// Turn a failure into an operator-readable report plus a meaningful exit code.
fn report(error: ExtractError) -> ExitCode {
    match error {
        ExtractError::Pipeline(PipelineError::ExtractionAbstained { reasons }) => {
            eprintln!("extraction abstained — no spec written:");
            for reason in reasons {
                eprintln!("  - {reason}");
            }
            ExitCode::from(3)
        }
        ExtractError::Pipeline(PipelineError::Reconciliation { conflicts }) => {
            eprintln!(
                "the pinout drawing and the pin table disagree on {} field(s) — no spec written:",
                conflicts.len()
            );
            for conflict in conflicts {
                eprintln!(
                    "  - {}: pinout={:?} table={:?} ({})",
                    conflict.field, conflict.pinout_value, conflict.table_value, conflict.detail
                );
            }
            ExitCode::from(4)
        }
        ExtractError::Pipeline(e) => {
            eprintln!("{e}");
            ExitCode::from(4)
        }
        ExtractError::Crop(e) => {
            eprintln!("{e}");
            ExitCode::from(5)
        }
        ExtractError::Api(e) => {
            eprintln!("{e}");
            ExitCode::from(5)
        }
        ExtractError::Reading { pass, source } => {
            eprintln!("the {pass} reading did not match the requested schema: {source}");
            ExitCode::from(4)
        }
    }
}

#[derive(Debug, Default)]
struct Args {
    evidence: PathBuf,
    out: PathBuf,
    crop_root: Option<PathBuf>,
    model: Option<String>,
    datasheet_url: Option<String>,
    footprint: Option<String>,
    max_tokens: Option<u32>,
    base_url: Option<String>,
}

impl Args {
    fn parse(argv: &[String]) -> Result<Self, String> {
        let mut it = argv.iter();
        match it.next().map(String::as_str) {
            Some("extract") => {}
            Some("--help" | "-h") | None => return Err("no subcommand given".into()),
            Some(other) => return Err(format!("unknown subcommand {other:?}")),
        }

        let mut args = Args::default();
        let mut evidence = None;
        let mut out = None;

        while let Some(flag) = it.next() {
            let mut value = || {
                it.next()
                    .cloned()
                    .ok_or_else(|| format!("{flag} requires a value"))
            };
            match flag.as_str() {
                "--evidence" => evidence = Some(PathBuf::from(value()?)),
                "--out" => out = Some(PathBuf::from(value()?)),
                "--crop-root" => args.crop_root = Some(PathBuf::from(value()?)),
                "--model" => args.model = Some(value()?),
                "--datasheet-url" => args.datasheet_url = Some(value()?),
                "--footprint" => args.footprint = Some(value()?),
                "--base-url" => args.base_url = Some(value()?),
                "--max-tokens" => {
                    let raw = value()?;
                    args.max_tokens = Some(
                        raw.parse()
                            .map_err(|_| format!("--max-tokens must be a number, got {raw:?}"))?,
                    );
                }
                other => return Err(format!("unknown flag {other:?}")),
            }
        }

        args.evidence = evidence.ok_or("--evidence is required")?;
        args.out = out.ok_or("--out is required")?;
        Ok(args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_the_demo_runner_invocation() {
        let args = Args::parse(&argv(&[
            "extract",
            "--evidence",
            "fixtures/evidence/tps5430ddar.json",
            "--out",
            "artifacts/tps5430ddar/spec.json",
        ]))
        .expect("runner invocation");
        assert_eq!(
            args.evidence,
            PathBuf::from("fixtures/evidence/tps5430ddar.json")
        );
        assert_eq!(args.out, PathBuf::from("artifacts/tps5430ddar/spec.json"));
        assert!(args.crop_root.is_none());
    }

    #[test]
    fn rejects_missing_required_flags_and_unknown_flags() {
        assert!(Args::parse(&argv(&["extract", "--out", "x.json"])).is_err());
        assert!(Args::parse(&argv(&["extract", "--evidence", "b.json"])).is_err());
        assert!(Args::parse(&argv(&[
            "extract",
            "--evidence",
            "b.json",
            "--out",
            "s.json",
            "--nope"
        ]))
        .is_err());
        assert!(Args::parse(&argv(&["compile"])).is_err());
        assert!(Args::parse(&[]).is_err());
    }

    #[test]
    fn max_tokens_must_be_numeric() {
        let err = Args::parse(&argv(&[
            "extract",
            "--evidence",
            "b.json",
            "--out",
            "s.json",
            "--max-tokens",
            "lots",
        ]))
        .expect_err("non-numeric");
        assert!(err.contains("--max-tokens"));
    }

    #[test]
    fn abstention_and_conflict_map_to_distinct_exit_codes() {
        let abstained = report(ExtractError::Pipeline(PipelineError::ExtractionAbstained {
            reasons: vec!["unreadable".into()],
        }));
        let rejected = report(ExtractError::Pipeline(PipelineError::EvidenceRejected {
            reason: "no verified pinout".into(),
        }));
        assert_eq!(format!("{abstained:?}"), format!("{:?}", ExitCode::from(3)));
        assert_eq!(format!("{rejected:?}"), format!("{:?}", ExitCode::from(4)));
    }
}
