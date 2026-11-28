//! 架构不变量：把 `docs/BASELINE_PLAN.md` 附录 E 的 grep 指标固定成测试。
//!
//! 这些不是行为测试，扫描的是源码文本；放在 `tests/` 里是为了跟
//! `cargo test --workspace` 一起跑，不靠人记得手工 grep。
//!
//! 维护方式：允许出现的地方只有一处，加新文件不需要改这里；
//! 如果某条断言开始失败，先想清楚是不是真的又开了第二个入口。
//!
//! 扫哪个目录由**运行时**决定（见 [`crate_dir`]），不用 `CARGO_MANIFEST_DIR`：
//! 那是编译期常量，而这个测试文件不依赖任何 crate，`src/` 改了它也不会重编。
//! 共享 `target/` 的临时 worktree 编过一次之后，二进制里的路径就指着那个
//! 已经删掉的目录，扫描结果永远是 0 个文件——报出来的是「`Engine::new`
//! 一个调用点都没有」，跟真正想查的东西毫无关系。

use std::fs;
use std::path::{Path, PathBuf};

/// 工程根：`cargo test` 会把工作目录设成**包根**（`crates/motiflow-app`）。
///
/// 用它而不是编译期路径：同一个 `target/` 被别处的 worktree 用过后，
/// `CARGO_MANIFEST_DIR` 可能指向一个已经不存在的目录。
fn crate_dir() -> PathBuf {
    if let Ok(cwd) = std::env::current_dir()
        && cwd.join("Cargo.toml").is_file()
        && cwd.join("src").is_dir()
    {
        return cwd;
    }
    // 兜底：正常 `cargo test` 不会走到这里（工作目录不是包根时）。
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn source_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            source_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

fn sources() -> Vec<(PathBuf, String)> {
    let root = crate_dir().join("src");
    let mut files = Vec::new();
    source_files(&root, &mut files);
    files.sort();
    files
        .into_iter()
        .map(|path| {
            let text = fs::read_to_string(&path).expect("读源文件");
            (path, text)
        })
        .collect()
}

fn rel(path: &Path) -> String {
    path.strip_prefix(crate_dir())
        .unwrap_or(path)
        .display()
        .to_string()
        .replace('\\', "/")
}

/// 源码行（去掉整行注释）：注释里提到某个符号不算调用点。
fn code_lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
}

#[test]
fn the_engine_is_created_in_one_place() {
    let mut sites = Vec::new();
    for (path, text) in sources() {
        for line in code_lines(&text) {
            if line.contains("Engine::new(") {
                sites.push(format!("{}: {}", rel(&path), line.trim()));
            }
        }
    }
    assert_eq!(
        sites.len(),
        1,
        "Engine::new 只允许一个调用点（audio_controller::open_engine）：{sites:#?}"
    );
    assert!(
        sites[0].starts_with("src/audio_controller.rs:"),
        "调用点必须在 audio_controller.rs：{}",
        sites[0]
    );
}

/// 重建引擎之后必须把**所有**应用级设置重新下发。
///
/// 节拍器音量曾经漏在这里：`install_audio` 手写了 master + limiter 两行，
/// 换音源/改采样率之后节拍器回到 50%，设置面板还显示 80%。行为测试开不了声卡
/// （测试台 `audio_enabled = false`），所以这里钉源码：重建只许走
/// `SettingsController::apply_to`，不许再出现第二个手写清单。
#[test]
fn engine_rebuild_reapplies_every_app_level_setting() {
    let path = crate_dir().join("src/ui/mod.rs");
    let text = fs::read_to_string(&path).expect("读 ui/mod.rs");
    let start = text
        .find("fn install_audio(")
        .expect("找不到 install_audio");
    let end = text[start..]
        .find("\n    }")
        .map(|offset| start + offset)
        .expect("找不到 install_audio 的结尾");
    let body = &text[start..end];
    for banned in [
        "engine.set_master_gain(",
        "engine.set_limiter(",
        "engine.set_metronome_gain(",
    ] {
        assert!(
            !body.contains(banned),
            "install_audio 又手写 {banned} 了：应用级设置只许走 settings.apply_to，\
             手写一份就一定会漏"
        );
    }
    assert!(
        body.contains("settings.apply_to("),
        "install_audio 建好新引擎后必须调 SettingsController::apply_to"
    );
}

#[test]
fn audio_rebuild_has_no_ui_entry() {
    let mut hits = Vec::new();
    for (path, text) in sources() {
        for line in text.lines() {
            if line.contains("rebuild_audio") {
                hits.push(format!("{}: {}", rel(&path), line.trim()));
            }
        }
    }
    assert!(
        hits.is_empty(),
        "重建只能走 request_audio_rebuild / flush_audio，不该再有 rebuild_audio：{hits:#?}"
    );
}

