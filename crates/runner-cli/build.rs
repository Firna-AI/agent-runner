//! Record the target triple for the runner handshake.

use std::env;

fn main() -> Result<(), env::VarError> {
    let target = env::var("TARGET")?;
    println!("cargo::rustc-env=RUNNER_BUILD_TARGET={target}");
    println!("cargo::rerun-if-changed=build.rs");
    Ok(())
}
