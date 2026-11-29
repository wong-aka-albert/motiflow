//! 架构不变量：把 `docs/BASELINE_PLAN.md` 附录 E 的 grep 指标固定成测试。
//!
//! 这些不是行为测试，扫描的是源码文本；放在 `tests/` 里是为了跟
//! `cargo test --workspace` 一起跑，不靠人记得手工 grep。
//!
//! 维护方式：允许出现的地方只有一处，加新文件不需要改这里；
//! 如果某条断言开始失败，先想清楚是不是真的又开了第二个入口。
//!
//! **扫描三个 crate**：应用服务（`api/`、`edit/`、`session`、音频控制、工程文件）
//! 在 `motiflow-workspace`，界面（自绘 UI、测试台、系统文件对话框）在
//! `motiflow-ui`，二进制只剩 CLI/MCP/`--audio-host`/GUI 组装。所以 [`sources`]
//! 同时读三个 `src`。断言里的路径统一写成 **包内相对路径**（`src/api/mod.rs`、
//! `src/arrange.rs`），同一条约束不用按 crate 分叉；报错信息带 crate 名，一眼能
//! 看出问题在哪一边。UI 的约束（唯一菜单画法、轨道循环不写工程、`install_audio`
//! 下发全部设置、GUI 不碰 rmcp/tokio）现在扫的是 **`motiflow-ui`**：`motiflow-app`
//! 里已经没有 `src/ui/` 了，只按旧路径断言会变成「一个文件都没扫到」的假绿。
//!
//! 扫哪个目录由**运行时**决定（见 [`crate_dir`]），不用 `CARGO_MANIFEST_DIR`：
//! 那是编译期常量，而这个测试文件不依赖任何 crate，`src/` 改了它也不会重编。
//! 共享 `target/` 的临时 worktree 编过一次之后，二进制里的路径就指着那个
//! 已经删掉的目录，扫描结果永远是 0 个文件——报出来的是「`Engine::new`
//! 一个调用点都没有」，跟真正想查的东西毫无关系。`motiflow-workspace` 和
//! `motiflow-ui` 的包根从同一个运行时根推出来（`../motiflow-*`），跟着一起免疫。

use std::fs;
use std::path::{Path, PathBuf};

/// 主程序 crate 的包名，只用于报错定位。
const APP: &str = "motiflow-app";
/// 应用服务 crate 的包名，只用于报错定位。
const WORKSPACE: &str = "motiflow-workspace";
/// 界面 crate 的包名（eframe/egui 自绘 UI + 测试台 + 系统文件对话框）。
const UI: &str = "motiflow-ui";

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

/// 应用服务 crate 的包根：`motiflow-app` 的兄弟目录。
///
/// 特意从 [`crate_dir`] 推出来而不是另写一份 `current_dir` 判断：优先级和兜底
/// 完全一致，共享 `target/` 那些坑不用修两遍。
fn workspace_dir() -> PathBuf {
    crate_dir().join("../motiflow-workspace")
}

/// 界面 crate 的包根：同样是 `motiflow-app` 的兄弟目录。
fn ui_dir() -> PathBuf {
    crate_dir().join("../motiflow-ui")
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

/// 一个源文件：来自哪个 crate、包内相对路径、文本。
struct SourceFile {
    /// 来源 crate 的包名（`motiflow-app` / `motiflow-workspace`）。
    krate: &'static str,
    /// 包内相对路径（`src/api/mod.rs`），断言用它做目录前缀匹配。
    rel: String,
    text: String,
}

impl SourceFile {
    /// 报错用的位置：`motiflow-workspace:src/api/mod.rs: 那行代码`。
    fn at(&self, line: &str) -> String {
        format!("{}:{}: {}", self.krate, self.rel, line.trim())
    }
}

fn collect(krate: &'static str, root: &Path, out: &mut Vec<SourceFile>) {
    let mut files = Vec::new();
    source_files(&root.join("src"), &mut files);
    files.sort();
    for path in files {
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .display()
            .to_string()
            .replace('\\', "/");
        let text = fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("读 {} 失败：{err}", path.display()));
        out.push(SourceFile { krate, rel, text });
    }
}

fn sources() -> Vec<SourceFile> {
    let mut out = Vec::new();
    collect(APP, &crate_dir(), &mut out);
    collect(WORKSPACE, &workspace_dir(), &mut out);
    collect(UI, &ui_dir(), &mut out);
    assert!(
        !out.is_empty(),
        "一个源文件都没扫到：扫描根不对（见 crate_dir / workspace_dir / ui_dir）"
    );
    out
}

/// 源码行（去掉整行注释）：注释里提到某个符号不算调用点。
fn code_lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
}

/// 扫到的源码必须真的覆盖三个 crate。
///
/// 这条给上面所有 `sources()` 断言兜底：crate 再搬家时如果忘了改扫描根，
/// 「只有一个调用点」会悄悄变成「一个都没扫到」，或者更糟——只扫到一半却当成全部。
/// 每个 crate 都钉一个**只有搬家才会消失**的锚点文件；`motiflow-ui` 的
/// `src/lib.rs`（旧 `ui/mod.rs`）、`src/arrange.rs`（轨道循环断言所在）、
/// `src/menu.rs`（唯一弹层画法）和 `src/state.rs` / `src/view_state.rs`（`App`
/// 的运行状态/视图状态两半）必须在扫描范围里，否则 UI 那几条断言会变成空转。
#[test]
fn all_three_crates_are_scanned() {
    let files = sources();
    for (krate, anchor) in [
        (APP, "src/main.rs"),
        (APP, "src/mcp/registry.rs"),
        (WORKSPACE, "src/session.rs"),
        (WORKSPACE, "src/audio_controller.rs"),
        (WORKSPACE, "src/api/mod.rs"),
        (WORKSPACE, "src/project_metrics.rs"),
        (UI, "src/lib.rs"),
        (UI, "src/state.rs"),
        (UI, "src/view_state.rs"),
        (UI, "src/arrange.rs"),
        (UI, "src/menu.rs"),
        (UI, "src/dialogs.rs"),
    ] {
        assert!(
            files
                .iter()
                .any(|file| file.krate == krate && file.rel == anchor),
            "扫描不到 {krate}/{anchor}：架构测试的扫描根要跟着 crate 搬家一起改"
        );
    }
}