#[test]
fn ui_never_writes_the_project_directly() {
    let mut hits = Vec::new();
    for (path, text) in sources() {
        let file = rel(&path);
        if !file.starts_with("src/ui/") {
            continue;
        }
        for line in code_lines(&text) {
            for pattern in ["track.clips.push(", "clip.notes.push("] {
                if line.contains(pattern) {
                    hits.push(format!("{file}: {}", line.trim()));
                }
            }
        }
    }
    assert!(
        hits.is_empty(),
        "UI 只能通过 edit/* 改工程，不能自己 push 片段/音符：{hits:#?}"
    );
}

/// 画轨道的循环里不许写工程。
///
/// 跨轨拖动会把片段从原轨摘走、塞进目标轨。如果这发生在循环里，目标轨的片段
/// 快照是**之后**才取的，同一块就会在这一帧被画两次；两次都申请 `("clip", id)`
/// 这个交互 ID，egui 判成 ID 冲突，画一行白底红字的警告（实机：往下拖到空行时闪一下）。
/// 落位统一放在循环后面的 `pending_clip_drag` 里做。
#[test]
fn the_track_loop_does_not_write_the_project() {
    let path = crate_dir().join("src/ui/arrange.rs");
    let text = fs::read_to_string(&path).expect("读 arrange.rs");
    let start = text
        .find("for (ti, row_top) in track_tops.iter().copied().enumerate()")
        .expect("找不到轨道循环");
    let end = text[start..]
        .find("拖着片段这一帧的落位")
        .map(|offset| start + offset)
        .expect("找不到循环之后的落位块");
    let body = &text[start..end];
    for banned in ["write_project(", "apply_clip_drag(", "move_track("] {
        let hit = body
            .lines()
            .find(|line| !line.trim_start().starts_with("//") && line.contains(banned));
        assert!(
            hit.is_none(),
            "画轨道的循环里不许改工程（{banned}），该等循环结束再落：{hit:?}"
        );
    }
}

/// 当前状态文档不许再提已删除的入口：维护者会照着文档把入口加回来。
///
/// `BASELINE_PLAN.md` 的历史基线段和 `devlog.md` 是记录，不在检查范围内。
#[test]
fn current_docs_do_not_name_deleted_entries() {
    let root = crate_dir().join("../..");
    for doc in ["README.md", "AGENTS.md"] {
        let path = root.join(doc);
        let text = fs::read_to_string(&path).unwrap_or_else(|err| panic!("读 {doc}: {err}"));
        let hits: Vec<_> = text
            .lines()
            .filter(|line| line.contains("rebuild_audio"))
            .collect();
        assert!(
            hits.is_empty(),
            "{doc} 还引用已删除的 rebuild_audio（重建走 request_audio_rebuild / flush_audio）：{hits:#?}"
        );
    }
}

#[test]
fn undo_is_pushed_only_by_session() {
    let mut hits = Vec::new();
    for (path, text) in sources() {
        for line in code_lines(&text) {
            if line.contains("push_undo(") {
                hits.push(format!("{}: {}", rel(&path), line.trim()));
            }
        }
    }
    assert!(hits.is_empty(), "撤销层只能由 Session 产生：{hits:#?}");
}

/// 速度表只能经 `edit::project::*` 改，UI 不许自己动 `TempoMap`。
///
/// `write_tempo_point` 是继 `session.apply` / `write_project` 之后的第三个写入口，
/// 它内部也必须落到 `edit::project::set_tempo_point_at`。这条测试是防止出现第四条：
/// 新增写入口时，文档和 grep 会一起提醒维护者。
#[test]
fn ui_never_writes_the_tempo_map_directly() {
    let mut hits = Vec::new();
    for (path, text) in sources() {
        let file = rel(&path);
        if !file.starts_with("src/ui/") {
            continue;
        }
        for line in code_lines(&text) {
            for pattern in [
                ".tempo.set_point(",
                ".tempo.set_points(",
                ".tempo.set_curve(",
                ".tempo.insert(",
                ".tempo.remove(",
            ] {
                if line.contains(pattern) {
                    hits.push(format!("{file}: {}", line.trim()));
                }
            }
        }
    }
    assert!(
        hits.is_empty(),
        "速度表只能经 edit::project + session.apply/write_project 改：{hits:#?}"
    );
}

