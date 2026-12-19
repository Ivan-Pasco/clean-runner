//! Command-line programs (convergence decision 06): the functions only a
//! console host provides, so clean-server never links them.
//!
//! - `_env_args`: the words typed after the program's name.
//! - `_process_run` / `_process_last_error`: run a program the manifest lists
//!   under `commands:` (the `clean:commands` section), with a list of words
//!   and no shell.
//! - `_process_exit`: end the program with an exit code.
//!
//! The signatures are in `foundation/spec/platform/HOST_BRIDGE.md`
//! ("Command-Line Programs").

use host_bridge::wasm_linker::WasmState;
use host_bridge::wasm_linker::{read_raw_string, write_string_to_caller};
use host_bridge::FolderTable;
use std::cell::RefCell;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};
use wasmtime::{Caller, Linker};

/// Name of the WASM custom section that lists the programs a module may run.
pub const COMMANDS_SECTION: &str = "clean:commands";

/// Highest `clean:commands` version this runner reads.
const COMMANDS_SECTION_VERSION: u64 = 1;

/// One program a module may run: the name its code uses and the program
/// started, found on the `PATH`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedCommand {
    pub name: String,
    pub program: String,
}

/// What a command-line program was started with.
#[derive(Debug, Clone, Default)]
pub struct CommandLine {
    /// The words after the program's name.
    pub args: Vec<String>,
    /// The programs it may run (`clean:commands`).
    pub commands: Vec<ListedCommand>,
    /// Its named folders (`clean:folders`), for the folder `_process_run`
    /// runs in.
    pub folders: Arc<FolderTable>,
}

/// `process.exit(code)` ends the program by trapping with this value; the
/// runner turns it into the exit status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExitRequest(pub i32);

impl std::fmt::Display for ExitRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "process.exit({})", self.0)
    }
}

impl std::error::Error for ExitRequest {}

thread_local! {
    /// Why the last `_process_run` on this thread could not run, `""` after
    /// one that ran.
    static PROCESS_LAST_ERROR: RefCell<String> = const { RefCell::new(String::new()) };
}

fn set_last_error(reason: &str) {
    PROCESS_LAST_ERROR.with(|e| *e.borrow_mut() = reason.to_string());
}

/// The custom sections of a module that the runner reads: `clean:folders`
/// and `clean:commands`. A section that is missing is `None`.
pub fn read_sections(wasm_bytes: &[u8]) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    use wasmparser::{Parser, Payload};
    let mut folders = None;
    let mut commands = None;
    for payload in Parser::new(0).parse_all(wasm_bytes) {
        match payload {
            Ok(Payload::CustomSection(section)) => {
                if section.name() == host_bridge::FOLDERS_SECTION_NAME && folders.is_none() {
                    folders = Some(section.data().to_vec());
                } else if section.name() == COMMANDS_SECTION && commands.is_none() {
                    commands = Some(section.data().to_vec());
                }
            }
            Ok(_) => continue,
            Err(_) => break,
        }
    }
    (folders, commands)
}

/// The commands of a `clean:commands` section. A missing section, or one that
/// is not valid, lists nothing: the module can run no program (fail closed).
pub fn parse_commands(section: Option<&[u8]>) -> Vec<ListedCommand> {
    let Some(bytes) = section else {
        return Vec::new();
    };
    let parsed = serde_json::from_slice::<serde_json::Value>(bytes)
        .ok()
        .and_then(|doc| {
            let version = doc.get("version")?.as_u64()?;
            if version == 0 || version > COMMANDS_SECTION_VERSION {
                return None;
            }
            let mut list: Vec<ListedCommand> = Vec::new();
            for entry in doc.get("commands")?.as_array()? {
                let name = entry.get("name")?.as_str()?.to_string();
                let program = entry.get("program")?.as_str()?.to_string();
                let mut chars = name.chars();
                let is_word = chars.next().is_some_and(|c| c.is_ascii_lowercase())
                    && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
                if !is_word
                    || program.is_empty()
                    || program.contains(char::is_whitespace)
                    || list.iter().any(|c| c.name == name)
                {
                    return None;
                }
                list.push(ListedCommand { name, program });
            }
            Some(list)
        });
    match parsed {
        Some(list) => list,
        None => {
            eprintln!("clean-runner: the program's `clean:commands` section is not valid; it can run no program");
            Vec::new()
        }
    }
}

/// Register `_env_args`, `_process_run`, `_process_last_error` and
/// `_process_exit`.
pub fn register(
    linker: &mut Linker<WasmState>,
    command_line: Arc<CommandLine>,
) -> Result<(), Box<dyn std::error::Error>> {
    let cl = command_line.clone();
    linker.func_wrap(
        "env",
        "_env_args",
        move |mut caller: Caller<'_, WasmState>| -> i32 {
            let json = serde_json::to_string(&cl.args).unwrap_or_else(|_| "[]".to_string());
            write_string_to_caller(&mut caller, &json)
        },
    )?;

    let cl = command_line;
    linker.func_wrap(
        "env",
        "_process_run",
        move |mut caller: Caller<'_, WasmState>,
              name_ptr: i32,
              name_len: i32,
              args_ptr: i32,
              args_len: i32,
              folder_ptr: i32,
              folder_len: i32,
              timeout_ms: i64|
              -> i32 {
            set_last_error("");
            let name = read_raw_string(&mut caller, name_ptr, name_len).unwrap_or_default();
            let args_json = read_raw_string(&mut caller, args_ptr, args_len).unwrap_or_default();
            let folder = read_raw_string(&mut caller, folder_ptr, folder_len).unwrap_or_default();
            match run_listed(&cl, &name, &args_json, &folder, timeout_ms) {
                Ok(result) => write_string_to_caller(&mut caller, &result),
                Err(reason) => {
                    set_last_error(&reason);
                    0
                }
            }
        },
    )?;

    linker.func_wrap(
        "env",
        "_process_last_error",
        |mut caller: Caller<'_, WasmState>| -> i32 {
            let reason = PROCESS_LAST_ERROR.with(|e| e.borrow().clone());
            write_string_to_caller(&mut caller, &reason)
        },
    )?;

    linker.func_wrap(
        "env",
        "_process_exit",
        |_caller: Caller<'_, WasmState>, code: i32| -> wasmtime::Result<()> {
            Err(wasmtime::Error::new(ExitRequest(code.clamp(0, 255))))
        },
    )?;
    Ok(())
}

