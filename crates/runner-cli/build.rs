//! Record the runner's target triple and enabled Cargo features.

use std::env;

fn main() -> Result<(), env::VarError> {
    let target = env::var("TARGET")?;
    let features = env::var("CARGO_CFG_FEATURE").unwrap_or_default();
    let mut features: Vec<_> = features.split_terminator(',').collect();
    features.sort_unstable();
    println!("cargo::rustc-env=RUNNER_BUILD_TARGET={target}");
    println!(
        "cargo::rustc-env=RUNNER_BUILD_FEATURES={}",
        features.join(",")
    );
    println!("cargo::rerun-if-changed=build.rs");
    Ok(())
}
