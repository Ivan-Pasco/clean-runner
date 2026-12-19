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
//!
//! It is the host of command-line programs (decision 06): it passes the words
//! after the program's name, runs the programs the module lists under
//! `commands:`, ends with the exit code `process.exit` asks for, and keeps
//! `file.*` inside the module's named folders, which start in the folder the
//! runner was started in.

use crate::command_line::{self, CommandLine, ExitRequest};
use host_bridge::wasm_linker::{register_all_functions, WasmState};
use host_bridge::{run_async_tasks, DbConfig, FolderTable};
use std::fs;
use std::sync::Arc;
use wasmtime::{Engine, Linker, Module, Store};

/// Entry points tried in order; the first one of type `() -> ()` runs.
const ENTRY_POINTS: [&str; 4] = ["start", "_start", "main", "_main"];

/// Load and execute a compiled Clean Language WebAssembly module with the
/// command words `args`. Returns the program's exit code: `0` when the entry
/// point returns, the code given to `process.exit` otherwise.
pub fn run(wasm_path: &str, args: Vec<String>) -> Result<i32, Box<dyn std::error::Error>> {
    let wasm_bytes = fs::read(wasm_path)?;
    let (folders_section, commands_section) = command_line::read_sections(&wasm_bytes);
    let folders = Arc::new(FolderTable::from_section(folders_section.as_deref()));
    let command_line = Arc::new(CommandLine {
        args,
        commands: command_line::parse_commands(commands_section.as_deref()),
        folders: folders.clone(),
    });

    // Some bridge functions (database, crypto) bridge into async code through
    // the current tokio handle, so execution happens inside a runtime context.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let _guard = runtime.enter();

    let engine = Engine::default();
    let module = Module::new(&engine, &wasm_bytes)?;

    let mut linker = host_linker(&engine)?;
    command_line::register(&mut linker, command_line)?;

    let mut state = WasmState::new();
    state.stdin_input = true;
    state.folders = folders;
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
            if let Err(trap) = func.call(&mut store, ()) {
                // `process.exit(code)` ends the program at once: queued tasks
                // do not run.
                return match trap.downcast_ref::<ExitRequest>() {
                    Some(ExitRequest(code)) => Ok(*code),
                    None => Err(describe_trap(trap).into()),
                };
            }
            // Queued tasks run in order once the entry point has returned; a
            // failed task is reported and does not stop the others.
            for failure in run_async_tasks(&mut store, &instance) {
                eprintln!("Error: {}", failure);
            }
            Ok(0)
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

/// The linker holding host-bridge's portable (Layer 2) functions. `run`
/// adds the command-line functions of decision 06 on top.
pub fn host_linker(engine: &Engine) -> Result<Linker<WasmState>, Box<dyn std::error::Error>> {
    let mut linker: Linker<WasmState> = Linker::new(engine);
    register_all_functions(&mut linker)
        .map_err(|e| format!("Failed to register host bridge functions: {e}"))?;
    Ok(linker)
}

/// Every host function the runner provides: host-bridge's and the
/// command-line functions.
fn full_linker(engine: &Engine) -> Result<Linker<WasmState>, Box<dyn std::error::Error>> {
    let mut linker = host_linker(engine)?;
    command_line::register(&mut linker, Arc::new(CommandLine::default()))?;
    Ok(linker)
}

/// The imports of a compiled module that the runner does not provide, as
/// `module::name`. A module with any of them fails to instantiate.
pub fn missing_imports(wasm_bytes: &[u8]) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let engine = Engine::default();
    let module = Module::new(&engine, wasm_bytes)?;
    let linker = full_linker(&engine)?;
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