/// Run the program listed as `name`. `Ok` holds the result object as JSON
/// text; `Err` is the reason it could not run.
fn run_listed(
    command_line: &CommandLine,
    name: &str,
    args_json: &str,
    folder: &str,
    timeout_ms: i64,
) -> Result<String, String> {
    let command = command_line
        .commands
        .iter()
        .find(|c| c.name == name)
        .ok_or_else(|| "not a listed command".to_string())?;
    let args: Vec<String> = serde_json::from_str(args_json)
        .map_err(|_| "io: the words are not a list of text".to_string())?;
    let dir = run_folder(&command_line.folders, folder)?;

    let mut child = Command::new(&command.program)
        .args(&args)
        .current_dir(&dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => "not found".to_string(),
            _ => format!("io: {e}"),
        })?;

    // Both pipes are read on their own threads so a program that writes a lot
    // to one of them never blocks on a full pipe.
    let mut out_pipe = child.stdout.take().ok_or("io: no output pipe")?;
    let mut err_pipe = child.stderr.take().ok_or("io: no error pipe")?;
    let out_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = out_pipe.read_to_end(&mut buf);
        buf
    });
    let err_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = err_pipe.read_to_end(&mut buf);
        buf
    });

    let limit = (timeout_ms > 0).then(|| Duration::from_millis(timeout_ms as u64));
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(e) => return Err(format!("io: {e}")),
        }
        if limit.is_some_and(|limit| started.elapsed() >= limit) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = out_reader.join();
            let _ = err_reader.join();
            return Err(format!(
                "stopped after {} seconds",
                seconds_text(timeout_ms)
            ));
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let output = out_reader.join().unwrap_or_default();
    let errors = err_reader.join().unwrap_or_default();
    let code = exit_code(&status);
    Ok(serde_json::json!({
        "code": code,
        "output": String::from_utf8_lossy(&output),
        "errors": String::from_utf8_lossy(&errors),
    })
    .to_string())
}

/// The exit code of a finished program; a program ended by a signal reports
/// 128 + the signal number, as shells do.
fn exit_code(status: &std::process::ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return 128 + signal;
        }
    }
    1
}

fn seconds_text(timeout_ms: i64) -> String {
    if timeout_ms % 1000 == 0 {
        (timeout_ms / 1000).to_string()
    } else {
        format!("{}", timeout_ms as f64 / 1000.0)
    }
}

/// The folder a program runs in: `""` is the folder the runner was started
/// in; otherwise a `<folder>/<rest>` path inside the named folders.
fn run_folder(folders: &FolderTable, folder: &str) -> Result<PathBuf, String> {
    const REFUSED: &str = "not inside a named folder";
    if folder.is_empty() {
        return std::env::current_dir().map_err(|e| format!("io: {e}"));
    }
    let (name, rest) = folder.split_once('/').unwrap_or((folder, ""));
    let named = folders.get(name).ok_or(REFUSED)?;
    let rest_path = Path::new(rest);
    if rest.contains('\0')
        || rest_path
            .components()
            .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err(REFUSED.to_string());
    }
    let root = FolderTable::location(named);
    let root = root.canonicalize().map_err(|_| "no folder".to_string())?;
    let target = root
        .join(rest_path)
        .canonicalize()
        .map_err(|_| "no folder".to_string())?;
    if !target.starts_with(&root) {
        return Err(REFUSED.to_string());
    }
    if !target.is_dir() {
        return Err("not a folder".to_string());
    }
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_section_is_read_or_refused() {
        assert_eq!(parse_commands(None), vec![]);
        let ok = br#"{"version":1,"commands":[{"name":"git","program":"git"},{"name":"cargo2","program":"/usr/bin/cargo"}]}"#;
        assert_eq!(
            parse_commands(Some(ok)),
            vec![
                ListedCommand {
                    name: "git".into(),
                    program: "git".into()
                },
                ListedCommand {
                    name: "cargo2".into(),
                    program: "/usr/bin/cargo".into()
                },
            ]
        );
        for bad in [
            &br#"not json"#[..],
            br#"{"version":2,"commands":[]}"#,
            br#"{"commands":[]}"#,
            br#"{"version":1,"commands":[{"name":"Git","program":"git"}]}"#,
            br#"{"version":1,"commands":[{"name":"git","program":"git status"}]}"#,
            br#"{"version":1,"commands":[{"name":"git","program":""}]}"#,
            br#"{"version":1,"commands":[{"name":"g","program":"a"},{"name":"g","program":"b"}]}"#,
        ] {
            assert_eq!(
                parse_commands(Some(bad)),
                vec![],
                "{}",
                String::from_utf8_lossy(bad)
            );
        }
    }

    #[test]
    fn seconds_are_written_plainly() {
        assert_eq!(seconds_text(2000), "2");
        assert_eq!(seconds_text(1500), "1.5");
    }
}
