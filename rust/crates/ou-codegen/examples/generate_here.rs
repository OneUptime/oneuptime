//! Throwaway: the generator without the whole server (never committed).
use ou_codegen::generate::{run_generate, GenerateArgs, GenerateTarget};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    for target in [GenerateTarget::SchemaValidate, GenerateTarget::All] {
        let said = run_generate(&GenerateArgs {
            target,
            input: None,
            out: None,
            check: false,
            repo_root: None,
        })?;
        println!("{said}");
    }
    Ok(())
}
