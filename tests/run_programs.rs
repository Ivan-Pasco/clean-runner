//! End-to-end runs of compiled Clean programs through the clean-runner
//! binary. Each `tests/programs/<name>.wasm` is compiled from the `.cln`
//! next to it (`cln compile <name>.cln -o <name>.wasm`, compiler 0.33.200);
//! the expected output is what clean-server prints for the same program.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

fn program(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("programs")
        .join(format!("{name}.wasm"))
}

fn run(name: &str, stdin: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_clean-runner"))
        .arg(program(name))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("clean-runner starts");
    child
        .stdin
        .take()
        .expect("stdin is piped")
        .write_all(stdin.as_bytes())
        .expect("stdin is written");
    child.wait_with_output().expect("clean-runner finishes")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn class_program_runs() {
    let output = run("classes", "");
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    assert_eq!(stdout(&output), "Point(3, 4)\nPoint\n2\n\n");
}

#[test]
fn lists_pairs_and_objects_print_as_json() {
    let output = run("collections", "");
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    assert_eq!(
        stdout(&output),
        "[1,2,3]\n\
         [\"a\",\"b\"]\n\
         {\"ann\":30,\"bob\":41}\n\
         {\"name\":\"x\",\"score\":2.5,\"ok\":true}\n\
         {\"name\":\"x\",\"score\":2.5,\"ok\":true}\n"
    );
}

#[test]
fn background_runs_after_start_and_later_runs_when_read() {
    let output = run("async", "");
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    assert_eq!(
        stdout(&output),
        "working\nfetching url\npayload\nend\nlog login\n"
    );
}

#[test]
fn input_reads_piped_lines_and_reprompts_on_invalid_values() {
    let output = run("input", "Ada\n12abc\n41\n1.25\nmaybe\nyes\n");
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    assert_eq!(
        stdout(&output),
        "Name? Hello Ada\n\
         Age? Please enter a whole number.\n\
         Age? 42\n\
         X? 2.5\n\
         Ok? Please answer yes or no.\n\
         Ok? true\n"
    );
}

#[test]
fn input_halts_at_end_of_input() {
    let output = run("input", "Ada\n");
    assert!(!output.status.success());
    assert_eq!(stdout(&output), "Name? Hello Ada\nAge? ");
    assert!(
        stderr(&output).contains("end of input"),
        "stderr: {}",
        stderr(&output)
    );
}

#[test]
fn http_failure_is_handled_by_on_error_and_a_failed_task_is_logged() {
    let output = run("http_failure", "");
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    assert_eq!(stdout(&output), "no response\nstarted\n");
    assert!(
        stderr(&output).contains("[ERROR] background task 'failing' failed:"),
        "stderr: {}",
        stderr(&output)
    );
}

#[test]
fn program_using_every_layer2_category_runs() {
    let output = run("layer2", "Ada\n41\n1.25\nyes\n");
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    assert_eq!(
        stdout(&output),
        "Name? console Ada\n\
         Age? 42\n\
         Ratio? 2.5\n\
         Ok? true\n\
         4\n0\n8\ntrue\n\
         ABC\na+b\n1\n\
         [1,2,3,4]\n[1,2,3,4]\n{\"a\":1}\n\
         hello world\ntrue\n\
         64\n8\ntrue\ntrue\n\
         true\ntrue\n\
         no response\na%20b\npost failed\n\
         true\n42\ndone\ntask bg\n"
    );
}
