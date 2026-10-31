//! 音色库：扫描磁盘上的 `.sfz`，给浏览器提供真实列表。
//!
//! 只做「找文件 + 分组」，不碰音频；装到轨道由 `App::load_patch` 负责。
//!
//! 规则：
//! - 根目录来自 `ARRANGER_LIBRARY`（`;` 分隔多个），否则用仓库内
//!   `assets/` 和 `vendor/pianos/`（后者不进 git，没下载就没有）；
//! - 递归最多 [`MAX_DEPTH`] 层，跳过 `Samples/`、`target/`、隐藏目录——
//!   大钢琴库的采样动辄上万个文件，扫进去只会拖慢启动；
//! - 一个 `.sfz` 一项，按**所在父目录名**分组：音色库通常一件乐器一个
//!   文件夹，里面放 `名字.sfz` / `名字 (NoFX).sfz` 等多个变体；
//! - 总数超过 [`MAX_PATCHES`] 就停，UI 列表不做虚拟滚动，先保住响应速度。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// 相对根目录的最大递归层数。
const MAX_DEPTH: usize = 4;
/// 一次扫描最多收多少个 `.sfz`。
const MAX_PATCHES: usize = 1_000;
/// 不往里递归的目录名（小写比较）。
const SKIP_DIRS: [&str; 3] = ["samples", "target", "node_modules"];

/// 浏览器里的一个音色（一个 `.sfz`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Patch {
    /// 显示名：文件名去掉 `.sfz` 扩展名。
    pub name: String,
    pub path: PathBuf,
}

/// 浏览器里的一组音色，组名取父目录名。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub name: String,
    pub patches: Vec<Patch>,
}

/// 一次扫描的结果。空库时 `roots` 用来在 UI 里提示「找过哪些目录」。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Library {
    pub roots: Vec<PathBuf>,
    pub groups: Vec<Group>,
}

impl Library {
    /// 按 [`roots()`] 扫描真实音色库。
    pub fn scan() -> Self {
        Self::scan_roots(&roots())
    }

