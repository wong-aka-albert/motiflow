//! 扫描目录里的 `.sfz`——「导入音源」时用。
//!
//! 浏览器本身不扫盘：音源只有**导入**之后才进列表（`ui::storage::Registry`），
//! 这里只负责「用户给了一个目录，把它下面的音色找出来」这一件事。
//!
//! 规则：
//! - 递归最多 [`MAX_DEPTH`] 层；
//! - 跳过 `Samples/`、`target/`、隐藏目录——大钢琴库的采样动辄上万个文件；
//! - 最多收 [`MAX_PATCHES`] 个，超过就截断，不让一次误导入卡死界面。

use std::fs;
use std::path::{Path, PathBuf};

/// 相对起始目录的最大递归层数。
const MAX_DEPTH: usize = 4;
/// 一次导入最多收多少个 `.sfz`。
const MAX_PATCHES: usize = 1_000;
/// 不往里递归的目录名（小写比较）。
const SKIP_DIRS: [&str; 3] = ["samples", "target", "node_modules"];

/// 找 `dir` 下面所有 `.sfz`，按路径排序。目录不存在时返回空。
pub fn sfz_files_in(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut budget = MAX_PATCHES;
    collect(dir, 1, &mut files, &mut budget);
    files.sort();
    files
}

/// 递归收集 `.sfz`，`budget` 是还剩多少个名额。
fn collect(dir: &Path, depth: usize, out: &mut Vec<PathBuf>, budget: &mut usize) {
    if *budget == 0 || !dir.is_dir() {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut subdirs: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            if depth < MAX_DEPTH && !skip_dir(&path) {
                subdirs.push(path);
            }
            continue;
        }
        if !is_sfz(&path) {
            continue;
        }
        out.push(path);
        *budget -= 1;
        if *budget == 0 {
            return;
        }
    }
    // 排序只为让结果稳定（同目录内 read_dir 顺序不保证）。
    subdirs.sort();
    for dir in subdirs {
        collect(&dir, depth + 1, out, budget);
        if *budget == 0 {
            return;
        }
    }
}

fn is_sfz(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("sfz"))
}

fn skip_dir(path: &Path) -> bool {
    let Some(name) = path.file_name().map(|name| name.to_string_lossy()) else {
        return true;
    };
    name.starts_with('.') || SKIP_DIRS.iter().any(|skip| name.eq_ignore_ascii_case(skip))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 建一棵临时目录树，跑完自动清掉。
    struct TempTree {
        root: PathBuf,
    }

    impl TempTree {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "arranger-scan-{tag}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).expect("建临时目录");
            Self { root }
        }

        fn file(&self, relative: &str) -> PathBuf {
            let path = self.root.join(relative);
            fs::create_dir_all(path.parent().expect("有父目录")).expect("建子目录");
            fs::write(&path, b"// stub").expect("写文件");
            path
        }
    }

    impl Drop for TempTree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn finds_sfz_and_ignores_samples() {
        let tree = TempTree::new("basic");
        let kit = tree.file("Packs/Acoustic/kit.sfz");
        let synth = tree.file("Packs/Synth/lead.SFZ");
        tree.file("Packs/Acoustic/Samples/C3.wav.sfz");
        tree.file("Packs/Synth/readme.txt");

        let files = sfz_files_in(&tree.root);
        assert_eq!(files, vec![kit, synth], "大写扩展名也算，Samples/ 不进");
    }

    #[test]
    fn skips_too_deep_and_missing_dirs() {
        let tree = TempTree::new("depth");
        tree.file("a/b/c/d/e/deep.sfz");
        let shallow = tree.file("a/shallow.sfz");

        assert_eq!(sfz_files_in(&tree.root), vec![shallow]);
        assert!(sfz_files_in(&tree.root.join("nope")).is_empty());
    }

    /// 仓库自带的 pad 真的能被扫到（导入流程依赖它）。
    #[test]
    fn repo_assets_contains_the_pad() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
        let files = sfz_files_in(&root);
        assert!(
            files.iter().any(|path| path
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("warm_pad.sfz"))),
            "{files:?}"
        );
    }
}
