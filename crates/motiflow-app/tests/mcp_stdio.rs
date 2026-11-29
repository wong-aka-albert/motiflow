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
    project.tracks.push(motiflow_core::project::Track::new(
        motiflow_core::project::TrackId(1),
        "Bass",
        motiflow_core::project::Instrument::Unloaded,
    ));
    project.ensure_ids();
    project.ensure_project_id();
    let project_bytes = bincode::serialize(&project).unwrap();
    let file = std::fs::File::create(path).unwrap();
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("bundle.version", options).unwrap();
    zip.write_all(b"2").unwrap();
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
            "project_check",
            "clip_create",
            "clip_write",
            "clip_update",
            "clip_delete",
            "track_reorder",
            "track_add",
            "track_update",
            "track_delete",
            "notes_add",
            "notes_update",
            "notes_delete",
            "project_save",
            "project_open",
            "instrument_add",
            "project_update",
            "project_create"
        ]
    );
    assert!(tools.iter().all(|tool| tool["outputSchema"].is_object()));
    assert!(tools.iter().all(|tool| {
        let write = matches!(
            tool["name"].as_str(),
            Some(
                "clip_create"
                    | "clip_write"
                    | "clip_update"
                    | "clip_delete"
                    | "track_reorder"
                    | "track_add"
                    | "track_update"
                    | "track_delete"
                    | "notes_add"
                    | "notes_update"
                    | "notes_delete"
                    | "project_save"
                    | "project_open"
                    | "instrument_add"
                    | "project_update"
                    | "project_create"
            )
        );
        tool["annotations"]["readOnlyHint"] == !write
    }));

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
fn stdio_create_write_and_read_back_share_one_mutable_session() {
    let temp = TestDir::new("write-session");
    let project_path = temp.0.join("write-fixture.mtfl");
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
            "params":{"name":"clip_create", "arguments":{
                "track_id":"t1", "name":"AI Bass", "at":"1.1.0", "length_bars":1,
                "notes":[{"offset":{"tick":0}, "pitch":"C2", "duration":"1/4", "velocity":80}],
                "label":"AI: stdio create"
            }}
        }),
    );
    let created = read_message(&lines_rx);
    let created = &created["result"]["structuredContent"];
    assert_eq!(created["ok"], true, "{created}");
    assert_eq!(created["changed"], true);
    assert_eq!(created["data"]["clip_id"], "c1");
    assert_eq!(created["rev"], 2);
    assert_eq!(created["undo"]["label"], "AI: stdio create");

    write_message(
        &mut stdin,
        json!({
            "jsonrpc":"2.0", "id":3, "method":"tools/call",
            "params":{"name":"clip_write", "arguments":{
                "clip_id":"c1", "if_content_rev":created["data"]["content_rev"],
                "performance":"clear",
                "notes":[
                    {"offset":"1.2.0", "pitch":"E2", "duration":"1/16", "velocity":82},
                    {"offset":"3:120", "pitch":43, "duration":240, "velocity":84}
                ]
            }}
        }),
    );
    let rewritten = read_message(&lines_rx);
    let rewritten = &rewritten["result"]["structuredContent"];
    // 第二个请求含 bar.beat.tick，必须带 placement_rev；先确认机器错误可恢复。
    assert_eq!(rewritten["ok"], false);
    assert_eq!(rewritten["error"]["code"], "invalid_arg");
    assert_eq!(rewritten["error"]["field"], "if_placement_rev");
    assert_eq!(rewritten["rev"], 2);

    write_message(
        &mut stdin,
        json!({
            "jsonrpc":"2.0", "id":4, "method":"tools/call",
            "params":{"name":"clip_write", "arguments":{
                "clip_id":"c1",
                "if_content_rev":created["data"]["content_rev"],
                "if_placement_rev":created["data"]["placement_rev"],
                "performance":"clear", "dry_run":true,
                "notes":[
                    {"offset":"1.2.0", "pitch":"E2", "duration":"1/16", "velocity":82},
                    {"offset":"3:120", "pitch":43, "duration":240, "velocity":84}
                ]
            }}
        }),
    );
    let preview = read_message(&lines_rx);
    let preview = &preview["result"]["structuredContent"];
    assert_eq!(preview["ok"], true, "{preview}");
    assert_eq!(preview["changed"], false);
    assert_eq!(preview["rev"], 2);
    assert_eq!(
        preview["data"]["content_rev"], created["data"]["content_rev"],
        "dry-run 不得发放预览内容的新 token"
    );
    assert_eq!(preview["data"]["note_count"], 2, "预览数据仍来自工作副本");

    write_message(
        &mut stdin,
        json!({
            "jsonrpc":"2.0", "id":5, "method":"tools/call",
            "params":{"name":"clip_write", "arguments":{
                "clip_id":"c1",
                "if_content_rev":created["data"]["content_rev"],
                "if_placement_rev":created["data"]["placement_rev"],
                "performance":"clear",
                "notes":[
                    {"offset":"1.2.0", "pitch":"E2", "duration":"1/16", "velocity":82},
                    {"offset":"3:120", "pitch":43, "duration":240, "velocity":84}
                ]
            }}
        }),
    );
    let rewritten = read_message(&lines_rx);
    let rewritten = &rewritten["result"]["structuredContent"];
    assert_eq!(rewritten["ok"], true, "{rewritten}");
    assert_eq!(rewritten["rev"], 3);
    assert_eq!(rewritten["data"]["note_count"], 2);
    assert_eq!(
        rewritten["data"]["placement_rev"],
        created["data"]["placement_rev"]
    );

    write_message(
        &mut stdin,
        json!({
            "jsonrpc":"2.0", "id":6, "method":"tools/call",
            "params":{"name":"clip_get", "arguments":{"clip_id":"c1"}}
        }),
    );
    let read_back = read_message(&lines_rx);
    let read_back = &read_back["result"]["structuredContent"];
    assert_eq!(read_back["ok"], true, "{read_back}");
    assert_eq!(read_back["rev"], 3);
    assert_eq!(read_back["data"]["note_count"], 2);
    assert_eq!(read_back["data"]["notes"][0]["offset_tick"], 960);
    assert_eq!(read_back["data"]["notes"][1]["offset_tick"], 3000);

    let update_arguments = |dry_run| {
        json!({
            "clip_id":"c1", "name":"Moved", "at":"4.1.0", "length_bars":1,
            "if_rev":read_back["rev"],
            "if_placement_rev":read_back["data"]["placement_rev"],
            "dry_run":dry_run, "label":"AI: stdio move"
        })
    };
    write_message(
        &mut stdin,
        json!({
            "jsonrpc":"2.0", "id":7, "method":"tools/call",
            "params":{"name":"clip_update", "arguments":update_arguments(true)}
        }),
    );
    let preview = read_message(&lines_rx);
    let preview = &preview["result"]["structuredContent"];
    assert_eq!(preview["ok"], true, "{preview}");
    assert_eq!(preview["changed"], false);
    assert_eq!(preview["rev"], 3);
    assert_eq!(preview["data"]["start"]["tick"], 11_520);
    assert_eq!(preview["data"]["length_ticks"], 3840);
    assert_eq!(
        preview["data"]["placement_rev"],
        read_back["data"]["placement_rev"]
    );

    write_message(
        &mut stdin,
        json!({
            "jsonrpc":"2.0", "id":8, "method":"tools/call",
            "params":{"name":"clip_update", "arguments":update_arguments(false)}
        }),
    );
    let moved = read_message(&lines_rx);
    let moved = &moved["result"]["structuredContent"];
    assert_eq!(moved["ok"], true, "{moved}");
    assert_eq!(moved["changed"], true);
    assert_eq!(moved["rev"], 4);
    assert_eq!(moved["data"]["name"], "Moved");
    assert_eq!(moved["undo"]["label"], "AI: stdio move");
    assert_ne!(
        moved["data"]["placement_rev"],
        read_back["data"]["placement_rev"]
    );

    write_message(
        &mut stdin,
        json!({
            "jsonrpc":"2.0", "id":9, "method":"tools/call",
            "params":{"name":"clip_get", "arguments":{"clip_id":"c1"}}
        }),
    );
    let moved_read = read_message(&lines_rx);
    let moved_read = &moved_read["result"]["structuredContent"];
    assert_eq!(moved_read["ok"], true, "{moved_read}");
    assert_eq!(moved_read["data"]["start"]["tick"], 11_520);
    assert_eq!(moved_read["data"]["length_ticks"], 3840);
    assert_eq!(moved_read["data"]["notes"][0]["offset_tick"], 960);
    assert_eq!(moved_read["data"]["notes"][1]["offset_tick"], 3000);

    write_message(
        &mut stdin,
        json!({
            "jsonrpc":"2.0", "id":10, "method":"tools/call",
            "params":{"name":"notes_update", "arguments":{
                "clip_id":"c1",
                "if_content_rev":moved["data"]["content_rev"],
                "if_placement_rev":moved["data"]["placement_rev"],
                "selection":{"all":{}}, "set":{"velocity":90}
            }}
        }),
    );
    let updated = read_message(&lines_rx);
    let updated = &updated["result"]["structuredContent"];
    assert_eq!(updated["ok"], true, "{updated}");
    assert_eq!(updated["data"]["matched"], 2);
    assert_ne!(updated["data"]["content_rev"], moved["data"]["content_rev"]);
    assert_eq!(
        updated["data"]["placement_rev"],
        moved["data"]["placement_rev"]
    );

    let saved_path = temp.0.join("stdio-saved.mtfl");
    write_message(
        &mut stdin,
        json!({
            "jsonrpc":"2.0", "id":11, "method":"tools/call",
            "params":{"name":"project_save", "arguments":{
                "path":saved_path.to_string_lossy()
            }}
        }),
    );
    let saved = read_message(&lines_rx);
    let saved = &saved["result"]["structuredContent"];
    assert_eq!(saved["ok"], true, "{saved}");
    assert_eq!(saved["data"]["saved"], true);
    assert_eq!(saved["data"]["verified"], true);
    assert!(saved["data"]["bytes"].as_u64().unwrap() > 0);
    assert_eq!(saved["changed"], false);
    assert!(saved_path.is_file());

    drop(stdin);
    assert_eq!(guard.wait().code(), Some(0));
}

