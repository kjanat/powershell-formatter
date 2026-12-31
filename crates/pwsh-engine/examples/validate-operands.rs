//! Validate the shape and provenance of a new recording before publishing.
#[path = "../tests/support/operand_grid.rs"]
mod operand_grid;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args_os()
        .nth(1)
        .ok_or("missing staged recording")?;
    operand_grid::visit(&std::fs::read_to_string(path)?, |_, _| {});
    Ok(())
}
