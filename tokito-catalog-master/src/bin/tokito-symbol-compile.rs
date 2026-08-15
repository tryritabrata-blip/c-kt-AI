//! `tokito-symbol-compile` — compile a `SymbolSpec` JSON into a `.tokito_sym`.
//!
//! A thin shell around [`tokito_catalog::compiler::compile`]. It exists because
//! the pipeline's `compile` stage is driven as a subprocess: `tokito-dsvire`'s
//! `scripts/demo_run.py` invokes
//!
//! ```text
//! tokito-symbol-compile --spec <spec.json> --out <symbol.tokito_sym>
//! ```
//!
//! and overrides the program name with `TOKITO_COMPILE_CMD`. Without this target
//! that stage cannot run at all.
//!
//! **This is not a second implementation.** All layout, determinism and
//! validation stay in the library; the binary only parses arguments, reads a
//! file, and writes bytes. `tokito-ai`'s ingestion service calls the library
//! in-process (HACKATHON_SLICE §3.2) and must keep doing so — a service should
//! not shell out to a CLI to reach code it already links.
//!
//! Exit status is 0 on success and 1 on any failure, with the reason on stderr,
//! so the calling stage can distinguish "compiled" from "refused".

use std::path::PathBuf;
use std::process::ExitCode;

use tokito_catalog::compiler::{compile, COMPILER_VERSION, LAYOUT_POLICY_VERSION};
use tokito_catalog::pipeline::spec::SymbolSpec;
use tokito_catalog::symbol_format::symbol_to_library_text;

const USAGE: &str = "\
usage: tokito-symbol-compile --spec <path> --out <path>

Compile a tokito.symbol-spec.v1 JSON document into a canonical .tokito_sym.

options:
  --spec <path>   SymbolSpec JSON to compile (required)
  --out <path>    file to write the compiled symbol to (required)
  --version       print compiler and layout-policy versions
  -h, --help      print this message
";

fn main() -> ExitCode {
    match run(std::env::args().skip(1).collect()) {
        Ok(Outcome::Wrote(path)) => {
            println!("{}", path.display());
            ExitCode::SUCCESS
        }
        Ok(Outcome::Printed) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("tokito-symbol-compile: {error}");
            ExitCode::FAILURE
        }
    }
}

#[derive(Debug)]
enum Outcome {
    Wrote(PathBuf),
    Printed,
}

fn run(args: Vec<String>) -> Result<Outcome, String> {
    let parsed = match parse_args(&args)? {
        Args::Help => {
            print!("{USAGE}");
            return Ok(Outcome::Printed);
        }
        Args::Version => {
            println!("{COMPILER_VERSION} {LAYOUT_POLICY_VERSION}");
            return Ok(Outcome::Printed);
        }
        Args::Compile { spec, out } => (spec, out),
    };
    let (spec_path, out_path) = parsed;

    let json = std::fs::read_to_string(&spec_path)
        .map_err(|e| format!("cannot read spec {}: {e}", spec_path.display()))?;

    // Parse and compile are reported separately: a parse failure is a malformed
    // document, a compile failure is a spec the compiler refuses (abstention,
    // multi-unit, invalid field). The caller acts on those differently.
    let spec: SymbolSpec = serde_json::from_str(&json).map_err(|e| {
        format!(
            "{} is not a valid tokito.symbol-spec.v1: {e}",
            spec_path.display()
        )
    })?;

    let symbol = compile(&spec).map_err(|e| format!("compile refused: {e}"))?;
    let text = symbol_to_library_text(&symbol);

    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
    }

    // Write bytes, not a platform-newline-translated string: the output is
    // compared byte-for-byte by the determinism gate and hashed for the
    // revision id, so a CRLF translation here would change the content hash.
    std::fs::write(&out_path, text.as_bytes())
        .map_err(|e| format!("cannot write {}: {e}", out_path.display()))?;

    Ok(Outcome::Wrote(out_path))
}

#[derive(Debug, PartialEq, Eq)]
enum Args {
    Compile { spec: PathBuf, out: PathBuf },
    Help,
    Version,
}

fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut spec: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut index = 0;

    while index < args.len() {
        let arg = args[index].as_str();
        match arg {
            "-h" | "--help" => return Ok(Args::Help),
            "--version" => return Ok(Args::Version),
            "--spec" | "--out" => {
                let value = args
                    .get(index + 1)
                    .filter(|v| !v.starts_with('-'))
                    .ok_or_else(|| format!("{arg} needs a path\n\n{USAGE}"))?;
                let slot = if arg == "--spec" { &mut spec } else { &mut out };
                if slot.is_some() {
                    return Err(format!("{arg} given more than once\n\n{USAGE}"));
                }
                *slot = Some(PathBuf::from(value));
                index += 2;
            }
            // Rejecting unknown flags rather than ignoring them keeps a typo in
            // the demo runner's command from silently compiling the wrong thing.
            other => return Err(format!("unexpected argument {other:?}\n\n{USAGE}")),
        }
    }

    match (spec, out) {
        (Some(spec), Some(out)) => Ok(Args::Compile { spec, out }),
        (None, _) => Err(format!("--spec is required\n\n{USAGE}")),
        (_, None) => Err(format!("--out is required\n\n{USAGE}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_the_demo_runner_invocation() {
        // Exactly the shape scripts/demo_run.py builds.
        let parsed = parse_args(&args(&[
            "--spec",
            "artifacts/tps5430ddar/spec.json",
            "--out",
            "artifacts/tps5430ddar/symbol.tokito_sym",
        ]))
        .expect("parses");
        assert_eq!(
            parsed,
            Args::Compile {
                spec: PathBuf::from("artifacts/tps5430ddar/spec.json"),
                out: PathBuf::from("artifacts/tps5430ddar/symbol.tokito_sym"),
            }
        );
    }

    #[test]
    fn flag_order_does_not_matter() {
        let a = parse_args(&args(&["--spec", "s", "--out", "o"])).unwrap();
        let b = parse_args(&args(&["--out", "o", "--spec", "s"])).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn help_and_version_short_circuit() {
        assert_eq!(parse_args(&args(&["--help"])).unwrap(), Args::Help);
        assert_eq!(parse_args(&args(&["-h"])).unwrap(), Args::Help);
        assert_eq!(parse_args(&args(&["--version"])).unwrap(), Args::Version);
        // They win even alongside a full compile invocation.
        assert_eq!(
            parse_args(&args(&["--spec", "s", "--help", "--out", "o"])).unwrap(),
            Args::Help
        );
    }

    #[test]
    fn both_paths_are_required() {
        assert!(parse_args(&args(&[])).is_err());
        assert!(parse_args(&args(&["--spec", "s"])).is_err());
        assert!(parse_args(&args(&["--out", "o"])).is_err());
    }

    #[test]
    fn malformed_flags_are_rejected_not_ignored() {
        // A missing value must not swallow the next flag.
        assert!(parse_args(&args(&["--spec", "--out", "o"])).is_err());
        assert!(parse_args(&args(&["--spec"])).is_err());
        // Unknown flags and stray positionals are errors, so a typo in the
        // calling stage fails loudly instead of compiling something unintended.
        assert!(parse_args(&args(&["--specc", "s", "--out", "o"])).is_err());
        assert!(parse_args(&args(&["spec.json", "--out", "o"])).is_err());
        // Repeats are ambiguous rather than last-wins.
        assert!(parse_args(&args(&["--spec", "a", "--spec", "b", "--out", "o"])).is_err());
    }

    /// End-to-end: the CLI must reproduce the golden byte for byte. If it
    /// diverged, the demo's `symbol.tokito_sym` would differ from what the
    /// determinism gate blesses, and the revision hash with it.
    #[test]
    fn cli_output_matches_the_golden_fixture() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/compiler/fixtures");
        let spec = fixtures.join("layout_policy_v1.spec.json");
        let golden = fixtures.join("layout_policy_v1.tokito_sym");
        if !golden.exists() {
            return; // golden not generated in this checkout
        }

        let out = std::env::temp_dir().join(format!(
            "tokito-symbol-compile-{}.tokito_sym",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&out);

        let outcome = run(args(&[
            "--spec",
            spec.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ]))
        .expect("CLI should compile the fixture");
        assert!(matches!(outcome, Outcome::Wrote(_)));

        let produced = std::fs::read(&out).expect("output written");
        let expected = std::fs::read(&golden).expect("golden readable");
        let _ = std::fs::remove_file(&out);

        assert_eq!(
            produced, expected,
            "CLI output differs from the compiler's golden fixture"
        );
    }

    #[test]
    fn a_refused_spec_is_an_error_not_an_empty_file() {
        let dir = std::env::temp_dir().join(format!("tokito-cli-refuse-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let spec_path = dir.join("bad.json");
        std::fs::write(&spec_path, "{ not json").unwrap();
        let out = dir.join("symbol.tokito_sym");

        let error = run(args(&[
            "--spec",
            spec_path.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ]))
        .expect_err("malformed spec must fail");
        assert!(error.contains("not a valid"), "got {error}");
        assert!(
            !out.exists(),
            "no output file may be left behind on failure - demo_run.py treats \
             a present file as success"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_spec_file_is_reported_clearly() {
        let error = run(args(&["--spec", "does/not/exist.json", "--out", "x"]))
            .expect_err("missing spec must fail");
        assert!(error.contains("cannot read spec"), "got {error}");
    }
}
