//! 真实 stdio 会话，不只测试 handler 函数。

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::{Value, json};

struct ChildGuard(Child);

impl ChildGuard {
    fn wait(mut self) -> ExitStatus {
        for _ in 0..100 {
            if let Some(status) = self.0.try_wait().expect("查询 MCP 子进程状态") {
                return status;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("关闭 stdin 后 MCP 子进程未在 5 秒内退出");
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct TestDir(PathBuf);

impl TestDir {
    fn new(name: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "motiflow-mcp-stdio-{name}-{}-{sequence}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn command(config_dir: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_motiflow"));
    // 子进程不是 cfg(test)：不隔离会读取开发机 instruments.json，
    // 甚至执行 %APPDATA%/arranger -> motiflow 的配置迁移。
    command.env("MOTIFLOW_CONFIG_DIR", config_dir);
    command.env_remove("ARRANGER_CONFIG_DIR");
    command
}

fn spawn_mcp(
    config_dir: &Path,
    project: Option<&Path>,
) -> (
    ChildGuard,
    ChildStdin,
    mpsc::Receiver<std::io::Result<String>>,
) {
    let mut command = command(config_dir);
    command.arg("--mcp-stdio");
    if let Some(project) = project {
        command.arg(project);
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("启动 motiflow --mcp-stdio");
    let stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let guard = ChildGuard(child);
    let (lines_tx, lines_rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if lines_tx.send(line).is_err() {
                break;
            }
        }
    });
    (guard, stdin, lines_rx)
}

fn write_message(stdin: &mut impl Write, value: Value) {
    let bytes = serde_json::to_vec(&value).unwrap();
    stdin.write_all(&bytes).unwrap();
    stdin.write_all(b"\n").unwrap();
    stdin.flush().unwrap();
}

fn read_message(receiver: &mpsc::Receiver<std::io::Result<String>>) -> Value {
    let line = receiver
        .recv_timeout(Duration::from_secs(30))
        .expect("MCP 子进程超时")
        .expect("读 MCP stdout");
    assert!(!line.is_empty(), "MCP stdout 提前 EOF");
    serde_json::from_str(&line)
        .unwrap_or_else(|error| panic!("stdout 混入了非 JSON-RPC 内容：{line:?}：{error}"))
}

fn initialize(stdin: &mut ChildStdin, lines: &mpsc::Receiver<std::io::Result<String>>) {
    write_message(
        stdin,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": {"name": "contract-test", "version": "1"}
            }
        }),
    );
    let initialized = read_message(lines);
    assert_eq!(initialized["id"], 1);
    assert_eq!(initialized["result"]["serverInfo"]["name"], "motiflow");
    assert!(
        initialized["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("note_ref")
    );
    assert_eq!(initialized["result"]["protocolVersion"], "2025-03-26");
}

fn write_mtfl(path: &Path) {
    let mut project = motiflow_core::project::Project::new(
        120.0,
        motiflow_core::time::TimeSignature::new(4, 4),
        4,
    );
    project.ensure_ids();
    project.ensure_project_id();
    let project_bytes = bincode::serialize(&project).unwrap();
    let file = std::fs::File::create(path).unwrap();
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("bundle.version", options).unwrap();
    zip.write_all(b"1").unwrap();
    zip.start_file("project.bin", options).unwrap();
    zip.write_all(&project_bytes).unwrap();
    zip.finish().unwrap();
}

#[test]
fn stdio_initialize_list_and_tool_errors_share_the_contract() {
    let temp = TestDir::new("contract");
    let (guard, mut stdin, lines_rx) = spawn_mcp(&temp.0, None);
    initialize(&mut stdin, &lines_rx);

    write_message(
        &mut stdin,
        json!({"jsonrpc":"2.0", "method":"notifications/initialized"}),
    );
    write_message(
        &mut stdin,
        json!({"jsonrpc":"2.0", "id":2, "method":"tools/list", "params":{}}),
    );
    let listed = read_message(&lines_rx);
    let tools = listed["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "project_get",
            "arrangement_get",
            "clip_get",
            "instruments_list",
            "project_check"
        ]
    );
    assert!(tools.iter().all(|tool| tool["outputSchema"].is_object()));
    assert!(
        tools
            .iter()
            .all(|tool| tool["annotations"]["readOnlyHint"] == true)
    );

    write_message(
        &mut stdin,
        json!({
            "jsonrpc":"2.0", "id":3, "method":"tools/call",
            "params":{"name":"project_get", "arguments":{"include_path":false}}
        }),
    );
    let project = read_message(&lines_rx);
    assert_eq!(project["id"], 3);
    assert_eq!(project["result"]["isError"], false);
    assert_eq!(project["result"]["structuredContent"]["ok"], true);
    assert_eq!(
        project["result"]["structuredContent"]["protocol"],
        "motiflow/1"
    );
    assert!(
        project["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("工程读取完成")
    );

    // 协议版本必须先于新增/未知字段检查；领域失败不是 JSON-RPC 错误。
    write_message(
        &mut stdin,
        json!({
            "jsonrpc":"2.0", "id":4, "method":"tools/call",
            "params":{"name":"project_get", "arguments":{
                "protocol":"motiflow/2", "future_field":true
            }}
        }),
    );
    let unsupported = read_message(&lines_rx);
    assert_eq!(unsupported["id"], 4);
    assert_eq!(unsupported["result"]["isError"], true);
    assert!(unsupported.get("error").is_none());
    assert_eq!(
        unsupported["result"]["structuredContent"]["error"]["code"],
        "unsupported_protocol"
    );

    drop(stdin);
    assert_eq!(guard.wait().code(), Some(0));
}

#[test]
fn stdio_loads_a_real_mtfl_and_exits_cleanly_on_stdin_eof() {
    let temp = TestDir::new("real-project");
    let project_path = temp.0.join("contract-fixture.mtfl");
    write_mtfl(&project_path);
    let config = temp.0.join("config");
    std::fs::create_dir(&config).unwrap();
    let (guard, mut stdin, lines_rx) = spawn_mcp(&config, Some(&project_path));
    initialize(&mut stdin, &lines_rx);
    write_message(
        &mut stdin,
        json!({"jsonrpc":"2.0", "method":"notifications/initialized"}),
    );
    write_message(
        &mut stdin,
        json!({
            "jsonrpc":"2.0", "id":2, "method":"tools/call",
            "params":{"name":"project_get", "arguments":{}}
        }),
    );
    let response = read_message(&lines_rx);
    let project = &response["result"]["structuredContent"];
    assert_eq!(project["ok"], true, "{project}");
    assert_eq!(project["data"]["name"], "contract-fixture");
    assert_eq!(project["data"]["length_bars"], 4);

    drop(stdin);
    assert_eq!(guard.wait().code(), Some(0));
}

#[test]
fn mcp_cli_errors_never_write_stdout() {
    let temp = TestDir::new("cli-errors");
    let cases: &[&[&str]] = &[
        &["--mcp-stdio", "--not-a-real-option"],
        &["--mcp-stdio", "--help"],
        &["--mcp-stdio", "--render-bits", "16"],
        &["--mcp-stdio", "--render-range", "whole"],
    ];
    for arguments in cases {
        let output = command(&temp.0)
            .args(*arguments)
            .output()
            .expect("运行错误参数用例");
        assert_eq!(output.status.code(), Some(2), "arguments={arguments:?}");
        assert!(
            output.stdout.is_empty(),
            "arguments={arguments:?} stdout={:?}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert!(
            !output.stderr.is_empty(),
            "arguments={arguments:?} 应在 stderr 给出诊断"
        );
    }
}
