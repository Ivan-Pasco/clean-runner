//! Command-line programs (convergence decision 06) through the clean-runner
//! binary: command words, running listed programs, exit codes, and `file.*`
//! inside named folders that start where the runner is started.
//!
//! The modules are written in WAT against the bridge signatures of
//! `foundation/spec/platform/HOST_BRIDGE.md` ("Command-Line Programs",
//! "File I/O"), with the `clean:folders` / `clean:commands` sections the
//! compiler writes, so these tests do not depend on a compiler release.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// A module whose `start` runs `body`. `strings` are placed in memory from
/// offset 1024 on; `$s<i>` / `$n<i>` in `body` are the offset and byte
/// length of string `i`. `$show` prints a length-prefixed string and a
/// newline.
fn module(strings: &[&str], body: &str) -> Vec<u8> {
    let mut data = String::new();
    let mut body = body.to_string();
    let mut at = 1024usize;
    for (i, s) in strings.iter().enumerate() {
        data.push_str(&format!(
            "  (data (i32.const {at}) \"{}\")\n",
            s.replace('\\', "\\\\").replace('"', "\\\"")
        ));
        body = body
            .replace(&format!("$s{i} "), &format!("{at} "))
            .replace(&format!("$s{i})"), &format!("{at})"))
            .replace(&format!("$n{i} "), &format!("{} ", s.len()))
            .replace(&format!("$n{i})"), &format!("{})", s.len()));
        at += s.len() + 8;
    }
    let wat = format!(
        r#"(module
  (import "env" "printl" (func $printl (param i32 i32)))
  (import "env" "_env_args" (func $args (result i32)))
  (import "env" "_process_run" (func $run (param i32 i32 i32 i32 i32 i32 i64) (result i32)))
  (import "env" "_process_last_error" (func $last (result i32)))
  (import "env" "_process_exit" (func $exit (param i32)))
  (import "env" "file_write" (func $fwrite (param i32 i32 i32 i32) (result i32)))
  (import "env" "file_read" (func $fread (param i32 i32 i32) (result i32)))
  (import "env" "file_list_dir" (func $flist (param i32 i32) (result i32)))
  (memory (export "memory") 4)
  (global $heap (mut i32) (i32.const 32768))
  (func (export "malloc") (param $size i32) (result i32)
    (local $ptr i32)
    (local.set $ptr (global.get $heap))
    (global.set $heap (i32.add (global.get $heap) (local.get $size)))
    (local.get $ptr))
  (func $show (param $lp i32)
    (call $printl (i32.add (local.get $lp) (i32.const 4)) (i32.load (local.get $lp))))
{data}  (func (export "start")
{body}))"#
    );
    wat::parse_str(&wat).unwrap_or_else(|e| panic!("{e}\n{wat}"))
}

/// `bytes` with a custom section `name` holding `data` appended.
fn with_section(mut bytes: Vec<u8>, name: &str, data: &str) -> Vec<u8> {
    fn leb(mut n: usize, out: &mut Vec<u8>) {
        loop {
            let byte = (n & 0x7f) as u8;
            n >>= 7;
            if n == 0 {
                out.push(byte);
                break;
            }
            out.push(byte | 0x80);
        }
    }
    let mut payload = Vec::new();
    leb(name.len(), &mut payload);
    payload.extend_from_slice(name.as_bytes());
    payload.extend_from_slice(data.as_bytes());
    bytes.push(0);
    leb(payload.len(), &mut bytes);
    bytes.extend_from_slice(&payload);
    bytes
}

const COMMANDS: &str = r#"{"version":1,"commands":[{"name":"echo","program":"echo"},{"name":"sh","program":"sh"},{"name":"pwd","program":"pwd"},{"name":"missing","program":"clean-runner-test-no-such-program"}]}"#;
const HERE: &str = r#"{"version":1,"folders":[{"name":"here","path":".","readOnly":false}]}"#;

struct Ran {
    output: Output,
    _dir: tempfile::TempDir,
    dir: PathBuf,
}

impl Ran {
    fn stdout(&self) -> String {
        String::from_utf8_lossy(&self.output.stdout).into_owned()
    }
    fn stderr(&self) -> String {
        String::from_utf8_lossy(&self.output.stderr).into_owned()
    }
    fn code(&self) -> Option<i32> {
        self.output.status.code()
    }
}

/// Run `wasm` with `words`, from a fresh temp folder (the folder the user is
/// in).
fn run(wasm: &[u8], words: &[&str], prepare: impl FnOnce(&Path)) -> Ran {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().canonicalize().unwrap();
    prepare(&real);
    let file = real.join("program.wasm");
    std::fs::write(&file, wasm).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_clean-runner"))
        .arg(&file)
        .args(words)
        .current_dir(&real)
        .env_remove("CLEAN_FOLDER_HERE")
        .output()
        .expect("clean-runner starts");
    Ran {
        output,
        _dir: dir,
        dir: real,
    }
}

#[test]
fn command_words_reach_the_program() {
    let wasm = module(&[], "    (call $show (call $args))");
    let ran = run(&wasm, &["check", "a b", "--json"], |_| {});
    assert_eq!(ran.code(), Some(0), "stderr: {}", ran.stderr());
    assert_eq!(ran.stdout(), "[\"check\",\"a b\",\"--json\"]\n");

    let ran = run(&wasm, &[], |_| {});
    assert_eq!(ran.stdout(), "[]\n");
}

