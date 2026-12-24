//! Writes the synthetic golden runs as importable files.
//!
//! `cargo run -p nc-analysis --example synthetic_runs -- <dir>`

#[path = "../tests/support/mod.rs"]
mod support;

use std::path::PathBuf;

fn main() -> std::io::Result<()> {
    let dir = PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| {
        eprintln!("usage: synthetic_runs <dir>");
        std::process::exit(2);
    }));
    for (name, scenario) in [
        ("baseline", support::baseline()),
        ("candidate", support::candidate()),
    ] {
        let target = dir.join(name);
        std::fs::create_dir_all(&target)?;
        let (manifest, k6, prometheus) = scenario.files();
        std::fs::write(target.join("manifest.json"), manifest)?;
        std::fs::write(target.join("k6.json"), k6)?;
        std::fs::write(target.join("prometheus.json"), prometheus)?;
        println!("{}", target.display());
    }
    Ok(())
}
