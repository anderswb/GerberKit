//! Opt-in `pcb-cli update [--check] [--yes]` subcommand.
//!
//! All other `pcb-cli` subcommands (`check`, `diff`, `export`) remain 100% offline.

use std::io::{self, BufRead, Write};

use pcb_update::{
    ApplyOutcome, InstallKind, ReleaseVersion, TargetOs, UpdateError, apply_downloaded_update,
    cleanup_old_executables, cleanup_staging_dir, detect_cli_install_kind, download_and_verify,
    fetch_latest_release, is_dir_writable, staging_dir_for_version,
};

use crate::cli::UpdateArgs;
use crate::{CliError, EXIT_ERROR, EXIT_PASS};

/// Execute `pcb-cli update [--check] [--yes]`.
pub fn run_update(args: &UpdateArgs) -> Result<u8, CliError> {
    cleanup_old_executables();

    let current_str = env!("CARGO_PKG_VERSION");
    let current = ReleaseVersion::parse(current_str)?;

    let latest = fetch_latest_release(current_str)?;

    if args.check {
        println!("Current version: v{current}");
        match latest {
            Some(info) if info.version > current => {
                println!("Latest version:  {}", info.tag_name);
                println!("Release URL:     {}", info.html_url);
            }
            Some(info) => {
                println!("Latest version:  {} (up to date)", info.tag_name);
            }
            None => {
                println!("Latest version:  none published");
            }
        }
        return Ok(EXIT_PASS);
    }

    let Some(release) = latest.filter(|r| r.version > current) else {
        println!("pcb-cli v{current} is already up to date.");
        return Ok(EXIT_PASS);
    };

    let install_kind = detect_cli_install_kind();
    if install_kind == InstallKind::DevBuild {
        eprintln!(
            "Newer version {} is available, but development builds inside target/ are not overwritten.",
            release.tag_name
        );
        eprintln!("Download manually from: {}", release.html_url);
        return Ok(EXIT_ERROR);
    }

    let Some(asset_name) = install_kind.asset_filename(release.version, TargetOs::current()) else {
        eprintln!("No standalone CLI package is available for this platform.");
        eprintln!("Download manually from: {}", release.html_url);
        return Ok(EXIT_ERROR);
    };

    let exe_path = std::env::current_exe()?;
    if let Some(install_dir) = exe_path.parent()
        && !is_dir_writable(install_dir)
    {
        eprintln!(
            "Cannot update pcb-cli: install directory '{}' is not writable.",
            install_dir.display()
        );
        eprintln!("Download manually from: {}", release.html_url);
        return Ok(EXIT_ERROR);
    }

    if !args.yes {
        eprint!(
            "Update pcb-cli from v{current} to {}? [y/N] ",
            release.tag_name
        );
        let _ = io::stderr().flush();
        let mut line = String::new();
        let stdin = io::stdin();
        if stdin.lock().read_line(&mut line).is_err() {
            println!("Update cancelled.");
            return Ok(EXIT_PASS);
        }
        let ans = line.trim().to_ascii_lowercase();
        if ans != "y" && ans != "yes" {
            println!("Update cancelled.");
            return Ok(EXIT_PASS);
        }
    }

    let staging_dir = staging_dir_for_version(release.version);
    let user_agent = format!("GerberKit/{current_str}");
    let cancel = std::sync::atomic::AtomicBool::new(false);

    eprintln!("Downloading {asset_name}...");
    let mut last_pct: Option<u8> = None;
    let downloaded_path = download_and_verify(
        &release,
        &asset_name,
        &staging_dir,
        &user_agent,
        &cancel,
        |prog| {
            if let Some(pct) = prog.percent()
                && last_pct.is_none_or(|prev| pct >= prev.saturating_add(10) || pct == 100)
            {
                last_pct = Some(pct);
                eprint!("\rDownloading {asset_name}... {pct}%");
                let _ = io::stderr().flush();
            }
        },
        || {},
    )?;
    if last_pct.is_some() {
        eprintln!();
    }
    eprintln!("Verified SHA-256 checksum.");

    match apply_downloaded_update(
        install_kind,
        &downloaded_path,
        &staging_dir,
        &exe_path,
        &release.html_url,
        false,
    ) {
        Ok(ApplyOutcome::UpdatedInPlace) => {
            cleanup_staging_dir(&staging_dir);
            println!("Updated pcb-cli to {}.", release.tag_name);
            Ok(EXIT_PASS)
        }
        Ok(ApplyOutcome::OpenBrowserFallback { url, reason }) => {
            cleanup_staging_dir(&staging_dir);
            eprintln!("{reason}");
            eprintln!("Download manually from: {url}");
            Ok(EXIT_ERROR)
        }
        Ok(ApplyOutcome::Restarting | ApplyOutcome::OpenedInstaller(_)) => {
            println!("Updated pcb-cli to {}.", release.tag_name);
            Ok(EXIT_PASS)
        }
        Err(UpdateError::NotWritable(dir)) => {
            cleanup_staging_dir(&staging_dir);
            eprintln!(
                "Cannot update pcb-cli: install directory '{}' is not writable.",
                dir.display()
            );
            eprintln!("Download manually from: {}", release.html_url);
            Ok(EXIT_ERROR)
        }
        Err(err) => {
            cleanup_staging_dir(&staging_dir);
            Err(CliError::Update(err))
        }
    }
}
