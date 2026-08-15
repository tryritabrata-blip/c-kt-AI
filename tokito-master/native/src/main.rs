//! Tokito native desktop shell (eframe + egui).

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod app;
mod base_symbols;
mod bootstrap;
mod canvas;
mod component_value;
mod editor;
mod mcad_viewer;
mod paths;
mod symbol_catalog;
mod symbol_format;
mod symbol_library;
mod symbols_draw;
mod theme;
mod ui;
mod util;

fn main() -> anyhow::Result<()> {
    if let Err(err) = run() {
        report_startup_error(&err);
        return Err(err);
    }
    Ok(())
}

fn run() -> anyhow::Result<()> {
    install_panic_hook();

    // Minimal CLI surface — keeps the binary `clap`-free. Anything beyond
    // `--version` / `--help` is reserved for future packaging work and
    // currently treated as unknown.
    if let Some(arg) = std::env::args().nth(1) {
        match arg.as_str() {
            "-V" | "--version" => {
                println!("tokito {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            "-h" | "--help" => {
                println!(
                    "Tokito — AI-assisted desktop schematic studio.\n\n\
                     Usage:\n  \
                       tokito              Launch the studio (default)\n  \
                       tokito --version    Print version and exit\n  \
                       tokito --help       Print this help and exit\n"
                );
                return Ok(());
            }
            other if other.starts_with('-') => {
                eprintln!("tokito: unknown flag '{other}' — try --help");
                std::process::exit(2);
            }
            // Non-flag positional args fall through to launching the studio
            // (no documented positional meaning today).
            _ => {}
        }
    }

    let app_icon = eframe::icon_data::from_png_bytes(include_bytes!(
        "../../assets/icons/hicolor/256x256/apps/tokito.png"
    ))
    .map_err(|e| anyhow::anyhow!("load Tokito window icon: {e}"))?;

    let app = app::App::try_new()?;
    let native_options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Tokito")
            .with_icon(app_icon)
            .with_inner_size([1400.0, 900.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Tokito",
        native_options,
        Box::new(|cc| {
            theme::apply(&cc.egui_ctx);
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| anyhow::anyhow!("eframe: {e}"))
}

/// Append panic location + payload to `%LOCALAPPDATA%/tokito/crash.log` so
/// release builds (windows_subsystem = "windows") leave a breadcrumb when
/// the process vanishes without a console.
fn install_panic_hook() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let log_path = tokito::paths::app_data_root().join("crash.log");
        if let Some(parent) = log_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
        {
            use std::io::Write;
            let _ = writeln!(file, "=== panic ===");
            let _ = writeln!(file, "{info}");
            let _ = writeln!(file, "{:?}", std::backtrace::Backtrace::force_capture());
            let _ = writeln!(file);
        }
        default(info);
    }));
}

fn report_startup_error(err: &anyhow::Error) {
    let message = format!(
        "Tokito could not start.\n\n{err:#}\n\nIf this keeps happening, send the error text to the Tokito team."
    );

    #[cfg(target_os = "windows")]
    {
        let _ = rfd::MessageDialog::new()
            .set_title("Tokito startup failed")
            .set_description(&message)
            .set_level(rfd::MessageLevel::Error)
            .set_buttons(rfd::MessageButtons::Ok)
            .show();
    }

    #[cfg(not(target_os = "windows"))]
    eprintln!("{message}");
}