    /// 扫描指定根目录。测试和 `ARRANGER_LIBRARY` 用这个入口。
    pub fn scan_roots(roots: &[PathBuf]) -> Self {
        let mut groups: BTreeMap<String, Vec<Patch>> = BTreeMap::new();
        let mut seen: Vec<PathBuf> = Vec::new();
        let mut budget = MAX_PATCHES;

        for root in roots {
            if !root.is_dir() {
                continue;
            }
            let mut files = Vec::new();
            collect(root, 1, &mut files, &mut budget);
            for path in files {
                if seen.contains(&path) {
                    continue;
                }
                let name = match path.file_stem() {
                    Some(name) => name.to_string_lossy().into_owned(),
                    None => continue,
                };
                seen.push(path.clone());
                groups
                    .entry(group_name(root, &path))
                    .or_default()
                    .push(Patch { name, path });
            }
            if budget == 0 {
                break;
            }
        }

        let groups = groups
            .into_iter()
            .map(|(name, mut patches)| {
                patches.sort_by_key(|patch| patch.name.to_lowercase());
                Group { name, patches }
            })
            .collect();
        Self {
            roots: roots.to_vec(),
            groups,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// `.sfz` 总数（组标题右边显示的就是它）。
    pub fn len(&self) -> usize {
        self.groups.iter().map(|group| group.patches.len()).sum()
    }
}

/// 音色库根目录。
///
/// `ARRANGER_LIBRARY` 优先（用户自己的库）；否则用仓库内的 `assets/` 与
/// `vendor/pianos/`。相对路径按 [`crate::demo::search_roots`] 解析，
/// 所以从 `target/debug` 直接启动也能找到。
pub fn roots() -> Vec<PathBuf> {
    if let Some(value) = std::env::var_os("ARRANGER_LIBRARY") {
        let dirs: Vec<PathBuf> = std::env::split_paths(&value)
            .filter(|path| !path.as_os_str().is_empty())
            .collect();
        if !dirs.is_empty() {
            return dirs;
        }
    }

    let mut dirs: Vec<PathBuf> = Vec::new();
    for root in crate::demo::search_roots() {
        for sub in ["assets", "vendor/pianos"] {
            let dir = root.join(sub);
            if dir.is_dir() && !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
        // 第一个真有音色的根就够了，不用把 exe 祖先全列一遍。
        if !dirs.is_empty() {
            break;
        }
    }
    dirs
}

/// 组名：`.sfz` 所在父目录名；直接放在根下的用根目录名。
fn group_name(root: &Path, path: &Path) -> String {
    let dir = path.parent().unwrap_or(root);
    let dir = if dir == root {
        root.file_name().map(Path::new).unwrap_or(root)
    } else {
        dir
    };
    dir.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "音色".to_owned())
}

/// 递归收集 `.sfz`，`budget` 是还剩多少个名额。
fn collect(dir: &Path, depth: usize, out: &mut Vec<PathBuf>, budget: &mut usize) {
    if *budget == 0 {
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
                "arranger-library-{tag}-{}-{:?}",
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
    fn groups_by_parent_dir_and_ignores_samples() {
        let tree = TempTree::new("group");
        let kit = tree.file("Packs/Acoustic/kit.sfz");
        tree.file("Packs/Acoustic/kit (NoFX).sfz");
        tree.file("Packs/Acoustic/Samples/C3.wav.sfz");
        let synth = tree.file("Packs/Synth/lead.SFZ");
        tree.file("Packs/Synth/readme.txt");

        let library = Library::scan_roots(std::slice::from_ref(&tree.root));

        assert_eq!(library.len(), 3, "{library:?}");
        let names: Vec<&str> = library.groups.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["Acoustic", "Synth"]);
        assert_eq!(library.groups[0].patches[0].path, kit);
        assert_eq!(library.groups[1].patches[0].path, synth);
        // 大写扩展名也算；采样目录里就算有 .sfz 也不收。
        assert_eq!(library.groups[1].patches[0].name, "lead");
    }

    #[test]
    fn skips_too_deep_and_missing_roots() {
        let tree = TempTree::new("depth");
        tree.file("a/b/c/d/e/deep.sfz");
        tree.file("a/shallow.sfz");

        let library = Library::scan_roots(&[tree.root.clone(), tree.root.join("nope")]);
        assert_eq!(library.len(), 1, "{library:?}");
        assert_eq!(library.groups[0].patches[0].name, "shallow");
        // 找不到音色时也要把找过的目录带回去，UI 才能提示。
        assert_eq!(library.roots.len(), 2);
    }

    #[test]
    fn same_root_twice_is_not_duplicated() {
        let tree = TempTree::new("dedupe");
        tree.file("Warm Pad/warm_pad.sfz");

        let library = Library::scan_roots(&[tree.root.clone(), tree.root.clone()]);
        assert_eq!(library.len(), 1, "{library:?}");
        assert_eq!(library.groups[0].name, "Warm Pad");
    }

    #[test]
    fn empty_root_reports_empty() {
        let tree = TempTree::new("empty");
        let library = Library::scan_roots(std::slice::from_ref(&tree.root));
        assert!(library.is_empty());
        assert!(library.groups.is_empty());
    }

    /// 仓库自带的两个目录真的能扫出音色（没有 `vendor/pianos` 时至少要有 pad）。
    #[test]
    fn repo_assets_scan_finds_the_pad() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
        let library = Library::scan_roots(&[root]);
        assert!(!library.is_empty(), "assets/ 下应该至少有一个 .sfz");
        assert!(
            library
                .groups
                .iter()
                .flat_map(|group| group.patches.iter())
                .any(|patch| patch.name == "warm_pad"),
            "{library:?}"
        );
    }

    /// 浏览器里双击的路径必须真能装到轨道上：扫 `assets/` → 取 `warm_pad` →
    /// 装进 demo 工程的 Pad 轨 → 离线渲染。覆盖「扫出来的路径 → 引擎加载」，
    /// 只剩 UI 点击这一小段没法在这里测。
    #[test]
    fn scanned_patch_loads_on_a_track() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
        let library = Library::scan_roots(&[root]);
        let Some(patch) = library
            .groups
            .iter()
            .flat_map(|group| group.patches.iter())
            .find(|patch| patch.name == "warm_pad")
        else {
            panic!("assets/ 下应该有 warm_pad.sfz：{library:?}");
        };

        let project = crate::ui::data::demo_project(Some(&patch.path));
        let out = arranger_audio::Engine::render_offline(&project, 48_000, 2.0).expect("离线渲染");
        match &out.statuses[2].source {
            arranger_audio::SourceStatus::Sfizz { regions } => {
                assert!(*regions > 0, "Pad 轨加载了 0 个 region");
            }
            other => panic!("Pad 轨没加载上音色：{other:?}"),
        }
        assert!(out.peak > 1e-4, "peak={}", out.peak);
    }

