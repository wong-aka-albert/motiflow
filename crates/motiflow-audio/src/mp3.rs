//! 程序内 MP3 编码：LAME 绑定（`mp3lame-encoder`），不依赖任何外部工具。
//!
//! 用 LAME（libmp3lame）：320 kbps CBR、最高质量档。输入走工程自己的 [`crate::wav::read`]，16/24/32f 的 WAV 都行。
//!
//! 已知限制：WAV 整读进内存（和 FLAC 导入同一套解码），超长导出会占内存；
//! 真正流式编码等有需求再做。

use std::path::Path;

use mp3lame_encoder::{Bitrate, Builder, FlushNoGap, InterleavedPcm, Quality};

/// 把 `source`（WAV）编码成 `target`（MP3 320 kbps）。
pub fn encode_wav_to_mp3(source: &Path, target: &Path) -> Result<(), String> {
    let audio = crate::wav::read(source)?;
    if audio.channels == 0 || audio.channels > 2 {
        return Err(format!(
            "MP3 只支持单声道/立体声（当前 {} 声道）",
            audio.channels
        ));
    }
    if audio.samples.is_empty() {
        return Err("空音频不能编码成 MP3".to_owned());
    }

    let mut builder = Builder::new().ok_or_else(|| "初始化 LAME 失败".to_owned())?;
    builder = builder
        .with_num_channels(audio.channels as u8)
        .map_err(|err| format!("设置声道失败：{err}"))?
        .with_sample_rate(audio.sample_rate)
        .map_err(|err| format!("设置采样率失败：{err}"))?
        .with_brate(Bitrate::Kbps320)
        .map_err(|err| format!("设置码率失败：{err}"))?
        .with_quality(Quality::Best)
        .map_err(|err| format!("设置质量失败：{err}"))?;
    let mut encoder = builder
        .build()
        .map_err(|err| format!("启动 LAME 失败：{err}"))?;

    // LAME 的输入是 16-bit PCM；MP3 本身就是 16-bit 域，这里量化不影响最终音质。
    let pcm: Vec<i16> = audio
        .samples
        .iter()
        .map(|sample| (sample.clamp(-1.0, 1.0) * 32_767.0).round() as i16)
        .collect();

    let mut out: Vec<u8> = Vec::with_capacity(mp3lame_encoder::max_required_buffer_size(pcm.len()));
    encoder
        .encode_to_vec(InterleavedPcm(&pcm), &mut out)
        .map_err(|err| format!("MP3 编码失败：{err}"))?;
    encoder
        .flush_to_vec::<FlushNoGap>(&mut out)
        .map_err(|err| format!("MP3 收尾失败：{err}"))?;

    if let Some(dir) = target.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)
            .map_err(|err| format!("创建目录 {} 失败：{err}", dir.display()))?;
    }
    std::fs::write(target, &out).map_err(|err| format!("写 {} 失败：{err}", target.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wav::{WavEncoding, WavWriter};

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("motiflow-mp3-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(name)
    }

    #[test]
    fn mp3_encodes_and_decodes_back_to_the_same_duration() {
        let wav = temp("in.wav");
        let mp3 = temp("out.mp3");
        let decoded = temp("decoded.wav");
        for path in [&mp3, &decoded] {
            let _ = std::fs::remove_file(path);
        }

        let mut writer = WavWriter::create(&wav, 2, 44_100, WavEncoding::Pcm24).unwrap();
        let samples: Vec<f32> = (0..44_100 * 2)
            .map(|index| ((index as f32) * 0.02).sin() * 0.3)
            .collect();
        writer.write(&samples).unwrap();
        writer.finish().unwrap();

        encode_wav_to_mp3(&wav, &mp3).unwrap();
        let bytes = std::fs::read(&mp3).unwrap();
        assert!(bytes.len() > 1_000, "MP3 太小：{}", bytes.len());

        // 用同一套纯 Rust 解码器回读：MP3 有损，但时长不能变。
        crate::decode::decode_to_pcm24_wav(&mp3, &decoded).unwrap();
        let info = crate::wav::probe(&decoded).unwrap();
        assert_eq!(info.sample_rate, 44_100);
        assert_eq!(info.channels, 2);
        // 编码器前后会加/裁几十毫秒的延迟补偿，误差在 5% 以内即可。
        let expected = 44_100;
        let diff = (info.frames as i64 - expected).abs();
        assert!(
            diff < expected / 20,
            "时长偏差过大：{} vs {}",
            info.frames,
            expected
        );
    }
}
