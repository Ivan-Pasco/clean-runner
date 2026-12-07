//! Clean Language WASM execution for non-HTTP contexts (scripts, CLI tools,
//! compiler integration tests). It is NOT a web server.
//!
//! Host functions come from the shared `host-bridge` crate — the same
//! implementations clean-server links (console, JSON, async tasks, ...) — so
//! the runner never drifts from the bridge ABI in
//! `foundation/spec/platform/HOST_BRIDGE.md`. Server-only (Layer 3) functions
//! such as request context and routing are not provided; modules that import
//! them fail at instantiation with the missing name.
//!
//! The runner is a console host: `input*` read lines from stdin, and the
//! tasks `background` / `later` hand over run right after the entry point
//! returns (HOST_BRIDGE.md § Async).

use host_bridge::wasm_linker::{register_all_functions, WasmState};
use host_bridge::{run_async_tasks, DbConfig};
use std::fs;
use wasmtime::{Engine, Linker, Module, Store};

/// Entry points tried in order; the first one of type `() -> ()` runs.
const ENTRY_POINTS: [&str; 4] = ["start", "_start", "main", "_main"];

/// Load and execute a compiled Clean Language WebAssembly module.
pub fn run(wasm_path: &str) -> Result<(), Box<dyn std::error::Error>> {
    let wasm_bytes = fs::read(wasm_path)?;

    // Some bridge functions (database, crypto) bridge into async code through
    // the current tokio handle, so execution happens inside a runtime context.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let _guard = runtime.enter();

    let engine = Engine::default();
    let module = Module::new(&engine, &wasm_bytes)?;

    let linker = host_linker(&engine)?;

    let mut state = WasmState::new();
    state.stdin_input = true;
    configure_database(&runtime, &state)?;
    let mut store = Store::new(&engine, state);
    // A host function whose allocation fails traps (clean-server-old #40).
    host_bridge::install_alloc_trap_hook(&mut store);
    let instance = linker.instantiate(&mut store, &module)?;

    // The compiler exports __heap_ptr as the first free byte after its data
    // sections; host allocations must start there.
    if let Some(heap_ptr) = instance
        .get_global(&mut store, "__heap_ptr")
        .and_then(|g| g.get(&mut store).i32())
    {
        store.data_mut().memory.set_offset(heap_ptr as usize);
    }

    // The first entry point that takes and returns nothing: a module may
    // export `start` returning a value next to a `_start` wrapper.
    let entry = ENTRY_POINTS
        .iter()
        .find_map(|name| instance.get_typed_func::<(), ()>(&mut store, name).ok());

    match entry {
        Some(func) => {
            func.call(&mut store, ()).map_err(describe_trap)?;
            // Queued tasks run in order once the entry point has returned; a
            // failed task is reported and does not stop the others.
            for failure in run_async_tasks(&mut store, &instance) {
                eprintln!("Error: {}", failure);
            }
            Ok(())
        }
        None => {
            let available: Vec<String> = instance
                .exports(&mut store)
                .filter_map(|e| {
                    let name = e.name().to_string();
                    e.into_func().map(|_| name)
                })
                .collect();
            Err(format!(
                "No start/main function found. Available function exports: {:?}",
                available
            )
            .into())
        }
    }
}

/// The linker holding every host function the runner provides: all of
/// host-bridge's portable (Layer 2) functions.
pub fn host_linker(engine: &Engine) -> Result<Linker<WasmState>, Box<dyn std::error::Error>> {
    let mut linker: Linker<WasmState> = Linker::new(engine);
    register_all_functions(&mut linker)
        .map_err(|e| format!("Failed to register host bridge functions: {e}"))?;
    Ok(linker)
}

/// The imports of a compiled module that the runner does not provide, as
/// `module::name`. A module with any of them fails to instantiate.
pub fn missing_imports(wasm_bytes: &[u8]) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let engine = Engine::default();
    let module = Module::new(&engine, wasm_bytes)?;
    let linker = host_linker(&engine)?;
    let mut store = Store::new(&engine, WasmState::new());
    Ok(module
        .imports()
        .filter(|import| {
            linker
                .get(&mut store, import.module(), import.name())
                .is_none()
        })
        .map(|import| format!("{}::{}", import.module(), import.name()))
        .collect())
}

/// Connect the database bridge to `DATABASE_URL` when it is set, with the
/// pool settings clean-server uses, so `db.*` programs run as they do there.
fn configure_database(
    runtime: &tokio::runtime::Runtime,
    state: &WasmState,
) -> Result<(), Box<dyn std::error::Error>> {
    let Ok(database_url) = std::env::var("DATABASE_URL") else {
        return Ok(());
    };
    if database_url.is_empty() {
        return Ok(());
    }
    let config = DbConfig {
        database_url,
        max_connections: 10,
        min_connections: 2,
        connection_timeout: 10000,
        query_timeout: 30000,
    };
    runtime
        .block_on(async { state.db_bridge.write().await.configure(config).await })
        .map_err(|e| format!("DATABASE_URL: {e}"))?;
    Ok(())
}

/// The message of a trap with its cause first: a host function that halts
/// the program (such as `input` at end of input) puts the reason in the
/// root cause, under wasmtime's backtrace context.
fn describe_trap(error: wasmtime::Error) -> String {
    let cause = error.root_cause().to_string();
    let context = error.to_string();
    if cause == context {
        context
    } else {
        format!("{cause}\n{context}")
    }
}
