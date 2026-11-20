//! 单声道 PCM16 WAV 写出。音频轨将来要读采样，这里的写出先服务于录音工具。

use std::fs;
use std::path::Path;

pub fn write_mono_i16(path: &Path, samples: &[f32], sample_rate: u32) -> Result<(), String> {
    if sample_rate == 0 {
        return Err("采样率不能是 0".to_owned());
    }
    if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        fs::create_dir_all(dir).map_err(|err| format!("创建目录 {} 失败：{err}", dir.display()))?;
    }
    let data_len = samples.len() * 2;
    let riff_len = 36usize
        .checked_add(data_len)
        .ok_or_else(|| "录音太长，WAV 装不下".to_owned())?;
    if riff_len > u32::MAX as usize {
        return Err("录音太长，WAV 超过 4 GB".to_owned());
    }
    let mut bytes = Vec::with_capacity(44 + data_len);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(riff_len as u32).to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
    bytes.extend_from_slice(&1u16.to_le_bytes()); // mono
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&(data_len as u32).to_le_bytes());
    for sample in samples {
        let value = (sample.clamp(-1.0, 1.0) * 32_767.0).round() as i32;
        bytes.extend_from_slice(&(value as i16).to_le_bytes());
    }
    fs::write(path, bytes).map_err(|err| format!("写 {} 失败：{err}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_a_valid_header() {
        let path =
            std::env::temp_dir().join(format!("motiflow-record-test-{}.wav", std::process::id()));
        write_mono_i16(&path, &[0.0, 0.5, -0.5], 48_000).expect("write");
        let bytes = std::fs::read(&path).expect("read");
        let _ = std::fs::remove_file(&path);
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(u16::from_le_bytes([bytes[20..22][0], bytes[20..22][1]]), 1);
        assert_eq!(
            u32::from_le_bytes([
                bytes[24..28][0],
                bytes[24..28][1],
                bytes[24..28][2],
                bytes[24..28][3]
            ]),
            48_000
        );
        assert_eq!(bytes.len(), 44 + 6);
    }
}
