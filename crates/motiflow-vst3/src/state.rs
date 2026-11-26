//! 插件状态的信封与身份校验。
//!
//! VST3 的 state 是两段不透明字节：`IComponent::getState`（processor，真正决定
//! 音色/采样/效果链）和 `IEditController::getState`（controller，界面与参数视图）。
//! 磁盘上如果只写 `u32 + u32 + bytes`，既不知道这份状态属于哪个插件，也无法在
//! 长度字段损坏时给出可理解的错误。
//!
//! 这里定义 v2 信封：magic、版本、插件身份（路径 hash + class ID + 插件版本）和
//! 两段长度。旧的无头格式仍然能读，读到后下一次保存自动升级。
//!
//! **信封只负责字节布局**；真正的 `setState` 调用顺序在 `editor.rs`，因为那部分
//! 必须在 VST3 UI 线程上执行。

use std::path::Path;

/// `"MFV3ST\0\0"`。
pub const MAGIC: [u8; 8] = *b"MFV3ST\0\0";
/// 当前写入版本。
pub const VERSION: u16 = 2;
/// 单段上限。Kontakt 的音色 state 通常是几百 KB 到几 MB；256 MB 已经远超正常
/// 范围，用来挡住损坏/恶意长度字段。
pub const MAX_PART_BYTES: u64 = 256 * 1024 * 1024;
/// 读旧格式时的最小长度（两个 u32 长度）。
const LEGACY_HEADER: usize = 8;

/// 能唯一（在工程范围内）说明「这份状态属于哪个插件」的身份。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StateIdentity {
    /// 规范化模块路径的 hash。插件被移动/重装时允许路径变化，只记录不拒绝。
    pub plugin_hash: u64,
    /// `PClassInfo::cid`。这是插件真正的身份；不一致就拒绝恢复。
    pub class_id: [u8; 16],
    /// `PClassInfo2::version`。只做提示，不因此拒绝恢复。
    pub plugin_version: String,
}

impl StateIdentity {
    pub fn new(plugin_path: &Path, class_id: [u8; 16], plugin_version: impl Into<String>) -> Self {
        Self {
            plugin_hash: plugin_path_hash(plugin_path),
            class_id,
            plugin_version: plugin_version.into(),
        }
    }
}

/// 拆开后的两段状态。任一段都可以为空（插件可能只实现其中一个）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PluginStateParts {
    pub component: Vec<u8>,
    pub controller: Vec<u8>,
}

impl PluginStateParts {
    pub fn is_empty(&self) -> bool {
        self.component.is_empty() && self.controller.is_empty()
    }
}

/// 读状态失败的原因。调用方只需要一句能显示给用户的话，所以这里保留静态分类，
/// 由 `Display` 生成中文说明。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StateError {
    /// 既不是 v2 信封，也不是旧的 8 字节头。
    Unrecognized,
    /// 长度字段越界或与实际字节数不符。
    BadLength,
    /// 单段超过 [`MAX_PART_BYTES`]。
    TooLarge,
    /// 文件里的 class ID 与当前插件不一致。
    IdentityMismatch { expected: [u8; 16], found: [u8; 16] },
    /// 信封头声明了不认识的版本。
    UnsupportedVersion(u16),
}

impl std::fmt::Display for StateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unrecognized => f.write_str("不是可识别的 VST3 状态文件"),
            Self::BadLength => f.write_str("VST3 状态文件长度不匹配"),
            Self::TooLarge => f.write_str("VST3 状态文件过大，已拒绝读取"),
            Self::IdentityMismatch { expected, found } => write!(
                f,
                "插件身份不匹配（期望 {}，文件是 {}）",
                class_id_text(expected),
                class_id_text(found)
            ),
            Self::UnsupportedVersion(version) => {
                write!(f, "不支持的 VST3 状态信封版本 {version}")
            }
        }
    }
}

impl std::error::Error for StateError {}

