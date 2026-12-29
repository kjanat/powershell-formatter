//! Validate a staged capture with the offline test reader, before publication.
#[path = "../tests/support/mod.rs"]
mod support;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args_os()
        .nth(1)
        .ok_or("missing staged recording")?;
    let candidate = serde_json::from_slice(&std::fs::read(path)?)?;
    support::validate(&candidate)?;
    Ok(())
}