    /// 临时诊断：同一段和弦用内置音源 / warm_pad / headroom 各渲染一遍，比峰值。
    #[test]
    #[ignore = "手动诊断电平"]
    fn diagnose_track_levels() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let cases = [
            ("internal", None),
            (
                "warm_pad",
                Some(base.join("assets/pads/warm_pad/warm_pad.sfz")),
            ),
            (
                "headroom",
                Some(base.join("vendor/pianos/headroom/Headroom Piano (NoFX).sfz")),
            ),
        ];
        for (name, path) in cases {
            let mut project = crate::ui::data::demo_project(None);
            // 只留 Pad 轨（8 小节和弦），音量拉满、居中，排除混音因素。
            project.tracks = vec![project.tracks[2].clone()];
            project.tracks[0].volume = 1.0;
            project.tracks[0].pan = 0.0;
            project.tracks[0].gain = 1.0;
            project.tracks[0].muted = false;
            if let Some(path) = path {
                project.tracks[0].instrument =
                    arranger_core::project::Instrument::Sfizz { sfz_path: path };
            }
            let out = arranger_audio::Engine::render_offline(&project, 48_000, 4.0).expect("渲染");
            println!(
                "{name:>9}: peak={:.4} rms={:.5} source={:?}",
                out.peak, out.rms, out.statuses[0].source
            );
        }

        // 演示工程里 Pad 轨的原始设置（音量 0.52 + 采样库补偿），单独渲染看电平。
        let pad = base.join("assets/pads/warm_pad/warm_pad.sfz");
        let mut project = crate::ui::data::demo_project(Some(&pad));
        project.tracks = vec![project.tracks[2].clone()];
        let track = &project.tracks[0];
        let out = arranger_audio::Engine::render_offline(&project, 48_000, 4.0).expect("渲染");
        println!(
            "demo Pad: peak={:.4} volume={} gain={:.2}（{}）",
            out.peak,
            track.volume,
            track.gain,
            crate::ui::data::gain_text(track.gain)
        );
    }

    /// M1 验收第 3 条：4 轨 SFZ 同时加载、播放不削顶。
    ///
    /// `vendor/pianos/` 不进 git（约 150MB），默认跳过；本地有音色库时手动跑：
    /// `cargo test -p arranger-app four_sfz -- --ignored --nocapture`
    #[test]
    #[ignore = "需要本地 vendor/pianos 钢琴库，手动验收"]
    fn four_sfz_tracks_render_without_peaking() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vendor/pianos");
        let library = Library::scan_roots(&[root]);
        let patches: Vec<&Patch> = library
            .groups
            .iter()
            .flat_map(|group| group.patches.iter())
            .collect();
        assert!(
            patches.len() >= 4,
            "需要至少 4 个 .sfz，只扫到 {} 个：{library:?}",
            patches.len()
        );

        let mut project = crate::ui::data::demo_project(None);
        for (track, patch) in project.tracks.iter_mut().zip(patches.iter()) {
            track.instrument = arranger_core::project::Instrument::Sfizz {
                sfz_path: patch.path.clone(),
            };
        }

        let started = std::time::Instant::now();
        let out = arranger_audio::Engine::render_offline(&project, 48_000, 8.0).expect("离线渲染");
        println!("4 轨 SFZ 加载 + 渲染 8 秒：{:?}", started.elapsed());
        for status in &out.statuses {
            println!("  {} -> {:?}", status.name, status.source);
            assert!(
                matches!(status.source, arranger_audio::SourceStatus::Sfizz { .. }),
                "{} 没加载上：{:?}",
                status.name,
                status.source
            );
        }
        println!("peak={:.3} rms={:.4}", out.peak, out.rms);
        assert!(out.peak < 0.99, "4 轨混音削顶，peak={}", out.peak);
    }
}
