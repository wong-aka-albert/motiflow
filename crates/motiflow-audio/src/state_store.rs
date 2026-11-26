//! VST3 状态目录：内容寻址文件 + manifest。
//!
//! 文件本身不覆盖（`states/<uid>-<sha前16>.state`），`manifest.json` 是唯一
//! 索引，也是提交点：manifest 没换，旧状态仍然有效。写入先落临时文件并
//! `sync_all`，再 rename；manifest 保留上一版 `manifest.bak.json`，解析失败时
//! 可以回退。
//!
//! 这里不碰插件、不碰音频线程，只做文件 IO，便于单测。

use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::ipc::{plugin_path_hash, state_file_path};
use motiflow_core::project::TrackId;

const MANIFEST_VERSION: u32 = 1;

fn default_complete() -> bool {
    true
}
/// 单轨状态上限。Kontakt 的 state 可能很大，但 512MB 已经足够挡住坏插件
/// 把磁盘写满；超限时保留旧状态并报错。
pub const MAX_STATE_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct StateManifest {
    #[serde(default)]
    pub version: u32,
    /// 最近一次显式保存/自动保存的代号。P0 先记录，用于以后和工程文件对账。
    #[serde(default)]
    pub txn: String,
    #[serde(default)]
    pub updated_at: u64,
    /// 这一代保存是否写完了所有轨。中途崩溃/超时会留下 false，打开时不能
    /// 把半份 state 当成完整快照恢复。旧 manifest 没有这个字段，按完整处理。
    #[serde(default = "default_complete")]
    pub complete: bool,
    #[serde(default)]
    pub tracks: Vec<StateEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct StateEntry {
    pub track_uid: u64,
    pub track_id: u64,
    pub plugin_hash: u64,
    /// 相对 state 目录的文件名，例如 `states/42-0123abcd.state`。
    pub file: String,
    pub bytes: u64,
    pub sha256: String,
    pub saved_at: u64,
    /// `ready` / `empty` / `error` / `quarantined`
    #[serde(default)]
    pub status: String,
    /// 以后用于 crash loop 隔离；P0 先持久化，不据此自动跳过。
    #[serde(default)]
    pub crash_count: u32,
}

pub struct StateStore {
    dir: PathBuf,
    manifest: StateManifest,
    /// 这一份 store 写哪个 manifest：正式保存是 `manifest.json`，两阶段
    /// 提交的暂存保存是 `staging/<txn>.json`。
    manifest_path: PathBuf,
    /// 正式 manifest 才需要 `.bak`；暂存 manifest 没有上一版可回退。
    backup_path: Option<PathBuf>,
}

impl StateStore {
    /// 打开目录。manifest 损坏时自动回退 `.bak`，再不行就当空目录。
    pub fn open(dir: &Path) -> Self {
        let manifest_path = dir.join("manifest.json");
        let backup_path = dir.join("manifest.bak.json");
        let manifest = read_manifest_at(&manifest_path, Some(&backup_path));
        Self {
            dir: dir.to_path_buf(),
            manifest,
            manifest_path,
            backup_path: Some(backup_path),
        }
    }

    /// 打开一次「暂存保存」的 manifest。内容文件仍写主目录的 `states/`；
    /// 只有 `commit_staged` 成功后才把 manifest 提升为正式版本。
    pub fn open_staged(dir: &Path, txn: &str) -> Self {
        let manifest_path = staged_manifest_path(dir, txn);
        let manifest = read_manifest_at(&manifest_path, None);
        Self {
            dir: dir.to_path_buf(),
            manifest,
            manifest_path,
            backup_path: None,
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn manifest(&self) -> &StateManifest {
        &self.manifest
    }

    /// 暂存保存从当前正式 manifest 起步：没写成功的轨（Empty/Error）继续
    /// 保留上一份 state，而不是把整个 manifest 清空。
    pub fn seed_manifest(&mut self, manifest: StateManifest) {
        self.manifest = manifest;
        self.manifest.complete = false;
    }

    pub fn entry(&self, track_uid: u64) -> Option<&StateEntry> {
        self.manifest
            .tracks
            .iter()
            .find(|entry| entry.track_uid == track_uid)
    }

    /// 开始一代保存。真正的提交点是随后 `finish` 写出的 complete manifest。
    pub fn begin(&mut self, txn: impl Into<String>) {
        // 只备份上一份**完整** manifest；上一份如果也是半截，保留更早的
        // manifest.bak.json，别把最后一份完整快照冲掉。
        if let Some(backup) = &self.backup_path
            && let Ok(old) = fs::read(&self.manifest_path)
            && serde_json::from_slice::<StateManifest>(&old).is_ok_and(|manifest| manifest.complete)
        {
            let _ = fs::write(backup, old);
        }
        self.manifest.txn = txn.into();
        self.manifest.updated_at = now_secs();
        self.manifest.complete = false;
    }

    /// 所有轨都写完了，打上完成标记。中途崩溃留下的 manifest 是 false。
    pub fn finish(&mut self) -> Result<(), String> {
        self.manifest.complete = true;
        self.manifest.updated_at = now_secs();
        self.save_manifest(false)
    }

    /// 读一条轨的状态。先查 manifest；manifest 没有时回退到旧 `<id>-<pathhash>.state`
    /// 文件，老工程第一次打开仍能恢复（旧文件由调用方再用 `read_legacy` 查找）。
    ///
    /// 文件缺失/长度或 sha 不符返回 `Err`，调用方应把该轨隔离（quarantine），
    /// 不能把坏字节喂给插件。
    pub fn read(&self, track_uid: u64, plugin_path: &Path) -> Result<Option<Vec<u8>>, String> {
        let path_hash = plugin_path_hash(plugin_path);
        let Some(entry) = self.entry(track_uid) else {
            return Ok(None);
        };
        if entry.plugin_hash != path_hash {
            return Err("插件路径和保存时不一致".to_owned());
        }
        let path = self.dir.join(&entry.file);
        let bytes =
            fs::read(&path).map_err(|error| format!("读取 {} 失败：{error}", path.display()))?;
        verify(&bytes, entry.bytes, &entry.sha256)?;
        Ok(Some(bytes))
    }

    /// 旧命名格式的兜底读取。调用方通常用 [`Self::migrate_legacy`] 读一次就迁移。
    pub fn read_legacy(
        &self,
        track_id: u64,
        plugin_path: &Path,
    ) -> Result<Option<Vec<u8>>, String> {
        let path = state_file_path(&self.dir, TrackId(track_id), plugin_path);
        let Ok(bytes) = fs::read(&path) else {
            return Ok(None);
        };
        if bytes.is_empty() {
            return Ok(None);
        }
        Ok(Some(bytes))
    }

    /// 读取旧命名文件，按 `track_uid` 写进新 manifest，然后删掉旧文件。
    ///
    /// 不做这一步的话，删掉最大号轨再新建会复用 `TrackId`；新轨如果选同一个
    /// 插件，就会从旧文件名里读到被删轨的 state。迁移一次即可永久避免。
    pub fn migrate_legacy(
        &mut self,
        track_uid: u64,
        track_id: u64,
        plugin_path: &Path,
    ) -> Result<Option<Vec<u8>>, String> {
        let Some(bytes) = self.read_legacy(track_id, plugin_path)? else {
            return Ok(None);
        };
        self.write(track_uid, track_id, plugin_path, &bytes)?;
        let _ = fs::remove_file(state_file_path(&self.dir, TrackId(track_id), plugin_path));
        Ok(Some(bytes))
    }

    /// 写一条轨的状态。文件按内容寻址，同一份内容不会重复落盘。
    pub fn write(
        &mut self,
        track_uid: u64,
        track_id: u64,
        plugin_path: &Path,
        bytes: &[u8],
    ) -> Result<u64, String> {
        let len = bytes.len() as u64;
        if len == 0 {
            return Err("插件返回了空状态".to_owned());
        }
        if len > MAX_STATE_BYTES {
            return Err(format!(
                "插件状态过大（{len} 字节，上限 {MAX_STATE_BYTES}）"
            ));
        }
        let sha = sha256_hex(bytes);
        let file_name = format!("states/{track_uid}-{}.state", &sha[..16]);
        let path = self.dir.join(&file_name);
        if !path.exists() {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|error| format!("创建状态目录失败：{error}"))?;
            }
            write_atomic(&path, bytes)?;
        }

        let entry = StateEntry {
            track_uid,
            track_id,
            plugin_hash: plugin_path_hash(plugin_path),
            file: file_name,
            bytes: len,
            sha256: sha,
            saved_at: now_secs(),
            status: "ready".to_owned(),
            crash_count: 0,
        };
        if let Some(slot) = self
            .manifest
            .tracks
            .iter_mut()
            .find(|slot| slot.track_uid == track_uid)
        {
            *slot = entry;
        } else {
            self.manifest.tracks.push(entry);
        }
        self.manifest.updated_at = now_secs();
        self.save_manifest(false)?;
        Ok(len)
    }

    /// 把一条轨的状态移进 `quarantine/` 并从 manifest 删除；下一次不会再重试。
    pub fn quarantine(&mut self, track_uid: u64, track_id: u64, plugin_path: &Path) -> bool {
        let mut moved = false;
        let mut changed = false;
        if let Some(index) = self
            .manifest
            .tracks
            .iter()
            .position(|entry| entry.track_uid == track_uid)
        {
            let entry = self.manifest.tracks.remove(index);
            changed = true;
            moved |= move_to_quarantine(&self.dir, &self.dir.join(&entry.file));
        } else {
            moved |= move_to_quarantine(
                &self.dir,
                &state_file_path(&self.dir, TrackId(track_id), plugin_path),
            );
        }
        // 文件已经丢了也要把 manifest 条目清掉，否则每次打开都重试一遍。
        if changed || moved {
            let _ = self.save_manifest(true);
        }
        moved
    }

    /// 删掉 `states/` 里 manifest 不再引用的内容文件（同一轨被新 state 覆盖
    /// 后留下的旧 sha 文件）。manifest 条目本身不动，所以删掉的轨仍能恢复。
    pub fn prune_orphan_files(&self) -> Result<usize, String> {
        let referenced: HashSet<PathBuf> = self
            .manifest
            .tracks
            .iter()
            .map(|entry| self.dir.join(&entry.file))
            .collect();
        let states = self.dir.join("states");
        let mut removed = 0;
        if let Ok(entries) = fs::read_dir(&states) {
            for item in entries.flatten() {
                let path = item.path();
                if path.is_file() && !referenced.contains(&path) && fs::remove_file(&path).is_ok() {
                    removed += 1;
                }
            }
        }
        Ok(removed)
    }

    /// manifest 只保留 `keep` 里的 track uid；不再引用的文件一并删掉。
    pub fn prune(&mut self, keep: &HashSet<u64>) -> Result<(), String> {
        let before = self.manifest.tracks.len();
        self.manifest
            .tracks
            .retain(|entry| keep.contains(&entry.track_uid));
        let referenced: HashSet<PathBuf> = self
            .manifest
            .tracks
            .iter()
            .map(|entry| self.dir.join(&entry.file))
            .collect();
        let states = self.dir.join("states");
        if let Ok(entries) = fs::read_dir(&states) {
            for item in entries.flatten() {
                let path = item.path();
                if path.is_file() && !referenced.contains(&path) {
                    let _ = fs::remove_file(path);
                }
            }
        }
        if self.manifest.tracks.len() != before {
            self.manifest.updated_at = now_secs();
            self.save_manifest(true)?;
        }
        Ok(())
    }

    fn save_manifest(&self, backup: bool) -> Result<(), String> {
        if let Some(parent) = self.manifest_path.parent() {
            fs::create_dir_all(parent).map_err(|error| format!("创建状态目录失败：{error}"))?;
        }
        if backup
            && let Some(backup_path) = &self.backup_path
            && let Ok(old) = fs::read(&self.manifest_path)
        {
            let _ = fs::write(backup_path, old);
        }
        let mut manifest = self.manifest.clone();
        manifest.version = MANIFEST_VERSION;
        let json = serde_json::to_vec_pretty(&manifest)
            .map_err(|error| format!("序列化状态 manifest 失败：{error}"))?;
        write_atomic(&self.manifest_path, &json)
    }
}

/// 把一次暂存保存提升成正式 committed manifest。
///
/// 只有 `complete == true` 且 txn 对得上才提升；提升后删掉 staging 文件。
/// 返回 `true` 表示这次调用真的换了 manifest。
pub fn promote_staged(dir: &Path, txn: &str) -> Result<bool, String> {
    let staged_path = staged_manifest_path(dir, txn);
    let Ok(bytes) = fs::read(&staged_path) else {
        return Ok(false);
    };
    let Ok(staged) = serde_json::from_slice::<StateManifest>(&bytes) else {
        return Ok(false);
    };
    if !staged.complete || staged.txn != txn {
        return Ok(false);
    }

    let manifest_path = dir.join("manifest.json");
    let backup_path = dir.join("manifest.bak.json");
    let current = read_manifest_at(&manifest_path, Some(&backup_path));
    if current.complete
        && let Ok(old) = serde_json::to_vec_pretty(&current)
    {
        let _ = fs::write(&backup_path, old);
    }
    write_atomic(&manifest_path, &bytes)?;
    let _ = fs::remove_file(staged_path);
    Ok(true)
}

/// 清掉过期的暂存 manifest（崩溃/放弃的保存）。`keep_txn` 是当前工程
/// 正在等的那一份，不能删；其它文件超过 `max_age` 才删。
pub fn cleanup_staged(dir: &Path, keep_txn: Option<&str>, max_age: std::time::Duration) -> usize {
    let keep = keep_txn.map(|txn| {
        staged_manifest_path(dir, txn)
            .file_name()
            .map(|name| name.to_os_string())
    });
    let staging = dir.join("staging");
    let Ok(entries) = fs::read_dir(&staging) else {
        return 0;
    };
    let mut removed = 0;
    for item in entries.flatten() {
        let path = item.path();
        if !path.is_file() {
            continue;
        }
        if keep
            .as_ref()
            .and_then(|name| name.as_ref())
            .is_some_and(|name| path.file_name() == Some(name.as_os_str()))
        {
            continue;
        }
        let old = item
            .metadata()
            .ok()
            .and_then(|meta| meta.modified().ok())
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age >= max_age);
        if old && fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// 暂存 manifest 的路径。txn 由程序生成；这里仍做一次白名单，避免把任意
/// 字符串拼进路径。
pub fn staged_manifest_path(dir: &Path, txn: &str) -> PathBuf {
    let safe: String = txn
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    dir.join("staging").join(format!("{safe}.json"))
}

/// 同一个状态目录的写锁。用 `create_new` 做跨进程互斥；进程崩溃留下的锁
/// 超过 `STALE_LOCK` 会被下一次获取清掉。锁文件里写 token，Drop 时只删
/// 自己那一份，避免误删别人刚建的新锁。
pub struct StateLock {
    path: PathBuf,
    token: String,
}

const STALE_LOCK: std::time::Duration = std::time::Duration::from_secs(300);

impl StateLock {
    pub fn acquire(dir: &Path, timeout: std::time::Duration) -> Result<Self, String> {
        fs::create_dir_all(dir).map_err(|error| format!("创建状态目录失败：{error}"))?;
        let path = dir.join("state.lock");
        let token = format!(
            "{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        );
        let start = std::time::Instant::now();
        loop {
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(mut file) => {
                    let _ = file.write_all(token.as_bytes());
                    let _ = file.sync_all();
                    return Ok(Self { path, token });
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    let stale = fs::metadata(&path)
                        .and_then(|meta| meta.modified())
                        .ok()
                        .and_then(|modified| modified.elapsed().ok())
                        .is_some_and(|age| age >= STALE_LOCK);
                    if stale {
                        let _ = fs::remove_file(&path);
                        continue;
                    }
                    if start.elapsed() >= timeout {
                        return Err("另一个实例正在写插件状态，稍后再试".to_owned());
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                Err(error) => return Err(format!("获取状态写锁失败：{error}")),
            }
        }
    }
}

impl Drop for StateLock {
    fn drop(&mut self) {
        if fs::read_to_string(&self.path).is_ok_and(|text| text == self.token) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn read_manifest_at(path: &Path, backup: Option<&Path>) -> StateManifest {
    for candidate in std::iter::once(path).chain(backup) {
        let Ok(text) = fs::read(candidate) else {
            continue;
        };
        let Ok(mut manifest) = serde_json::from_slice::<StateManifest>(&text) else {
            continue;
        };
        if manifest.version > MANIFEST_VERSION {
            return StateManifest {
                version: MANIFEST_VERSION,
                complete: true,
                ..Default::default()
            };
        }
        manifest.version = MANIFEST_VERSION;
        return manifest;
    }
    StateManifest {
        version: MANIFEST_VERSION,
        complete: true,
        ..Default::default()
    }
}

fn verify(bytes: &[u8], expected_len: u64, expected_sha: &str) -> Result<(), String> {
    if bytes.len() as u64 != expected_len {
        return Err(format!(
            "状态长度不符（文件 {}，manifest {expected_len}）",
            bytes.len()
        ));
    }
    let sha = sha256_hex(bytes);
    if sha != expected_sha {
        return Err("状态 sha256 校验失败".to_owned());
    }
    Ok(())
}

fn move_to_quarantine(dir: &Path, source: &Path) -> bool {
    if !source.is_file() {
        return false;
    }
    let quarantine = dir.join("quarantine");
    if fs::create_dir_all(&quarantine).is_err() {
        return false;
    }
    let name = source
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "unknown.state".to_owned());
    let target = quarantine.join(format!("{}-{name}", now_secs()));
    fs::rename(source, &target).is_ok()
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let dir = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir).map_err(|error| format!("创建目录 {} 失败：{error}", dir.display()))?;
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "state".to_owned());
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let result = (|| -> std::io::Result<()> {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(&tmp);
        return Err(format!("写入 {} 失败：{error}", path.display()));
    }
    Ok(())
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut text = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(text, "{byte:02x}");
    }
    text
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "motiflow-state-{name}-{}-{}",
            std::process::id(),
            now_secs()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn state_lock_is_exclusive_and_recovers_after_drop() {
        let dir = temp_dir("lock");
        let first = StateLock::acquire(&dir, std::time::Duration::from_millis(30)).unwrap();
        assert!(
            StateLock::acquire(&dir, std::time::Duration::from_millis(30)).is_err(),
            "第二个写者必须在锁被占用时失败"
        );
        drop(first);
        assert!(
            StateLock::acquire(&dir, std::time::Duration::from_millis(30)).is_ok(),
            "锁释放后要能重新获取"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prune_orphan_files_only_deletes_unreferenced_content() {
        let dir = temp_dir("orphans");
        let plugin = Path::new("C:/Plugins/Test.vst3");
        let mut store = StateStore::open(&dir);
        store.write(1, 1, plugin, b"old").unwrap();
        let old_file = dir.join(&store.entry(1).unwrap().file);
        store.write(1, 1, plugin, b"new").unwrap();
        let new_file = dir.join(&store.entry(1).unwrap().file);
        assert!(old_file.exists() && new_file.exists());
        store.prune_orphan_files().unwrap();
        assert!(!old_file.exists(), "被覆盖的旧 sha 文件应删掉");
        assert!(new_file.exists(), "manifest 引用的文件不能删");
        assert_eq!(store.read(1, plugin).unwrap().unwrap(), b"new");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cleanup_staged_keeps_the_current_txn_and_deletes_old_ones() {
        let dir = temp_dir("cleanup-staged");
        let plugin = Path::new("C:/Plugins/Test.vst3");
        let mut keep = StateStore::open_staged(&dir, "keep");
        keep.begin("keep");
        keep.write(1, 1, plugin, b"keep").unwrap();
        keep.finish().unwrap();
        let mut drop = StateStore::open_staged(&dir, "drop");
        drop.begin("drop");
        drop.write(2, 2, plugin, b"drop").unwrap();
        drop.finish().unwrap();
        // max_age=0：非 keep 的暂存文件立刻算过期。
        let removed = cleanup_staged(&dir, Some("keep"), std::time::Duration::ZERO);
        assert_eq!(removed, 1);
        assert!(staged_manifest_path(&dir, "keep").exists());
        assert!(!staged_manifest_path(&dir, "drop").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn staged_save_can_keep_previous_entries_for_empty_tracks() {
        let dir = temp_dir("staged-seed");
        let plugin = Path::new("C:/Plugins/Test.vst3");
        let mut committed = StateStore::open(&dir);
        committed.begin("old");
        committed.write(1, 1, plugin, b"old-1").unwrap();
        committed.finish().unwrap();

        let mut staged = StateStore::open_staged(&dir, "new");
        staged.seed_manifest(StateStore::open(&dir).manifest().clone());
        staged.begin("new");
        // 只更新第 2 轨；第 1 轨这次 Empty，保留旧 entry。
        staged.write(2, 2, plugin, b"new-2").unwrap();
        staged.finish().unwrap();
        assert!(promote_staged(&dir, "new").unwrap());

        let store = StateStore::open(&dir);
        assert_eq!(store.read(1, plugin).unwrap().unwrap(), b"old-1");
        assert_eq!(store.read(2, plugin).unwrap().unwrap(), b"new-2");
        assert_eq!(store.manifest().txn, "new");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn staged_save_is_invisible_until_promoted() {
        let dir = temp_dir("staged");
        let plugin = Path::new("C:/Plugins/Test.vst3");
        let mut store = StateStore::open(&dir);
        store.begin("old");
        store.write(1, 1, plugin, b"old-state").unwrap();
        store.finish().unwrap();

        let mut staged = StateStore::open_staged(&dir, "txn-new");
        staged.begin("txn-new");
        staged.write(2, 2, plugin, b"new-state").unwrap();
        staged.finish().unwrap();

        // 正式 manifest 还没动，读到的是旧状态。
        let committed = StateStore::open(&dir);
        assert_eq!(committed.manifest().txn, "old");
        assert_eq!(committed.read(1, plugin).unwrap().unwrap(), b"old-state");
        assert!(committed.read(2, plugin).unwrap().is_none());
        assert!(staged_manifest_path(&dir, "txn-new").exists());

        assert!(promote_staged(&dir, "txn-new").unwrap());
        let committed = StateStore::open(&dir);
        assert_eq!(committed.manifest().txn, "txn-new");
        assert!(committed.manifest().complete);
        assert_eq!(committed.read(2, plugin).unwrap().unwrap(), b"new-state");
        assert!(!staged_manifest_path(&dir, "txn-new").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn promote_rejects_incomplete_or_wrong_txn() {
        let dir = temp_dir("promote-reject");
        let plugin = Path::new("C:/Plugins/Test.vst3");

        let mut staged = StateStore::open_staged(&dir, "half");
        staged.begin("half");
        staged.write(1, 1, plugin, b"half").unwrap();
        // 不调用 finish：complete=false，不能提升。
        assert!(!promote_staged(&dir, "half").unwrap());
        assert!(!dir.join("manifest.json").exists());

        let mut staged = StateStore::open_staged(&dir, "good");
        staged.begin("good");
        staged.write(1, 1, plugin, b"good").unwrap();
        staged.finish().unwrap();
        // txn 对不上也不提升。
        assert!(!promote_staged(&dir, "other").unwrap());
        assert!(promote_staged(&dir, "good").unwrap());
        assert_eq!(
            StateStore::open(&dir).read(1, plugin).unwrap().unwrap(),
            b"good"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_read_roundtrip_is_content_addressed_and_verified() {
        let dir = temp_dir("roundtrip");
        let plugin = Path::new("C:/Plugins/Test.vst3");
        let mut store = StateStore::open(&dir);
        store.begin("txn-1");
        assert_eq!(store.write(7, 1, plugin, b"hello state").unwrap(), 11);
        store.finish().unwrap();
        assert_eq!(store.manifest().txn, "txn-1");
        assert_eq!(store.read(7, plugin).unwrap().unwrap(), b"hello state");

        let entry = store.entry(7).unwrap().clone();
        assert_eq!(entry.sha256.len(), 64);
        assert!(entry.file.starts_with("states/7-"));
        store.write(7, 1, plugin, b"hello state").unwrap();
        let count = fs::read_dir(dir.join("states")).unwrap().count();
        assert_eq!(count, 1);

        fs::write(dir.join(&entry.file), b"tampered").unwrap();
        assert!(store.read(7, plugin).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn manifest_survives_corruption_via_backup() {
        let dir = temp_dir("backup");
        let plugin = Path::new("C:/Plugins/Test.vst3");
        let mut store = StateStore::open(&dir);
        store.write(1, 1, plugin, b"one").unwrap();
        store.begin("t2");
        store.write(2, 2, plugin, b"two").unwrap();
        store.finish().unwrap();
        fs::write(dir.join("manifest.json"), b"{broken").unwrap();
        let store = StateStore::open(&dir);
        assert!(store.entry(1).is_some() || store.entry(2).is_some());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn quarantine_moves_file_and_drops_entry() {
        let dir = temp_dir("quarantine");
        let plugin = Path::new("C:/Plugins/Test.vst3");
        let mut store = StateStore::open(&dir);
        store.write(3, 1, plugin, b"bad").unwrap();
        let file = dir.join(&store.entry(3).unwrap().file);
        assert!(store.quarantine(3, 1, plugin));
        assert!(store.entry(3).is_none());
        assert!(!file.exists());
        assert_eq!(fs::read_dir(dir.join("quarantine")).unwrap().count(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prune_keeps_only_live_tracks() {
        let dir = temp_dir("prune");
        let plugin = Path::new("C:/Plugins/Test.vst3");
        let mut store = StateStore::open(&dir);
        store.write(1, 1, plugin, b"one").unwrap();
        store.write(2, 2, plugin, b"two").unwrap();
        let keep = HashSet::from([1]);
        store.prune(&keep).unwrap();
        assert!(store.entry(1).is_some());
        assert!(store.entry(2).is_none());
        assert_eq!(fs::read_dir(dir.join("states")).unwrap().count(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_file_is_migrated_to_uid_key() {
        let dir = temp_dir("legacy");
        let plugin = Path::new("C:/Plugins/Test.vst3");
        let path = state_file_path(&dir, TrackId(9), plugin);
        fs::write(&path, b"legacy bytes").unwrap();
        let mut store = StateStore::open(&dir);
        assert!(store.read(99, plugin).unwrap().is_none());
        assert_eq!(
            store.migrate_legacy(99, 9, plugin).unwrap().unwrap(),
            b"legacy bytes"
        );
        assert!(!path.exists(), "迁移后旧 TrackId 文件必须删掉");
        assert_eq!(store.read(99, plugin).unwrap().unwrap(), b"legacy bytes");

        // 删掉最大号轨再新建会复用 TrackId(9)，但 uid 不同，不能读到旧状态。
        let store = StateStore::open(&dir);
        assert!(store.read(100, plugin).unwrap().is_none());
        let _ = fs::remove_dir_all(&dir);
    }
}