#[test]
fn stdio_project_create_and_update_replace_the_old_binary_workaround() {
    // 反馈里的真实任务：空启动 → 34 BPM / 4/4 / D 大调 / 24 小节 →
    // 用 {tick:N} 写片段 → 改速度/长度/循环 → 保存 → 重新打开，全程不碰 MCP 外部工具。
    let temp = TestDir::new("project-lifecycle");
    let config = temp.0.join("config");
    std::fs::create_dir(&config).unwrap();
    let (guard, mut stdin, lines_rx) = spawn_mcp(&config, None);
    initialize(&mut stdin, &lines_rx);
    write_message(
        &mut stdin,
        json!({"jsonrpc":"2.0", "method":"notifications/initialized"}),
    );

    let call = |id: u32, name: &str, arguments: Value| {
        json!({
            "jsonrpc":"2.0", "id":id, "method":"tools/call",
            "params":{"name":name, "arguments":arguments}
        })
    };

    // 1. 空启动文档是 120 BPM / 4/4 / 64 小节；dry-run 只预览，不切换它。
    write_message(
        &mut stdin,
        call(
            2,
            "project_create",
            json!({
                "bpm":34.0, "meter":"4/4", "key":"D 大调", "length_bars":24,
                "dry_run":true
            }),
        ),
    );
    let preview = read_message(&lines_rx);
    let preview = &preview["result"]["structuredContent"];
    assert_eq!(preview["ok"], true, "{preview}");
    assert_eq!(preview["changed"], false);
    assert_eq!(preview["rev"], 1);
    assert_eq!(preview["undo"]["layers"], 0);
    let data = &preview["data"];
    assert_eq!(data["dry_run"], true);
    assert_eq!(data["would_create"], true);
    assert_eq!(data["bpm"], 34.0);
    assert_eq!(data["key"], "D 大调");
    assert_eq!(data["length_bars"], 24);
    assert_eq!(data["length_ticks"], 24 * 3840);
    assert_eq!(data["loop_range"]["start"]["tick"], 0);
    assert_eq!(data["loop_range"]["end"]["tick"], 24 * 3840);

    write_message(&mut stdin, call(3, "project_get", json!({})));
    let current = read_message(&lines_rx);
    let current = &current["result"]["structuredContent"];
    assert_eq!(current["ok"], true, "{current}");
    assert_eq!(current["rev"], 1);
    assert_eq!(current["data"]["tempo"][0]["bpm"], 120.0);
    assert_eq!(current["data"]["length_bars"], 64);

    // 2. 正式创建：文档身份切换，rev 单调推进，旧工程路径不继承。
    write_message(
        &mut stdin,
        call(
            4,
            "project_create",
            json!({"bpm":34.0, "meter":"4/4", "key":"D 大调", "length_bars":24}),
        ),
    );
    let created = read_message(&lines_rx);
    let created = &created["result"]["structuredContent"];
    assert_eq!(created["ok"], true, "{created}");
    assert_eq!(created["changed"], false, "文档切换不是 score 提交");
    assert_eq!(created["rev"], 2);
    assert_eq!(created["undo"]["layers"], 0);
    assert_eq!(created["data"]["name"], "未命名工程");

    write_message(&mut stdin, call(5, "project_get", json!({})));
    let created_read = read_message(&lines_rx);
    let created_read = &created_read["result"]["structuredContent"];
    assert_eq!(created_read["ok"], true, "{created_read}");
    assert_eq!(created_read["rev"], 2);
    assert_eq!(created_read["data"]["tempo"][0]["bpm"], 34.0);
    assert_eq!(created_read["data"]["meter"][0]["time_signature"], "4/4");
    assert_eq!(created_read["data"]["key"], "D 大调");
    assert_eq!(created_read["data"]["length_bars"], 24);
    assert_eq!(created_read["data"]["tracks"], json!([]));
    assert!(
        created_read["data"].get("path").is_none(),
        "新工程不能沿用旧路径"
    );

    // 3. 新建不会自动写盘：无名工程保存仍要求显式 path。
    write_message(&mut stdin, call(6, "project_save", json!({})));
    let unsaved = read_message(&lines_rx);
    let unsaved = &unsaved["result"]["structuredContent"];
    assert_eq!(unsaved["ok"], false);
    assert_eq!(unsaved["error"]["code"], "invalid_arg");
    assert_eq!(unsaved["error"]["field"], "path");
    assert_eq!(unsaved["rev"], 2);

    // 4. 建轨 + 片段：length / duration 用 {tick:N}，正是反馈里失败的形态。
    write_message(&mut stdin, call(7, "track_add", json!({"name":"Vln1"})));
    let track = read_message(&lines_rx);
    let track = &track["result"]["structuredContent"];
    assert_eq!(track["ok"], true, "{track}");
    assert_eq!(track["rev"], 3);
    assert_eq!(track["data"]["track_id"], "t1");

    write_message(
        &mut stdin,
        call(
            8,
            "clip_create",
            json!({
                "track_id":"t1", "name":"Air", "at":"1.1.0",
                "length":{"tick":3840},
                "notes":[{
                    "offset":{"tick":0}, "pitch":"D4", "duration":{"tick":960},
                    "velocity":80
                }]
            }),
        ),
    );
    let clip = read_message(&lines_rx);
    let clip = &clip["result"]["structuredContent"];
    assert_eq!(clip["ok"], true, "{clip}");
    assert_eq!(clip["changed"], true);
    assert_eq!(clip["rev"], 4);
    assert_eq!(clip["data"]["note_count"], 1);

    // 回读证明 `length` / `duration` 的 {tick:N} 形态真的落到了 tick 上。
    write_message(
        &mut stdin,
        call(90, "clip_get", json!({"clip_id": clip["data"]["clip_id"]})),
    );
    let read_back = read_message(&lines_rx);
    let read_back = &read_back["result"]["structuredContent"];
    assert_eq!(read_back["ok"], true, "{read_back}");
    assert_eq!(read_back["rev"], 4);
    assert_eq!(read_back["data"]["length_ticks"], 3840);
    assert_eq!(read_back["data"]["notes"][0]["duration"], 960);

    // 5. 工程级改写：dry-run 只预览，工作副本上的结果照样可读。
    let update_arguments = |dry_run: bool| {
        json!({
            "if_rev":4,
            "tempo":[{"at":"1.1.0", "bpm":72, "curve":"step"}],
            "length_bars":16,
            "loop_range":{"start":"1.1.0", "end":"17.1.0"},
            "dry_run":dry_run,
            "label":"AI: stdio 工程更新"
        })
    };
    write_message(
        &mut stdin,
        call(9, "project_update", update_arguments(true)),
    );
    let preview = read_message(&lines_rx);
    let preview = &preview["result"]["structuredContent"];
    assert_eq!(preview["ok"], true, "{preview}");
    assert_eq!(preview["changed"], false);
    assert_eq!(preview["rev"], 4);
    assert_eq!(preview["undo"]["layers"], 0);
    let data = &preview["data"];
    assert_eq!(data["dry_run"], true);
    assert_eq!(data["would_change"], true);
    assert_eq!(
        data["updated"],
        json!(["tempo", "length_bars", "loop_range"])
    );
    assert_eq!(data["length_bars"], 16);
    assert_eq!(data["length_ticks"], 16 * 3840);
    assert_eq!(data["tempo"][0]["bpm"], 72.0);
    assert_eq!(data["loop_range"]["end"]["tick"], 16 * 3840);

    write_message(&mut stdin, call(10, "project_get", json!({})));
    let untouched = read_message(&lines_rx);
    let untouched = &untouched["result"]["structuredContent"];
    assert_eq!(untouched["ok"], true, "{untouched}");
    assert_eq!(untouched["rev"], 4);
    assert_eq!(untouched["data"]["tempo"][0]["bpm"], 34.0);
    assert_eq!(untouched["data"]["length_bars"], 24);

    write_message(
        &mut stdin,
        call(11, "project_update", update_arguments(false)),
    );
    let updated = read_message(&lines_rx);
    let updated = &updated["result"]["structuredContent"];
    assert_eq!(updated["ok"], true, "{updated}");
    assert_eq!(updated["changed"], true);
    assert_eq!(updated["rev"], 5);
    assert_eq!(updated["undo"]["layers"], 1);
    assert_eq!(updated["undo"]["label"], "AI: stdio 工程更新");

    // 6. 旧 rev 一律 stale：文档切换和工程更新都必须重读。
    write_message(
        &mut stdin,
        call(
            12,
            "project_update",
            json!({"if_rev":4, "tempo":[{"at":"1.1.0", "bpm":100}]}),
        ),
    );
    let stale = read_message(&lines_rx);
    let stale = &stale["result"]["structuredContent"];
    assert_eq!(stale["ok"], false);
    assert_eq!(stale["error"]["code"], "stale_revision");
    assert_eq!(stale["error"]["actual_rev"], 5);
    assert_eq!(stale["rev"], 5);

    write_message(&mut stdin, call(13, "project_get", json!({})));
    let committed = read_message(&lines_rx);
    let committed = &committed["result"]["structuredContent"];
    assert_eq!(committed["ok"], true, "{committed}");
    assert_eq!(committed["data"]["length_bars"], 16);
    assert_eq!(committed["data"]["tempo"][0]["bpm"], 72.0);
    assert_eq!(committed["data"]["loop_range"]["end"]["tick"], 16 * 3840);
    assert_eq!(committed["data"]["tracks"][0]["clip_count"], 1);

    // 7. 保存 → 重新打开 → 回读：工程属性与片段都还在。
    let saved_path = temp.0.join("air-on-the-g-string.mtfl");
    write_message(
        &mut stdin,
        call(
            14,
            "project_save",
            json!({"path":saved_path.to_string_lossy()}),
        ),
    );
    let saved = read_message(&lines_rx);
    let saved = &saved["result"]["structuredContent"];
    assert_eq!(saved["ok"], true, "{saved}");
    assert_eq!(saved["data"]["saved"], true);
    assert_eq!(saved["data"]["verified"], true);
    assert!(saved_path.is_file());

    write_message(
        &mut stdin,
        call(
            15,
            "project_open",
            json!({"path":saved_path.to_string_lossy()}),
        ),
    );
    let opened = read_message(&lines_rx);
    let opened = &opened["result"]["structuredContent"];
    assert_eq!(opened["ok"], true, "{opened}");
    assert_eq!(opened["changed"], false);
    assert_eq!(opened["data"]["name"], "air-on-the-g-string");
    let reopened_rev = opened["rev"].as_u64().unwrap();
    assert!(reopened_rev > 5, "打开工程也要单调推进 rev");

    write_message(&mut stdin, call(16, "project_get", json!({})));
    let reopened = read_message(&lines_rx);
    let reopened = &reopened["result"]["structuredContent"];
    assert_eq!(reopened["ok"], true, "{reopened}");
    assert_eq!(reopened["rev"], reopened_rev);
    assert_eq!(reopened["data"]["name"], "air-on-the-g-string");
    assert_eq!(reopened["data"]["tempo"][0]["bpm"], 72.0);
    assert_eq!(reopened["data"]["meter"][0]["time_signature"], "4/4");
    assert_eq!(reopened["data"]["key"], "D 大调");
    assert_eq!(reopened["data"]["length_bars"], 16);
    assert_eq!(reopened["data"]["dirty"], false);
    assert_eq!(reopened["data"]["tracks"][0]["track_id"], "t1");
    assert_eq!(reopened["data"]["tracks"][0]["clip_count"], 1);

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
