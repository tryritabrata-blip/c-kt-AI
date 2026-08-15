use std::{env, path::Path, process::ExitCode};

fn usage() -> &'static str {
    "usage:\n  tokito-ai-backup create <data-dir> <archive.tar.gz>\n  tokito-ai-backup verify <archive.tar.gz>\n  tokito-ai-backup restore <archive.tar.gz> <new-data-dir>"
}

fn run() -> Result<(), tokito_ai_backup::Error> {
    let arguments = env::args().skip(1).collect::<Vec<_>>();
    let manifest = match arguments.as_slice() {
        [command, data, archive] if command == "create" => {
            tokito_ai_backup::create(Path::new(data), Path::new(archive))?
        }
        [command, archive] if command == "verify" => tokito_ai_backup::verify(Path::new(archive))?,
        [command, archive, destination] if command == "restore" => {
            tokito_ai_backup::restore(Path::new(archive), Path::new(destination))?
        }
        _ => return Err(tokito_ai_backup::Error::Invalid(usage().into())),
    };
    println!(
        "verified {} files in {} backup created at {}",
        manifest.files.len(),
        manifest.format,
        manifest.created_unix_seconds
    );
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
