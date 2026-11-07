//! 架构不变量：把 `docs/BASELINE_PLAN.md` 附录 E 的 grep 指标固定成测试。
//!
//! 这些不是行为测试，扫描的是源码文本；放在 `tests/` 里是为了跟
//! `cargo test --workspace` 一起跑，不靠人记得手工 grep。
//!
//! 维护方式：允许出现的地方只有一处，加新文件不需要改这里；
//! 如果某条断言开始失败，先想清楚是不是真的又开了第二个入口。

use std::fs;
use std::path::{Path, PathBuf};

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
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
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
    path.strip_prefix(Path::new(env!("CARGO_MANIFEST_DIR")))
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

/// 当前状态文档不许再提已删除的入口：维护者会照着文档把入口加回来。
///
/// `BASELINE_PLAN.md` 的历史基线段和 `devlog.md` 是记录，不在检查范围内。
#[test]
fn current_docs_do_not_name_deleted_entries() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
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
