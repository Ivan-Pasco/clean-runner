//! Every import a compiled program needs must be provided by the runner.
//! `layer2.wasm` is compiled from `layer2.cln`, which calls a function from
//! every Layer 2 category (console and input, math, string, list, JSON,
//! file, HTTP, crypto, JWT, env, time, database, async tasks); the other
//! programs cover classes, collections and input. When the compiler starts
//! importing a new host function, recompile the programs: this test then
//! names each import the runner's host-bridge does not provide.

use clean_runner::runner::missing_imports;
use std::fs;
use std::path::PathBuf;

fn programs_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("programs")
}

#[test]
fn runner_provides_every_import_of_the_sample_programs() {
    let mut checked = 0;
    let mut missing = Vec::new();
    for entry in fs::read_dir(programs_dir()).expect("tests/programs exists") {
        let path = entry.expect("directory entry").path();
        if path.extension().and_then(|e| e.to_str()) != Some("wasm") {
            continue;
        }
        let bytes = fs::read(&path).expect("program is readable");
        for import in missing_imports(&bytes).expect("program is a valid module") {
            missing.push(format!("{}: {}", path.display(), import));
        }
        checked += 1;
    }
    assert!(
        checked >= 6,
        "expected the sample programs, found {checked}"
    );
    assert!(
        missing.is_empty(),
        "imports the runner does not provide:\n{}",
        missing.join("\n")
    );
}

#[test]
fn layer2_sample_imports_every_category() {
    let bytes = fs::read(programs_dir().join("layer2.wasm")).expect("layer2.wasm exists");
    let engine = wasmtime::Engine::default();
    let module = wasmtime::Module::new(&engine, &bytes).expect("valid module");
    let names: Vec<String> = module
        .imports()
        .filter(|i| i.module() == "env")
        .map(|i| i.name().to_string())
        .collect();
    for expected in [
        "printl",
        "input_integer",
        "math_sin",
        "string_replace",
        "_json_decode_v2",
        "file_write",
        "http_get",
        // Updated: convergence decision STD-28 (`http.postJson` was removed;
        // `http.post(url, body, headers)` imports `http_post_with_headers`).
        "http_post_with_headers",
        "_crypto_hash_sha256",
        // Updated: `jwt.sign` is no longer a built-in (removed in compiler
        // 0.30.296, FUNC001 names `auth.jwt.issue`), and frame.auth declares
        // `_jwt_sign` for the server host only, so a CLI program cannot
        // import it; layer2.cln signs with `crypto.hmac` instead.
        "_crypto_hmac",
        "_env_get",
        "_time_now",
        "_db_query",
        "_async_fire_slot",
        "_async_await_slot",
        "_async_task_failed",
    ] {
        assert!(
            names.iter().any(|n| n == expected),
            "layer2.wasm no longer imports {expected}; extend layer2.cln so it does"
        );
    }
}