/// 弹层（顶栏菜单、右键菜单、下拉框）只能有一套画法：`src/ui/menu.rs`。
///
/// 之前顶栏菜单是手画的，右键菜单和下拉框直接塞 egui 的 `Popup` / `ComboBox`，
/// 同一个程序里长了两种弹层。新加菜单请用 `menu::item` / `menu::check` /
/// `menu::separator`，面板和位置分别交给 `menu::frame()` / `menu::dropdown()` /
/// `menu::context()`；不要在调用点自己搭一层默认皮肤。
#[test]
fn popups_are_drawn_in_one_place() {
    const ALLOWED: &str = "src/ui/menu.rs";
    let mut hits = Vec::new();
    for (path, text) in sources() {
        let file = rel(&path);
        if file.ends_with(ALLOWED) {
            continue;
        }
        for (n, line) in text.lines().enumerate() {
            if line.trim_start().starts_with("//") {
                continue;
            }
            for pattern in [
                "egui::Popup::",
                "Popup::menu(",
                "Popup::context_menu(",
                "ComboBox::",
                "selectable_label(",
                "ui.button(",
                "ui.separator(",
                "ui.weak(",
            ] {
                if line.contains(pattern) {
                    hits.push(format!("{file}:{}: {}", n + 1, pattern));
                }
            }
        }
    }
    assert!(
        hits.is_empty(),
        "弹层是 ui::menu 的唯一一套画法，别在调用点另搭：\n{}",
        hits.join("\n")
    );
}

#[test]
fn agent_api_is_independent_of_transport_and_ui() {
    let mut hits = Vec::new();
    for (path, text) in sources() {
        let file = rel(&path);
        if !file.starts_with("src/api/") {
            continue;
        }
        for line in code_lines(&text) {
            for banned in ["rmcp", "egui", "tokio"] {
                if line.contains(banned) {
                    hits.push(format!("{file}: {}", line.trim()));
                }
            }
        }
    }
    assert!(
        hits.is_empty(),
        "api/ 不得依赖 MCP runtime 或 UI：{hits:#?}"
    );
}

#[test]
fn mcp_is_a_thin_adapter_and_never_prints_to_stdout() {
    let mut hits = Vec::new();
    for (path, text) in sources() {
        let file = rel(&path);
        let is_mcp = file.starts_with("src/mcp/");
        let is_api = file.starts_with("src/api/");
        if !is_mcp && !is_api {
            continue;
        }
        for line in code_lines(&text) {
            for banned in ["println!", "print!("] {
                if line.contains(banned) {
                    hits.push(format!("{file}: {}", line.trim()));
                }
            }
            // P1 的 api/ 会获得事务写入口；这里只限制当前 mcp/ 适配层，
            // 但两条 stdio 可达路径都永远不许直接写 stdout。
            if is_mcp && line.contains("project_mut") {
                hits.push(format!("{file}: {}", line.trim()));
            }
        }
    }
    assert!(
        hits.is_empty(),
        "mcp/ 只能转交 ApiRequest，api/+mcp/ 都不得写 stdout：{hits:#?}"
    );
}

#[test]
fn gui_does_not_speak_mcp_or_host_a_tokio_runtime() {
    let mut hits = Vec::new();
    for (path, text) in sources() {
        let file = rel(&path);
        if !file.starts_with("src/ui/") {
            continue;
        }
        for line in code_lines(&text) {
            if line.contains("rmcp") || line.contains("tokio") {
                hits.push(format!("{file}: {}", line.trim()));
            }
        }
    }
    assert!(
        hits.is_empty(),
        "GUI attach 未来只能走同步内部 JSON worker：{hits:#?}"
    );
}

#[test]
fn agent_commands_stay_inside_document_and_domain_transactions() {
    let mut hits = Vec::new();
    for (path, text) in sources() {
        let file = rel(&path);
        if file.starts_with("src/api/commands/") {
            for line in code_lines(&text) {
                for banned in [
                    "project_mut",
                    ".session",
                    "std::mem::replace",
                    ".clips.push",
                    ".notes.push",
                    ".performance =",
                    ".length =",
                ] {
                    if line.contains(banned) {
                        hits.push(format!("{file}: {}", line.trim()));
                    }
                }
            }
        }
        if file == "src/api/document.rs" {
            assert!(
                text.contains(".apply_labelled("),
                "FileDocument 的 Agent 写入必须走 Session::apply_labelled"
            );
        }
        if file.starts_with("src/") {
            for line in code_lines(&text) {
                if line.contains("set_next_label") {
                    hits.push(format!("{file}: 禁止残留式标签状态：{}", line.trim()));
                }
            }
        }
    }
    assert!(
        hits.is_empty(),
        "Agent command 只能在 Document 工作副本中调用领域函数：{hits:#?}"
    );
}