#[test]
fn the_engine_is_created_in_one_place() {
    let mut sites = Vec::new();
    for file in sources() {
        for line in code_lines(&file.text) {
            if line.contains("Engine::new(") {
                sites.push(file.at(line));
            }
        }
    }
    assert_eq!(
        sites.len(),
        1,
        "Engine::new 只允许一个调用点（audio_controller::open_engine）：{sites:#?}"
    );
    assert!(
        sites[0].starts_with("motiflow-workspace:src/audio_controller.rs:"),
        "调用点必须在 motiflow-workspace 的 audio_controller.rs：{}",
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
    let path = ui_dir().join("src/lib.rs");
    let text = fs::read_to_string(&path).expect("读 motiflow-ui/src/lib.rs");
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
    for file in sources() {
        for line in file.text.lines() {
            if line.contains("rebuild_audio") {
                hits.push(file.at(line));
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
    for file in sources() {
        // UI 的代码现在整个住在 `motiflow-ui`：按 crate 过滤，路径前缀不再成立。
        if file.krate != UI {
            continue;
        }
        for line in code_lines(&file.text) {
            for pattern in ["track.clips.push(", "clip.notes.push("] {
                if line.contains(pattern) {
                    hits.push(file.at(line));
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
    let path = ui_dir().join("src/arrange.rs");
    let text = fs::read_to_string(&path).expect("读 motiflow-ui/src/arrange.rs");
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
    for file in sources() {
        for line in code_lines(&file.text) {
            if line.contains("push_undo(") {
                hits.push(file.at(line));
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
    for file in sources() {
        if file.krate != UI {
            continue;
        }
        for line in code_lines(&file.text) {
            for pattern in [
                ".tempo.set_point(",
                ".tempo.set_points(",
                ".tempo.set_curve(",
                ".tempo.insert(",
                ".tempo.remove(",
            ] {
                if line.contains(pattern) {
                    hits.push(file.at(line));
                }
            }
        }
    }
    assert!(
        hits.is_empty(),
        "速度表只能经 edit::project + session.apply/write_project 改：{hits:#?}"
    );
}

/// 弹层（顶栏菜单、右键菜单、下拉框）只能有一套画法：`motiflow-ui/src/menu.rs`。
///
/// 之前顶栏菜单是手画的，右键菜单和下拉框直接塞 egui 的 `Popup` / `ComboBox`，
/// 同一个程序里长了两种弹层。新加菜单请用 `menu::item` / `menu::check` /
/// `menu::separator`，面板和位置分别交给 `menu::frame()` / `menu::dropdown()` /
/// `menu::context()`；不要在调用点自己搭一层默认皮肤。
#[test]
fn popups_are_drawn_in_one_place() {
    /// 唯一允许画弹层的文件（包内相对路径）。搬 crate 时这条路径必须跟着改：
    /// 写错文件名不会报错，只会变成「谁都能画弹层」的假绿，所以下面还断言它真的扫到了。
    const ALLOWED: &str = "src/menu.rs";
    let files = sources();
    assert!(
        files
            .iter()
            .any(|file| file.krate == UI && file.rel.ends_with(ALLOWED)),
        "扫不到 `{UI}/{ALLOWED}`：唯一弹层画法的白名单路径不对，这条断言会永远通过"
    );
    let mut hits = Vec::new();
    for file in files {
        if file.krate == UI && file.rel.ends_with(ALLOWED) {
            continue;
        }
        for (n, line) in file.text.lines().enumerate() {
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
                    hits.push(format!("{}:{}: {}", file.rel, n + 1, pattern));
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
    for file in sources() {
        // `api/` 只在应用服务 crate 里；加上 crate 判断，别让别处的同名目录混进来。
        if file.krate != WORKSPACE || !file.rel.starts_with("src/api/") {
            continue;
        }
        for line in code_lines(&file.text) {
            for banned in ["rmcp", "egui", "tokio"] {
                if line.contains(banned) {
                    hits.push(file.at(line));
                }
            }
        }
    }
    assert!(
        hits.is_empty(),
        "api/ 不得依赖 MCP runtime 或 UI：{hits:#?}"
    );
}

/// 应用服务 crate 不许把 UI 运行时或 MCP 传输层拖进来。
///
/// 抽出 `motiflow-workspace` 的意义就是「没有画面也能跑」：`eframe`/`egui`/`rfd`
/// 属于 `motiflow-ui`，`rmcp`/`tokio` 只属于二进制的 MCP 传输层。这条同时查**依赖表**
/// （Cargo.toml 的键，连 `motiflow-ui` 本身也不许出现）和**源码**：从别的路径间接
/// 拿到 egui 也是同样的架构倒退。
#[test]
fn workspace_crate_has_no_ui_or_transport_runtime() {
    const BANNED: [&str; 5] = ["eframe", "egui", "rfd", "rmcp", "tokio"];
    // 依赖表额外禁 `motiflow-ui`：UI crate 依赖 workspace，反向依赖会成环，
    // 也会让「命令行没有画面」这条硬约束直接失效。
    const BANNED_DEPS: [&str; 6] = ["eframe", "egui", "rfd", "rmcp", "tokio", "motiflow-ui"];

    let manifest = fs::read_to_string(workspace_dir().join("Cargo.toml"))
        .expect("读 motiflow-workspace/Cargo.toml");
    for line in manifest.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        // 两种写法都要看住：`egui = { ... }` 这种行内依赖，和
        // `[dependencies.egui]` 这种分段表头（表头只看 `.` 之后的部分，
        // `[features]` 这类普通表头不会误伤）。
        let keys: Vec<&str> = if let Some(header) = line.strip_prefix('[') {
            header
                .trim_end_matches(']')
                .split_once('.')
                .map(|(_, name)| vec![name.trim()])
                .unwrap_or_default()
        } else {
            // 依赖行的键：`serde = ...` / `motiflow-audio.workspace = true` 都取第一段。
            vec![line.split(['=', '.']).next().unwrap_or_default().trim()]
        };
        for name in keys {
            assert!(
                !BANNED_DEPS.contains(&name),
                "motiflow-workspace 不该依赖 {name}：UI/传输运行时只属于 motiflow-ui / motiflow-app"
            );
        }
    }

    let mut hits = Vec::new();
    for file in sources() {
        if file.krate != WORKSPACE {
            continue;
        }
        for line in code_lines(&file.text) {
            for banned in BANNED {
                if line.contains(banned) {
                    hits.push(file.at(line));
                }
            }
        }
    }
    assert!(
        hits.is_empty(),
        "motiflow-workspace 的源码不得提起 UI/MCP 运行时：{hits:#?}"
    );
}

/// 二进制身份、默认 feature 和 gui 的可选性不能漂。
///
/// `motiflow-app` 的包名、`motiflow` 的 bin 名、默认 `vst3` 是发布脚本、便携包
/// 和用户命令行依赖的契约；**默认开 GUI** 也是（双击 exe 就要有窗口）。
/// 同时钉住 `gui` feature 的形状：`eframe`/`rfd`/`motiflow-ui` 必须是可选依赖、
/// 只能经由 `gui` 打开，否则 `cargo check -p motiflow-app --no-default-features`
/// 会把界面拖进无界面的依赖树。
#[test]
fn the_app_keeps_its_package_bin_and_default_features() {
    let manifest =
        fs::read_to_string(crate_dir().join("Cargo.toml")).expect("读 motiflow-app/Cargo.toml");
    for expected in [
        "name = \"motiflow-app\"",
        "name = \"motiflow\"",
        "path = \"src/main.rs\"",
        "default = [\"vst3\", \"gui\"]",
    ] {
        assert!(
            manifest.contains(expected),
            "motiflow-app/Cargo.toml 缺少 {expected}：包名、bin 名和默认 feature 是外部契约"
        );
    }
    let vst3 = manifest
        .lines()
        .find(|line| line.trim_start().starts_with("vst3 ="))
        .expect("找不到 vst3 feature");
    for forwarded in [
        "motiflow-audio/vst3",
        "motiflow-workspace/vst3",
        // 可选 UI 也要转发：否则默认 GUI 构建里的 UI 拿不到音频层的 `vst3`。
        "motiflow-ui?/vst3",
    ] {
        assert!(
            vst3.contains(forwarded),
            "默认 vst3 行为必须穿过 {forwarded} 才能到达音频层：{vst3}"
        );
    }

    // `gui` feature 的内容：UI crate + eframe + rfd，三个都是 `dep:` 形式。
    let gui = manifest
        .lines()
        .find(|line| line.trim_start().starts_with("gui ="))
        .expect("找不到 gui feature");
    for required in ["dep:motiflow-ui", "dep:eframe", "dep:rfd"] {
        assert!(
            gui.contains(required),
            "gui feature 必须打开 {required}（无界面构建不许带这三个依赖）：{gui}"
        );
    }

    // 三个依赖本身必须是 optional：写成普通依赖的话 `--no-default-features` 也照样编。
    for dep in ["motiflow-ui", "eframe", "rfd"] {
        let line = manifest
            .lines()
            .find(|line| {
                let line = line.trim_start();
                line.starts_with(&format!("{dep} =")) || line.starts_with(&format!("{dep}."))
            })
            .unwrap_or_else(|| panic!("motiflow-app/Cargo.toml 里找不到依赖 {dep}"));
        assert!(
            line.contains("optional = true"),
            "motiflow-app 的 {dep} 必须 optional = true（只能经 gui feature 打开）：{line}"
        );
    }
}

/// 搬走的模块不许在 app 里留第二份实现，UI 也不许留在 app。
///
/// 这条钉住两次抽取的落点：应用服务只允许在 `motiflow-workspace/src`，界面
/// （含系统文件对话框）只允许在 `motiflow-ui/src`，app 侧只剩 CLI、MCP 传输层、
/// `--audio-host` 子进程和 GUI 组装。要搬回来请连这条一起改，并且先想清楚
/// `Engine::new`/`Session` 这些单入口约束还成不成立。
#[test]
fn moved_modules_live_only_in_the_workspace_crate() {
    const MOVED: [&str; 15] = [
        "api",
        "audio_client.rs",
        "audio_controller.rs",
        "audio_loader.rs",
        "demo.rs",
        "edit",
        "export_job.rs",
        "gain.rs",
        "library.rs",
        "midi.rs",
        "project_bundle.rs",
        "refs.rs",
        "session.rs",
        "settings_controller.rs",
        "storage.rs",
    ];
    let app_src = crate_dir().join("src");
    let workspace_src = workspace_dir().join("src");
    for name in MOVED {
        assert!(
            !app_src.join(name).exists(),
            "motiflow-app/src/{name} 是搬走模块的旧位置；实现只能有一份"
        );
        assert!(
            workspace_src.join(name).exists(),
            "motiflow-workspace/src/{name} 不见了：搬走的模块必须留在应用服务 crate"
        );
    }

    // 界面和系统文件对话框：只允许在 motiflow-ui。
    const MOVED_TO_UI: [&str; 2] = ["ui", "dialogs.rs"];
    let ui_src = ui_dir().join("src");
    for name in MOVED_TO_UI {
        assert!(
            !app_src.join(name).exists(),
            "motiflow-app/src/{name} 是界面的旧位置；UI 只能有一份实现（motiflow-ui）"
        );
    }
    for kept in [
        "lib.rs",
        "state.rs",
        "view_state.rs",
        "arrange.rs",
        "menu.rs",
        "dialogs.rs",
    ] {
        assert!(
            ui_src.join(kept).exists(),
            "motiflow-ui/src/{kept} 不见了：界面（含 rfd 文件对话框、`App` 的状态两半）\
             必须留在 UI crate"
        );
    }
    // app 里不许再有 `mod ui;` / `mod dialogs;` 这类本地模块声明：
    // 有声明就说明有人把界面又接回二进制了。
    let main_rs = fs::read_to_string(app_src.join("main.rs")).expect("读 motiflow-app/src/main.rs");
    let main_code: Vec<&str> = code_lines(&main_rs).collect();
    for banned in ["mod ui;", "mod dialogs;", "use motiflow_workspace::{"] {
        let hit = main_code.iter().find(|line| line.contains(banned));
        assert!(
            hit.is_none(),
            "motiflow-app/src/main.rs 里还有 `{banned}`：界面属于 motiflow-ui，\
             应用服务一律写全路径 motiflow_workspace::…（{hit:?}）"
        );
    }
    // 二进制只经 `motiflow_ui::App` 的构造/打开工程两个入口拿界面。
    for required in ["motiflow_ui::App::new(", ".open_project("] {
        assert!(
            main_rs.contains(required),
            "motiflow-app/src/main.rs 缺少 GUI 入口 {required}：二进制只该用 App::new + open_project"
        );
    }
}

#[test]
fn mcp_is_a_thin_adapter_and_never_prints_to_stdout() {
    let mut hits = Vec::new();
    for file in sources() {
        let is_mcp = file.rel.starts_with("src/mcp/");
        let is_api = file.rel.starts_with("src/api/");
        if !is_mcp && !is_api {
            continue;
        }
        for line in code_lines(&file.text) {
            for banned in ["println!", "print!("] {
                if line.contains(banned) {
                    hits.push(file.at(line));
                }
            }
            // P1 的 api/ 会获得事务写入口；这里只限制当前 mcp/ 适配层，
            // 但两条 stdio 可达路径都永远不许直接写 stdout。
            if is_mcp && line.contains("project_mut") {
                hits.push(file.at(line));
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
    for file in sources() {
        // 界面住在 `motiflow-ui`：旧路径 `src/ui/` 已经不存在，漏改就是空转通过。
        if file.krate != UI {
            continue;
        }
        for line in code_lines(&file.text) {
            if line.contains("rmcp") || line.contains("tokio") {
                hits.push(file.at(line));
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
    let files = sources();
    let mut hits = Vec::new();
    for file in &files {
        if file.rel.starts_with("src/api/commands/") {
            for line in code_lines(&file.text) {
                for banned in [
                    "project_mut",
                    ".session",
                    "std::mem::replace",
                    ".clips.push",
                    ".notes.push",
                    ".performance =",
                    ".length =",
                    // 工程级属性只能经 edit::project 的纯函数改；Agent command
                    // 直接赋字段会把领域校验拆成第二份实现。
                    ".meter =",
                    ".loop_range =",
                ] {
                    if line.contains(banned) {
                        hits.push(file.at(line));
                    }
                }
            }
        }
        if file.rel == "src/api/document.rs" {
            assert!(
                file.text.contains(".apply_labelled("),
                "FileDocument 的 Agent 写入必须走 Session::apply_labelled"
            );
        }
        for line in code_lines(&file.text) {
            if line.contains("set_next_label") {
                hits.push(format!("{}: 禁止残留式标签状态", file.at(line)));
            }
        }
    }
    assert!(
        hits.is_empty(),
        "Agent command 只能在 Document 工作副本中调用领域函数：{hits:#?}"
    );

    // 正锚点：领域函数必须真的存在，且 Agent command 确实在调用它们。
    // 少了这一半，上面的反锚点会变成「扫描规则写错也全绿」。
    let edit_project = files
        .iter()
        .find(|file| file.krate == WORKSPACE && file.rel == "src/edit/project.rs")
        .expect("找不到 src/edit/project.rs：扫描根不对");
    for function in [
        "pub fn meter_map_from_points",
        "pub fn set_time_signature_points",
        "pub fn normalize_tempo_points",
        "pub fn set_tempo_points",
        "pub fn set_loop_range",
    ] {
        assert!(
            edit_project.text.contains(function),
            "领域函数 {function} 缺失：拍号/速度/循环反锚点会假绿"
        );
    }
    let agent_project = files
        .iter()
        .find(|file| file.krate == WORKSPACE && file.rel == "src/api/commands/project.rs")
        .expect("找不到 src/api/commands/project.rs：扫描根不对");
    for call in [
        "edit::project::meter_map_from_points(",
        "edit::project::set_time_signature_points(",
        "edit::project::normalize_tempo_points(",
        "edit::project::set_tempo_points(",
        "edit::project::set_loop_range(",
    ] {
        assert!(
            agent_project.text.contains(call),
            "Agent command 没有走领域函数 {call}：字段规则可能又长回来了"
        );
    }
}

/// 自绘界面只在 `motiflow-ui`：别处的源码不许出现 egui 的绘制类型。
///
/// 二进制只负责「开窗 + 把 `App` 塞进去」，所以 `eframe::NativeOptions` /
/// `rfd::MessageDialog` 这类组装/兜底调用可以留在 `main.rs`；但**像素**必须在
/// UI crate 里画。这条同时钉正向锚点：`motiflow-ui` 里扫不到 `Painter`，
/// 说明扫描根写错了，「别处没有 Painter」也就跟着变成假绿。
#[test]
fn ui_drawing_lives_only_in_the_ui_crate() {
    const DRAW: [&str; 4] = ["Painter", "egui::Ui", "egui::Response", "egui::Color32"];
    let files = sources();
    let ui_painters = files
        .iter()
        .filter(|file| file.krate == UI)
        .flat_map(|file| code_lines(&file.text))
        .filter(|line| line.contains("Painter"))
        .count();
    assert!(
        ui_painters > 0,
        "motiflow-ui 里一个 Painter 都没有：扫描根不对，这条断言会永远通过"
    );

    let mut hits = Vec::new();
    for file in files {
        if file.krate == UI {
            continue;
        }
        for line in code_lines(&file.text) {
            for token in DRAW {
                if line.contains(token) {
                    hits.push(file.at(line));
                }
            }
        }
    }
    assert!(
        hits.is_empty(),
        "自绘界面只能住在 motiflow-ui（motiflow-workspace 也不许出现 egui 绘制类型）：{hits:#?}"
    );
}

/// 二进制碰 GUI 的三样东西只许留在 `main.rs`，并且两个 `run_gui` 分支都要在。
///
/// `--no-default-features` 必须能编：`gui` 关掉时 `eframe`/`rfd`/`motiflow_ui`
/// 根本不在依赖树里，所以它们的调用点只能写在 `#[cfg(feature = "gui")]` 里，
/// 无界面分支要明确报错（不能静默退出）。真正的证明是
/// `cargo check -p motiflow-app --no-default-features`；这里钉源码结构，
/// 让「顺手在 mcp/ 或 audio_host.rs 里用一下 rfd」这种漂移在测试里就露出来。
#[test]
fn gui_only_code_is_behind_the_gui_feature() {
    let files = sources();
    let mut hits = Vec::new();
    for file in &files {
        if file.krate != APP {
            continue;
        }
        for line in code_lines(&file.text) {
            for token in ["eframe::", "rfd::", "motiflow_ui::"] {
                if line.contains(token) {
                    hits.push(file.at(line));
                }
            }
        }
    }
    assert!(
        hits.iter()
            .all(|hit| hit.starts_with("motiflow-app:src/main.rs:")),
        "eframe/rfd/motiflow_ui 只许在 main.rs 的 gui 门后出现：{hits:#?}"
    );
    assert!(
        !hits.is_empty(),
        "app 源码里一处 eframe/rfd/motiflow_ui 都没有：GUI 入口不见了（或者扫描根不对）"
    );

    let main_rs = fs::read_to_string(crate_dir().join("src/main.rs")).expect("读 main.rs");
    // 统一换行再匹配：下面两个锚点按 `\n` 写，Windows 上重新 checkout 后
    // 工作树可能是 CRLF，不归一化这条断言会因为换行符而假失败（同第 931 行的读法）。
    let main_rs = main_rs.replace("\r\n", "\n");
    for anchor in [
        "#[cfg(feature = \"gui\")]\nfn run_gui(",
        "#[cfg(not(feature = \"gui\"))]\nfn run_gui(",
    ] {
        assert!(
            main_rs.contains(anchor),
            "main.rs 缺少 run_gui 的 feature 分支 `{anchor}`：\
             无界面构建要么编不过，要么双击直接静默退出"
        );
    }
}

/// 二进制不许反向依赖 UI 的数据 helper。
///
/// `print_project` 曾经调 `ui::data::project_bars`，逼着 crate 根反向依赖界面。
/// 这条钉住修法：小节换算是纯工程计算，住在 `motiflow-workspace::project_metrics`
/// （不许引用 egui/eframe/rfd），二进制的摘要调它，UI 复用同一份实现。
#[test]
fn project_metrics_live_in_the_workspace_crate() {
    let main_rs = fs::read_to_string(crate_dir().join("src/main.rs")).expect("读 main.rs");
    assert!(
        main_rs.contains("motiflow_workspace::project_metrics::project_bars("),
        "命令行摘要必须走 motiflow_workspace::project_metrics::project_bars"
    );
    assert!(
        !main_rs.contains("motiflow_ui::data"),
        "二进制不许为了打印摘要去调 UI 的数据 helper"
    );

    let metrics = fs::read_to_string(workspace_dir().join("src/project_metrics.rs"))
        .expect("读 motiflow-workspace/src/project_metrics.rs");
    for required in [
        "pub fn project_bars",
        "pub fn tick_to_bars",
        "pub fn view_bars",
    ] {
        assert!(
            metrics.contains(required),
            "project_metrics 缺少 {required}：命令行和 UI 要复用同一份小节换算"
        );
    }
    for banned in ["eframe", "egui", "rfd"] {
        assert!(
            !metrics.contains(banned),
            "project_metrics 里出现了 {banned}：纯工程计算不许拖 UI 依赖"
        );
    }
}

/// 源码里 `owner.field` 的命中数（先把空白全部去掉，跨行链式访问也逃不掉）。
///
/// 前后紧邻标识符字符的不算：`someapp.audio` 是别的类型，`self.audio_loader`
/// 也不是 `self.audio`。这样 `self.state.audio` 不会被误判成裸访问。
fn bare_field_hits(text: &str, owner: &str, field: &str) -> usize {
    let squashed: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
    let needle: Vec<char> = format!("{owner}.{field}").chars().collect();
    let mut hits = 0;
    for index in 0..squashed
        .len()
        .saturating_sub(needle.len().saturating_sub(1))
    {
        if squashed.get(index..index + needle.len()) != Some(needle.as_slice()) {
            continue;
        }
        let ident = |c: Option<&char>| c.is_some_and(|c| c.is_alphanumeric() || *c == '_');
        if ident(index.checked_sub(1).and_then(|i| squashed.get(i)))
            || ident(squashed.get(index + needle.len()))
        {
            continue;
        }
        hits += 1;
    }
    hits
}

/// 取 `head` 那一行到下一个顶格 `}` 之间的正文（含 `head` 行）。
fn block_body<'a>(text: &'a str, head: &str) -> &'a str {
    let start = text
        .find(head)
        .unwrap_or_else(|| panic!("找不到 `{head}`：源码结构变了，这条断言要跟着改"));
    let rest = &text[start..];
    let end = rest
        .find("\n}\n")
        .unwrap_or_else(|| panic!("`{head}` 没有顶格结尾"));
    &rest[..end]
}

/// 哪些字节属于「代码」（不在注释、字符串或字符字面量里）。
///
/// 只用来数大括号，所以不需要完整的 Rust 词法：注释（`//`、可嵌套的 `/* */`）、
/// 字符串（含 `r"…"` / `r#"…"#`）、字符字面量（`'}'`）里的括号必须屏蔽掉，
/// 其余一律按代码算。生命周期 `'a` 不是字符字面量，不能把后面的代码吞进「字面量」。
fn code_mask(text: &str) -> Vec<bool> {
    use State::{Block, Char, Code, Line, Str};
    /// 词法状态：注释/字符串/字符字面量里的大括号不算嵌套深度。
    #[derive(Clone, Copy)]
    enum State {
        Code,
        Line,
        Block(usize),
        Str,
        Char,
    }

    let bytes = text.as_bytes();
    let mut mask = vec![false; bytes.len()];
    let mut state = Code;
    let mut index = 0;
    while index < bytes.len() {
        match state {
            Code => match bytes[index] {
                b'/' if bytes.get(index + 1) == Some(&b'/') => {
                    state = Line;
                    index += 2;
                }
                b'/' if bytes.get(index + 1) == Some(&b'*') => {
                    state = Block(1);
                    index += 2;
                }
                b'"' => {
                    state = Str;
                    index += 1;
                }
                b'\'' => {
                    // `'{'` / `'\n'` 是字符字面量，`'a`（生命周期）不是：
                    // 前者一定在第三个字节上闭合，后者不会。
                    if bytes.get(index + 1) == Some(&b'\\') || bytes.get(index + 2) == Some(&b'\'')
                    {
                        state = Char;
                    } else {
                        mask[index] = true;
                    }
                    index += 1;
                }
                b'r' => {
                    // 原始字符串 `r"…"` / `r#"…"#`：数井号定结尾。`r#fn` 这类
                    // 原始标识符后面不是引号，按代码处理。
                    let mut hashes = 0;
                    let mut cursor = index + 1;
                    while bytes.get(cursor) == Some(&b'#') {
                        hashes += 1;
                        cursor += 1;
                    }
                    if bytes.get(cursor) == Some(&b'"') {
                        let terminator = format!("\"{}", "#".repeat(hashes));
                        let body = &text[cursor + 1..];
                        index = body
                            .find(&terminator)
                            .map_or(text.len(), |at| cursor + 1 + at + terminator.len());
                    } else {
                        mask[index] = true;
                        index += 1;
                    }
                }
                _ => {
                    mask[index] = true;
                    index += 1;
                }
            },
            Line => {
                if bytes[index] == b'\n' {
                    state = Code;
                }
                index += 1;
            }
            Block(depth) => {
                if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'*') {
                    state = Block(depth + 1);
                    index += 2;
                } else if bytes[index] == b'*' && bytes.get(index + 1) == Some(&b'/') {
                    state = if depth == 1 { Code } else { Block(depth - 1) };
                    index += 2;
                } else {
                    index += 1;
                }
            }
            Str => match bytes[index] {
                b'\\' => index += 2,
                b'"' => {
                    state = Code;
                    index += 1;
                }
                _ => index += 1,
            },
            Char => {
                if bytes[index] == b'\\' {
                    index += 2;
                } else if bytes[index] == b'\'' {
                    state = Code;
                    index += 1;
                } else {
                    index += 1;
                }
            }
        }
    }
    mask
}

/// 取 `text` 里**所有**以 `head` 开头的块的正文：从 `head` 到配对 `}`（含首尾）。
///
/// 同一个头可能有好几块（`lib.rs` 就有两个 `impl App {`，另有一个
/// `impl eframe::App for App {`），只取 `find` 到的第一块，后面的块就变成
/// 「没扫到 = 没裸字段」的假绿。结尾靠大括号深度配对，不靠行号或「顶格 `}`」：
/// 块里嵌着 `match`/闭包/`if {}` 也不会提前截断；注释和字符串/字符字面量里的括号
/// 由 [`code_mask`] 屏蔽掉，`format!("}}")`、`// }` 不会把边界带歪。
///
/// `head` 必须**独占一行**（忽略行首空白）：文档注释里顺口提一句 `` `impl App {` ``
/// 不算实现块。一处都找不到时返回空 Vec，由调用方拿数量做正锚点。
fn all_block_bodies<'a>(text: &'a str, head: &str) -> Vec<&'a str> {
    let mask = code_mask(text);
    let mut bodies = Vec::new();
    let mut search = 0;
    while let Some(offset) = text[search..].find(head) {
        let start = search + offset;
        search = start + head.len();
        let line_start = text[..start].rfind('\n').map_or(0, |index| index + 1);
        if !text[line_start..start].trim().is_empty() {
            continue;
        }
        if text[start + head.len()..]
            .chars()
            .next()
            .is_some_and(|c| !c.is_whitespace())
        {
            continue;
        }
        let open = start
            + head
                .rfind('{')
                .unwrap_or_else(|| panic!("`{head}` 里没有 `{{`：只能取带大括号的块"));
        assert!(
            mask[open],
            "`{head}` 的大括号落在注释/字面量里：扫描器的前提不成立"
        );
        let mut depth = 0usize;
        let mut end = None;
        for (index, is_code) in mask.iter().enumerate().skip(open) {
            if !is_code {
                continue;
            }
            match text.as_bytes()[index] {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(index);
                        break;
                    }
                }
                _ => {}
            }
        }
        let end = end.unwrap_or_else(|| panic!("`{head}` 的大括号没有配对（源码不完整？）"));
        bodies.push(&text[start..=end]);
    }
    bodies
}

/// [`bare_field_hits`] 自己也要能分清「裸访问」和「已经带前缀的访问」，
/// 否则上面那条架构断言只会在两种情况下都返回 0——永远通过。
#[test]
fn bare_field_scan_tells_grouped_access_from_flat_access() {
    assert_eq!(bare_field_hits("self.audio = None;", "self", "audio"), 1);
    assert_eq!(
        bare_field_hits("self\n    .audio\n    = None;", "self", "audio"),
        1
    );
    assert_eq!(
        bare_field_hits("app.clip_drag = None;", "app", "clip_drag"),
        1
    );
    // 已经分组的写法不能再被算成裸访问。
    assert_eq!(
        bare_field_hits("self.state.audio = None;", "self", "audio"),
        0
    );
    assert_eq!(
        bare_field_hits("app.view.clip_drag = None;", "app", "clip_drag"),
        0
    );
    // 前缀相同、其实是别的字段/别的类型：不算。
    assert_eq!(
        bare_field_hits("self.audio_loader = None;", "self", "audio"),
        0
    );
    assert_eq!(bare_field_hits("someapp.audio = None;", "app", "audio"), 0);
    // 别人的 `self`：`self` 不是 App 的地方不能误判——靠调用方只把 App 的正文传进来，
    // 这里钉住「传进来什么就查什么」。
    assert_eq!(
        bare_field_hits("self.meters.update();", "self", "meters"),
        1
    );
}

/// [`all_block_bodies`] 必须能拿全同名的多块，并且不被嵌套/字符串/注释里的括号骗到。
///
/// 上面那条 `App` 断言现在靠它扫 `impl App` / `impl eframe::App for App`：这里
/// 少一块或提前截断，架构断言就会退化成「只查了一小块所以全绿」。
#[test]
fn all_block_bodies_finds_every_block_despite_nesting_and_literal_braces() {
    let text = concat!(
        "impl App {\n",
        "    fn f(&mut self) {\n",
        "        if x { y(); }\n",
        "        let s = \"}\";\n",
        "        // 注释里的 } 不算\n",
        "        let c = '{';\n",
        "        match v { A => {}, _ => {} }\n",
        "    }\n",
        "}\n",
        "\n",
        "impl Other {\n",
        "    fn g() {}\n",
        "}\n",
        "\n",
        "impl App {\n",
        "    fn h(&mut self) { self.state.refs.clear(); }\n",
        "}\n",
        "\n",
        "/// 文档里提到 `impl App {` 不算实现块\n",
        "fn tail() {}\n",
    );
    let bodies = all_block_bodies(text, "impl App {");
    assert_eq!(bodies.len(), 2, "两个 `impl App` 块都要拿到：{bodies:#?}");
    assert!(bodies[0].starts_with("impl App {"));
    assert!(
        bodies[0].contains("let c = '{';"),
        "字符字面量里的 `{{` 不该把块截断：{}",
        bodies[0]
    );
    assert!(bodies[0].trim_end().ends_with('}'), "{}", bodies[0]);
    assert!(
        !bodies[0].contains("impl Other"),
        "块边界扫过头了：{}",
        bodies[0]
    );
    assert!(bodies[1].contains("fn h("), "{}", bodies[1]);
    assert!(!bodies[1].contains("fn tail"), "{}", bodies[1]);

    // 没有这个头就返回空：数量正锚点由调用方断言，这里不 panic。
    assert!(all_block_bodies(text, "impl Missing {").is_empty());

    // 缩进、单行块、CRLF 归一化之后的多块都要认得。
    let single = "    impl App { fn a() {} }\nimpl App {\n    fn b() {}\n}\n";
    let single_bodies = all_block_bodies(single, "impl App {");
    assert_eq!(single_bodies.len(), 2, "{single_bodies:#?}");
    assert!(single_bodies[0].ends_with('}'));
    assert!(single_bodies[1].trim_end().ends_with('}'));
}

/// `App` 只由两半组成：运行状态 `AppState` + egui 视图状态 `ViewState`。
///
/// 拆之前 `App` 是一个混合字段清单：工程会话、音频引擎、插件 state、MIDI、录音、
/// 导出和屏幕坐标/弹层/拖拽挤在同一层，"这个字段算谁的、下一帧能不能扔"只能靠逐个
/// 读注释猜。这条测试钉四件事：
///
/// 1. **`App` 本体只剩 `state` / `view` 两个私有字段**——再加第三个"顺手的"字段就会
///    失败；对外仍然是 `App::new` / `App::open_project` / `eframe::App`。
/// 2. **没有 `Deref`/`DerefMut`**：不许把旧字段名偷偷透传回来，耦合必须写在调用点。
/// 3. **两半真的各装各的**：`state.rs` 里是会话/引擎/MIDI/录音/手势语义
///    （`GestureKind` 决定提交后要不要重建引擎），`view_state.rs` 里是坐标/拖拽/选择/
///    带颜色的显示缓存（`PluginStateBadge` / `plugin_state_badges`）和控件交互身份
///    （`gesture_owner：egui::Id`）。反向锚点也钉住——`AppState` 不许出现 egui 几何与
///    颜色、不许留着那两样；`ViewState` 不许持有会话、音频引擎、MIDI、导出任务，也不许
///    再定义一份 `GestureKind`。
/// 4. **调用点显式**：`impl App`（**所有**同名块）和 `impl eframe::App for App` 里不许
///    再出现裸 `self.session`，UI 各模块里不许再出现裸 `app.clip_drag` 这类旧写法
///    （都必须带 `.state` / `.view`）。
#[test]
fn app_is_split_into_runtime_state_and_view_state() {
    let ui_src = ui_dir().join("src");
    // 统一换行再扫描：工作树在 Windows 上可能是 CRLF，而这里按 `\n` 找块边界。
    let read = |name: &str| {
        fs::read_to_string(ui_src.join(name))
            .unwrap_or_else(|err| panic!("读 motiflow-ui/src/{name}: {err}"))
            .replace("\r\n", "\n")
    };
    let lib = read("lib.rs");
    let state = read("state.rs");
    let view = read("view_state.rs");

    // 1) App 本体只有两半，而且都是私有字段。
    let app = block_body(&lib, "pub struct App {");
    let fields: Vec<&str> = app
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("//"))
        .skip(1)
        .collect();
    assert_eq!(
        fields,
        vec!["state: AppState,", "view: ViewState,"],
        "`App` 只允许 state/view 两个字段：运行状态和视图状态别再混回同一层，\
         也不要留「第三个散装字段」"
    );

    // 2) 不许用 Deref/DerefMut 模拟旧的扁平字段。
    for file in sources() {
        if file.krate != UI {
            continue;
        }
        for line in code_lines(&file.text) {
            for banned in [
                "impl Deref for App",
                "impl DerefMut for App",
                "impl std::ops::Deref for App",
                "impl std::ops::DerefMut for App",
            ] {
                assert!(
                    !line.contains(banned),
                    "{}: `{banned}` 会把 state/view 藏起来——调用点必须显式写 self.state.x / self.view.x",
                    file.at(line)
                );
            }
        }
    }

    // 3) 两半各装各的：正锚点（真装进去了）+ 反向锚点（没串味）。
    for required in [
        "pub(crate) struct AppState {",
        "pub(crate) session: Session,",
        "pub(crate) audio: Option<AudioController>,",
        "pub(crate) audio_loader: Option<AudioLoader>,",
        "pub(crate) midi: MidiState,",
        "pub(crate) audio_recording: Option<AudioRecording>,",
        "pub(crate) record_txn: Option<Txn>,",
        "pub(crate) export_job: Option<ExportJob>,",
        "pub(crate) project_path: Option<PathBuf>,",
        // 手势提交/取消之后**音频侧要做多大动作**是运行语义，不是界面长相。
        "pub(crate) enum GestureKind {",
        "pub(crate) gesture_kind: Option<GestureKind>,",
    ] {
        assert!(
            state.contains(required),
            "AppState 缺少 `{required}`：工程会话/音频/MIDI/录音/导出/手势语义必须留在运行状态这一半"
        );
    }
    for required in [
        "pub(crate) struct ViewState {",
        "pub(crate) scroll_x: f32,",
        "pub(crate) clip_drag: Option<ClipDrag>,",
        "pub(crate) selected_notes: BTreeSet<usize>,",
        "pub(crate) status_hint: String,",
        "pub(crate) pending: Option<PendingAction>,",
        "pub(crate) meters: Meters,",
        // 带 Color32 的显示缓存 + 控件交互身份：都归视图。
        "pub(crate) plugin_state_badges: HashMap<u64, PluginStateBadge>,",
        "pub(crate) gesture_owner: Option<egui::Id>,",
        "pub(crate) struct PluginStateBadge {",
    ] {
        assert!(
            view.contains(required),
            "ViewState 缺少 `{required}`：坐标/拖拽/选择/提示/显示缓存/控件身份必须留在视图状态这一半"
        );
    }
    // 注释里可以提对方那一半（"脏标记在 Session 那边"），所以只扫代码行。
    let has_code = |text: &str, needle: &str| code_lines(text).any(|line| line.contains(needle));
    // 这两样**只许**在视图那一半：带颜色的检查器缓存、控件交互身份。
    for banned in [
        "plugin_state_badges:",
        "gesture_owner:",
        "struct PluginStateBadge",
    ] {
        assert!(
            !has_code(&state, banned),
            "AppState 里还留着 `{banned}`：插件状态徽标是显示缓存（带 Color32）、\
             gesture_owner 是控件身份，两者都属于 ViewState"
        );
    }
    // `GestureKind` 的定义只许在运行状态那一半，视图里不许再定义一份。
    assert!(
        !has_code(&view, "enum GestureKind"),
        "view_state.rs 里又定义了 `GestureKind`：它决定提交后要不要重建引擎，属于 AppState"
    );
    for banned in [
        "egui::Rect",
        "egui::Pos2",
        "egui::Vec2",
        "egui::Color32",
        "egui::Response",
        "egui::Ui",
    ] {
        assert!(
            !has_code(&state, banned),
            "AppState 里出现了 `{banned}`：运行状态不存视图几何/颜色（那是 ViewState 的事）"
        );
    }
    for banned in [
        "Session",
        "AudioLoader",
        "MidiState",
        "ExportJob",
        "EditorRefs",
    ] {
        assert!(
            !has_code(&view, banned),
            "ViewState 里出现了 `{banned}`：视图状态不持有工程会话/音频引擎/MIDI/导出任务"
        );
    }
    assert!(
        has_code(&view, "egui::Pos2") && has_code(&view, "egui::Rect"),
        "ViewState 的代码里一个 egui 坐标都没有：扫描根或文件路径不对，这条断言会变成假绿"
    );

    // 4) 调用点显式：旧的扁平访问必须已经改成 self.state.x / self.view.x。
    //
    // `impl App {` 在 lib.rs 里不止一块（构造/入口一块、帧循环一块），后面还有
    // `impl eframe::App for App {`。只取 `find` 到的第一块，后两块就落入「没扫到 =
    // 没有裸字段」的假绿，所以这里把所有同名块都取出来，并用数量做正锚点。
    let app_impls = all_block_bodies(&lib, "impl App {");
    let eframe_impls = all_block_bodies(&lib, "impl eframe::App for App {");
    assert_eq!(
        app_impls.len(),
        2,
        "lib.rs 里 `impl App {{` 应该是两块（构造/入口 + 帧循环），只扫到 {} 块：\
         块数量变了要连这条断言一起看，别让扫描退化成只查第一块",
        app_impls.len()
    );
    assert_eq!(
        eframe_impls.len(),
        1,
        "lib.rs 里 `impl eframe::App for App {{` 应该正好一块，只扫到 {} 块",
        eframe_impls.len()
    );
    let impl_bodies: Vec<&str> = app_impls
        .iter()
        .copied()
        .chain(eframe_impls.iter().copied())
        .collect();
    for body in &impl_bodies {
        // 半截正文扫出来的「0 个裸字段」是假绿：每块都得是完整的实现体。
        assert!(
            body.starts_with("impl ") && body.ends_with('}') && body.lines().count() > 1,
            "App 实现块的正文不完整（块边界算错了）：{body:?}"
        );
    }
    let flat_fields = [
        "session",
        "audio",
        "audio_loader",
        "midi",
        "playing",
        "record_drops",
        "export_job",
        "refs",
        "project_path",
        "scroll_x",
        "clip_drag",
        "selected_notes",
        "status_hint",
        "pending",
        "meters",
        "plugin_state_badges",
        "gesture_owner",
        "gesture_kind",
    ];
    for field in flat_fields {
        for (index, body) in impl_bodies.iter().enumerate() {
            assert_eq!(
                bare_field_hits(body, "self", field),
                0,
                "motiflow-ui/src/lib.rs 第 {} 个 App 实现块（impl App / impl eframe::App）\
                 里还有裸 `self.{field}`：必须写成 self.state.{field} 或 self.view.{field}",
                index + 1
            );
        }
    }
    let mut hits = Vec::new();
    for file in sources() {
        if file.krate != UI {
            continue;
        }
        for field in flat_fields {
            if bare_field_hits(&file.text, "app", field) > 0 {
                hits.push(format!("{}: app.{field}", file.rel));
            }
        }
    }
    assert!(
        hits.is_empty(),
        "UI 里还有裸 `app.<字段>`：旧的扁平字段已经拆到 state/view，\
         调用点要写 app.state.… / app.view.…\n{}",
        hits.join("\n")
    );

    // 构造点也分组了：`create` 里是 `state: AppState { … }` + `view: ViewState { … }`。
    for required in ["state: AppState {", "view: ViewState {"] {
        assert!(
            lib.contains(required),
            "App::create 缺少 `{required}`：构造也要按两半分，不能又摊平回去"
        );
    }
}
