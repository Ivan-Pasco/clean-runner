#![allow(clippy::uninlined_format_args)]

use clean_runner::runner;

use std::env;
use std::process;

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        eprintln!("Usage: {} <file.wasm> [args...]", args[0]);
        eprintln!();
        eprintln!("Runs a compiled Clean Language WebAssembly module.");
        eprintln!("The module's start/main function is called automatically.");
        eprintln!("The words after the file are the program's command words (env.args).");
        process::exit(1);
    }

    if args[1] == "--version" || args[1] == "-V" {
        println!("clean-runner {}", env!("CARGO_PKG_VERSION"));
        process::exit(0);
    }

    let wasm_path = &args[1];
    let words = args[2..].to_vec();

    let result = runner::run(wasm_path, words);
    // A program's last `print(value) +` has no newline; write it out before
    // the process exits.
    let _ = std::io::Write::flush(&mut std::io::stdout());
    match result {
        Ok(code) => process::exit(code),
        Err(e) => {
            eprintln!("Error: {}", e);
            process::exit(1);
        }
    }
}