#[test]
fn process_exit_ends_the_program_with_its_code() {
    let wasm = module(
        &["before", "after"],
        "    (call $printl (i32.const $s0) (i32.const $n0))
    (call $exit (i32.const 3))
    (call $printl (i32.const $s1) (i32.const $n1))",
    );
    let ran = run(&wasm, &[], |_| {});
    assert_eq!(ran.stdout(), "before\n");
    assert_eq!(ran.code(), Some(3), "stderr: {}", ran.stderr());
    assert_eq!(ran.stderr(), "", "an exit is not an error");

    let wasm = module(&[], "    (call $exit (i32.const 999))");
    assert_eq!(
        run(&wasm, &[], |_| {}).code(),
        Some(255),
        "codes are clamped to 0-255"
    );
}

/// A module that runs `name` with the JSON `args` in `folder` and prints the
/// result, or `could not run: <reason>`.
fn runs(name: &str, args: &str, folder: &str, timeout_ms: i64) -> Vec<u8> {
    let wasm = module(
        &[name, args, folder, "could not run:"],
        &format!(
            "    (local $r i32)
    (local.set $r (call $run (i32.const $s0) (i32.const $n0) (i32.const $s1) (i32.const $n1) (i32.const $s2) (i32.const $n2) (i64.const {timeout_ms})))
    (if (i32.eqz (local.get $r))
      (then
        (call $printl (i32.const $s3) (i32.const $n3))
        (call $show (call $last)))
      (else (call $show (local.get $r))))"
        ),
    );
    let wasm = with_section(wasm, "clean:commands", COMMANDS);
    with_section(wasm, "clean:folders", HERE)
}

fn result(ran: &Ran) -> serde_json::Value {
    serde_json::from_str(ran.stdout().trim_end()).unwrap_or_else(|e| {
        panic!(
            "not a result: {e}\nstdout: {}\nstderr: {}",
            ran.stdout(),
            ran.stderr()
        )
    })
}

#[test]
fn a_listed_program_runs_without_a_shell() {
    let ran = run(
        &runs("echo", r#"["hello","; rm -rf x","$(id)"]"#, "", 0),
        &[],
        |_| {},
    );
    assert_eq!(ran.code(), Some(0), "stderr: {}", ran.stderr());
    let r = result(&ran);
    assert_eq!(r["code"], 0);
    assert_eq!(r["output"], "hello ; rm -rf x $(id)\n");
    assert_eq!(r["errors"], "");
}

#[test]
fn a_failing_program_is_a_normal_result() {
    let ran = run(
        &runs("sh", r#"["-c","echo oops >&2; exit 7"]"#, "", 0),
        &[],
        |_| {},
    );
    let r = result(&ran);
    assert_eq!(r["code"], 7);
    assert_eq!(r["errors"], "oops\n");
}

#[test]
fn programs_that_cannot_run_give_a_reason() {
    let cases = [
        ("rm", r#"["-rf","x"]"#, "", 0, "not a listed command"),
        ("missing", "[]", "", 0, "not found"),
        ("pwd", "[]", "here/../..", 0, "not inside a named folder"),
        ("pwd", "[]", "secrets", 0, "not inside a named folder"),
        (
            "sh",
            r#"["-c","sleep 5"]"#,
            "",
            200,
            "stopped after 0.2 seconds",
        ),
    ];
    for (name, args, folder, timeout, reason) in cases {
        let ran = run(&runs(name, args, folder, timeout), &[], |_| {});
        assert_eq!(
            ran.stdout(),
            format!("could not run:\n{reason}\n"),
            "{name} {args} in {folder:?}; stderr: {}",
            ran.stderr()
        );
        assert_eq!(ran.code(), Some(0));
    }
}

#[test]
fn a_program_runs_where_the_runner_started_or_in_a_named_folder() {
    let ran = run(&runs("pwd", "[]", "", 0), &[], |_| {});
    let r = result(&ran);
    assert_eq!(
        r["output"].as_str().unwrap().trim_end(),
        ran.dir.to_str().unwrap()
    );

    let ran = run(&runs("pwd", "[]", "here/sub", 0), &[], |dir| {
        std::fs::create_dir(dir.join("sub")).unwrap();
    });
    let r = result(&ran);
    assert_eq!(
        r["output"].as_str().unwrap().trim_end(),
        ran.dir.join("sub").to_str().unwrap()
    );
}

#[test]
fn a_module_without_a_commands_section_runs_nothing() {
    let wasm = module(
        &["echo", "[]", "could not run:"],
        "    (if (i32.eqz (call $run (i32.const $s0) (i32.const $n0) (i32.const $s1) (i32.const $n1) (i32.const 0) (i32.const 0) (i64.const 0)))
      (then
        (call $printl (i32.const $s2) (i32.const $n2))
        (call $show (call $last))))",
    );
    let ran = run(&wasm, &[], |_| {});
    assert_eq!(ran.stdout(), "could not run:\nnot a listed command\n");
}

#[test]
fn files_live_in_named_folders_that_start_where_the_runner_started() {
    let wasm = module(
        &["here/notes/a.txt", "saved", "here/notes"],
        "    (drop (call $fwrite (i32.const $s0) (i32.const $n0) (i32.const $s1) (i32.const $n1)))
    (call $show (call $fread (i32.const $s0) (i32.const $n0) (i32.const 0)))
    (call $show (call $flist (i32.const $s2) (i32.const $n2)))",
    );
    let wasm = with_section(wasm, "clean:folders", HERE);
    let ran = run(&wasm, &[], |dir| {
        std::fs::create_dir(dir.join("notes")).unwrap();
        std::fs::write(dir.join("notes").join("b.txt"), "x").unwrap();
    });
    assert_eq!(ran.code(), Some(0), "stderr: {}", ran.stderr());
    assert_eq!(ran.stdout(), "saved\n[\"a.txt\",\"b.txt\"]\n");
    assert_eq!(
        std::fs::read_to_string(ran.dir.join("notes").join("a.txt")).unwrap(),
        "saved"
    );
}