/// 路径 hash：Windows 路径大小写不敏感，分隔符也统一。
///
/// 用 FNV-1a 而不是 `DefaultHasher`：后者的值不保证跨 Rust 版本稳定，而磁盘上
/// 的文件要能跨构建读回来。这里只把它当「同一安装位置」的线索，不承担安全职责。
pub fn plugin_path_hash(path: &Path) -> u64 {
    let text = path.to_string_lossy().replace('/', "\\").to_lowercase();
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// 把两段状态写成 v2 信封。两段都为空时返回空 `Vec`：这表示「插件没有导出
/// 任何状态」，与「导出了空状态」区分开，调用方据此决定是否覆盖旧文件。
pub fn encode(identity: &StateIdentity, component: &[u8], controller: &[u8]) -> Vec<u8> {
    if component.is_empty() && controller.is_empty() {
        return Vec::new();
    }
    let version = identity.plugin_version.as_bytes();
    let version_len = version.len().min(u16::MAX as usize);
    let version = &version[..version_len];
    let header_len = 8 + 2 + 2 + 4 + 8 + 16 + 2 + version.len() + 8 + 8;
    let mut out = Vec::with_capacity(header_len + component.len() + controller.len());
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&(header_len as u16).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // flags：留给以后（例如压缩）
    out.extend_from_slice(&identity.plugin_hash.to_le_bytes());
    out.extend_from_slice(&identity.class_id);
    out.extend_from_slice(&(version.len() as u16).to_le_bytes());
    out.extend_from_slice(version);
    out.extend_from_slice(&(component.len() as u64).to_le_bytes());
    out.extend_from_slice(&(controller.len() as u64).to_le_bytes());
    out.extend_from_slice(component);
    out.extend_from_slice(controller);
    out
}

/// 读一份状态。`identity` 是**当前**插件实例的身份：class ID 不一致直接拒绝，
/// 路径 hash / 版本不同只意味着插件被移动或升级，仍允许尝试恢复。
pub fn decode(bytes: &[u8], identity: &StateIdentity) -> Result<PluginStateParts, StateError> {
    if bytes.is_empty() {
        return Ok(PluginStateParts::default());
    }
    if bytes.len() >= LEGACY_HEADER && bytes[..8] == MAGIC {
        decode_v2(bytes, identity)
    } else {
        decode_legacy(bytes)
    }
}

fn decode_v2(bytes: &[u8], identity: &StateIdentity) -> Result<PluginStateParts, StateError> {
    // magic(8) + version(2) + header_len(2)
    if bytes.len() < 12 {
        return Err(StateError::BadLength);
    }
    let version = u16::from_le_bytes([bytes[8], bytes[9]]);
    if version != VERSION {
        return Err(StateError::UnsupportedVersion(version));
    }
    let header_len = usize::from(u16::from_le_bytes([bytes[10], bytes[11]]));
    // 头里至少要有 magic 到 version_len 的固定部分 + 两个长度字段。
    if header_len < 8 + 2 + 2 + 4 + 8 + 16 + 2 + 8 + 8 || header_len > bytes.len() {
        return Err(StateError::BadLength);
    }
    let mut cursor = 12usize;
    // flags 目前只占位，读的时候忽略值。
    if cursor + 4 > header_len {
        return Err(StateError::BadLength);
    }
    cursor += 4;
    if cursor + 8 > header_len {
        return Err(StateError::BadLength);
    }
    cursor += 8; // plugin_hash：路径变化不拒绝恢复
    if cursor + 16 > header_len {
        return Err(StateError::BadLength);
    }
    let found: [u8; 16] = bytes[cursor..cursor + 16]
        .try_into()
        .map_err(|_| StateError::BadLength)?;
    cursor += 16;
    if cursor + 2 > header_len {
        return Err(StateError::BadLength);
    }
    let version_len = usize::from(u16::from_le_bytes([bytes[cursor], bytes[cursor + 1]]));
    cursor += 2;
    if cursor + version_len > header_len {
        return Err(StateError::BadLength);
    }
    // plugin_version 只用于提示；这里不解析成 String 也可以，但保留校验。
    cursor += version_len;
    // 头尾固定字段：component_len(8) + controller_len(8)
    if cursor + 16 > header_len {
        return Err(StateError::BadLength);
    }
    if found != identity.class_id {
        return Err(StateError::IdentityMismatch {
            expected: identity.class_id,
            found,
        });
    }
    let component_len = u64::from_le_bytes(
        bytes[cursor..cursor + 8]
            .try_into()
            .map_err(|_| StateError::BadLength)?,
    );
    cursor += 8;
    let controller_len = u64::from_le_bytes(
        bytes[cursor..cursor + 8]
            .try_into()
            .map_err(|_| StateError::BadLength)?,
    );
    cursor += 8;
    if component_len > MAX_PART_BYTES || controller_len > MAX_PART_BYTES {
        return Err(StateError::TooLarge);
    }
    let component_len = component_len as usize;
    let controller_len = controller_len as usize;
    let end = cursor
        .checked_add(component_len)
        .and_then(|end| end.checked_add(controller_len))
        .ok_or(StateError::BadLength)?;
    if end != bytes.len() {
        return Err(StateError::BadLength);
    }
    Ok(PluginStateParts {
        component: bytes[cursor..cursor + component_len].to_vec(),
        controller: bytes[cursor + component_len..end].to_vec(),
    })
}

/// 旧格式：`component_len: u32 + controller_len: u32 + bytes`。
fn decode_legacy(bytes: &[u8]) -> Result<PluginStateParts, StateError> {
    if bytes.len() < LEGACY_HEADER {
        return Err(StateError::Unrecognized);
    }
    let component_len = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    let controller_len = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    let end = LEGACY_HEADER
        .checked_add(component_len)
        .and_then(|end| end.checked_add(controller_len))
        .ok_or(StateError::BadLength)?;
    if end != bytes.len() {
        return Err(StateError::BadLength);
    }
    Ok(PluginStateParts {
        component: bytes[LEGACY_HEADER..LEGACY_HEADER + component_len].to_vec(),
        controller: bytes[LEGACY_HEADER + component_len..end].to_vec(),
    })
}

fn class_id_text(id: &[u8; 16]) -> String {
    let mut text = String::with_capacity(32);
    for byte in id {
        text.push_str(&format!("{byte:02x}"));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity() -> StateIdentity {
        StateIdentity::new(Path::new(r"D:\VST3\Test.vst3"), [7; 16], "1.2.3")
    }

    #[test]
    fn v2_roundtrip_preserves_both_parts() {
        let bytes = encode(&identity(), b"component", b"controller");
        assert!(bytes.starts_with(&MAGIC));
        let parts = decode(&bytes, &identity()).expect("v2 应可读");
        assert_eq!(parts.component, b"component");
        assert_eq!(parts.controller, b"controller");
    }

    #[test]
    fn empty_state_stays_empty() {
        assert!(encode(&identity(), b"", b"").is_empty());
    }

    #[test]
    fn legacy_header_is_still_readable() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&3u32.to_le_bytes());
        bytes.extend_from_slice(&2u32.to_le_bytes());
        bytes.extend_from_slice(b"abc");
        bytes.extend_from_slice(b"de");
        let parts = decode(&bytes, &identity()).expect("旧格式应可读");
        assert_eq!(parts.component, b"abc");
        assert_eq!(parts.controller, b"de");
    }

    #[test]
    fn class_id_mismatch_is_rejected() {
        let bytes = encode(&identity(), b"component", b"");
        let mut other = identity();
        other.class_id = [9; 16];
        assert!(matches!(
            decode(&bytes, &other),
            Err(StateError::IdentityMismatch { .. })
        ));
    }

    #[test]
    fn moved_plugin_path_is_accepted() {
        let bytes = encode(&identity(), b"component", b"");
        let mut other = identity();
        other.plugin_hash = 12345;
        assert!(decode(&bytes, &other).is_ok());
    }

    #[test]
    fn truncated_or_oversized_payload_is_rejected() {
        let mut bytes = encode(&identity(), b"component", b"controller");
        let len = bytes.len();
        bytes.truncate(len - 1);
        assert!(decode(&bytes, &identity()).is_err());

        let bytes = encode(&identity(), b"component", b"");
        let mut bad = bytes.clone();
        // component_len 是头尾最后 16 字节里的前 8 个。
        let offset = bad.len() - 16 - b"component".len();
        bad[offset..offset + 8].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(matches!(
            decode(&bad, &identity()),
            Err(StateError::BadLength) | Err(StateError::TooLarge)
        ));
    }

    #[test]
    fn garbage_is_not_mistaken_for_state() {
        assert!(matches!(
            decode(b"not a state file at all", &identity()),
            Err(StateError::BadLength) | Err(StateError::Unrecognized)
        ));
    }

    #[test]
    fn path_hash_normalizes_case_and_separators() {
        let a = plugin_path_hash(Path::new(r"D:\VST3\Test.vst3"));
        let b = plugin_path_hash(Path::new("d:/vst3/test.vst3"));
        assert_eq!(a, b);
    }
}
