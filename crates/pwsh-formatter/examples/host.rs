//! Expose the native formatter to tests/hosts without passing through psfmt.
use std::io;

use pwsh_formatter::FormatOptions;
use pwsh_formatter::format;
use serde_json::json;

fn main() -> serde_json::Result<()> {
    let (source, options): (String, FormatOptions) = serde_json::from_reader(io::stdin().lock())?;
    let result = format(&source, &options);
    serde_json::to_writer(
        io::stdout().lock(),
        &json!({
            "version": env!("CARGO_PKG_VERSION"),
            "text": result.text,
            "formatted": result.formatted,
        }),
    )
}
