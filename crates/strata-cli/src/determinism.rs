pub fn run(args: &[&str]) -> Result<(), String> {
    if args.is_empty() {
        return Err(
            "usage: strata determinism run --seeds N [--start-seed S] [--ticks T] [--backend NAME] [--out FILE] [--json] | compare --left FILE --right FILE [--json]".into(),
        );
    }
    Err(format!(
        "determinism subcommand '{}' not implemented yet",
        args[0]
    ))
}
