//! Generate static completions without linking Fujo into the formatter.
use fujo_complete::Shell;
use fujo_complete::generate_with_options;
use fujo_core::arg;
use fujo_core::command::Builtins;
use fujo_core::command::CommandSchema;
use fujo_core::command::ProgramSchema;
use fujo_core::flag;
use fujo_core::parse::ParseOptions;
use fujo_core::schema::PathChecks;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let schema = ProgramSchema::new("psfmt")
        .version(env!("CARGO_PKG_VERSION"))
        .builtins(Builtins {
            help: true,
            ..Builtins::none()
        })
        .default(
            CommandSchema::new("format")
                .flag(
                    flag::boolean("write")
                        .alias("w")
                        .describe("Rewrite files in place")
                        .into_schema(),
                )
                .flag(
                    flag::boolean("check")
                        .describe("Check formatting without writing")
                        .into_schema(),
                )
                .flag(
                    flag::path("config")
                        .path_checks(PathChecks::file())
                        .describe("Read JSON configuration")
                        .into_schema(),
                )
                .flag(
                    flag::enumeration("preset", ["default", "otbs", "allman", "stroustrup"])
                        .describe("Choose a formatting preset")
                        .into_schema(),
                )
                .flag(
                    flag::path("catalog")
                        .path_checks(PathChecks::file())
                        .describe("Read a JSON command catalog")
                        .into_schema(),
                )
                .flag(
                    flag::string("range")
                        .describe("Format startLine,startCol,endLine,endCol")
                        .into_schema(),
                )
                .flag(
                    flag::path("stdin-filepath")
                        .path_checks(PathChecks::file().allow_missing())
                        .describe("Set the file name for stdin diagnostics")
                        .into_schema(),
                )
                .flag(
                    flag::enumeration("completions", ["bash", "zsh", "fish", "powershell", "pwsh"])
                        .describe("Print shell completions")
                        .into_schema(),
                )
                .arg(
                    arg::path("files")
                        .path_checks(PathChecks::file())
                        .variadic()
                        .optional()
                        .into_schema(),
                ),
        );
    schema.validate().expect("invalid psfmt completion schema");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    for (name, shell) in [
        ("bash", Shell::Bash),
        ("zsh", Shell::Zsh),
        ("fish", Shell::Fish),
        ("ps1", Shell::PowerShell),
    ] {
        let script = generate_with_options(&schema, shell, ParseOptions { case_parity: false });
        std::fs::write(out.join(format!("psfmt.{name}")), script).unwrap();
    }
}
