//! Bundles the assets embedded in the console binary into an `assets/`
//! directory next to it, using `topcoat-asset`'s bundler.
//!
//! This is the programmatic equivalent of `topcoat asset bundle`. It lives in
//! its own crate so the console itself does not link a download/TLS stack, and
//! its lockfile pins `ureq`/`rustls` to versions that build with ring rather
//! than pulling the large aws-lc-sys C toolchain.
//!
//! Usage: `nc-bundle-assets <path-to-netchronicle-console-binary> <output-dir>`

use std::path::PathBuf;
use std::process::ExitCode;

use topcoat_asset::{Bundler, BundlerConfig};

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let (Some(binary), Some(out_dir)) = (args.next(), args.next()) else {
        eprintln!("usage: nc-bundle-assets <binary> <out-dir>");
        return ExitCode::from(2);
    };
    let binary = PathBuf::from(binary);
    let out_dir = PathBuf::from(out_dir);

    let bytes = match std::fs::read(&binary) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("cannot read {}: {error}", binary.display());
            return ExitCode::from(1);
        }
    };

    // Local assets need no download cache; point it at a temp directory so the
    // helper works outside a Cargo build environment (no CARGO_TARGET_DIR).
    let config = BundlerConfig::new().cache_dir(std::env::temp_dir().join("netchronicle-asset-cache"));
    match Bundler::new(&config).bundle(&bytes, &out_dir) {
        Ok(()) => match topcoat_asset::Manifest::load(out_dir.join("manifest.toml")) {
            Ok(manifest) => {
                println!(
                    "bundled {} asset(s) from {} into {}",
                    manifest.assets.len(),
                    binary.display(),
                    out_dir.display()
                );
                for asset in &manifest.assets {
                    println!("  {} ({})", asset.file, asset.content_type);
                }
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("bundle written but manifest unreadable: {error}");
                ExitCode::from(1)
            }
        },
        Err(error) => {
            eprintln!("asset bundling failed: {error}");
            ExitCode::from(1)
        }
    }
}
