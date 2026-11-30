//! 程序内 MP3 编码：纯 Rust 的 `rusty_mp3`，不依赖任何外部工具或原生库。
//!
//! 320 kbps CBR。输入走工程自己的 [`crate::wav::read`]，16/24/32f 的 WAV 都行。
//!
//! 已知限制：WAV 整读进内存（和 FLAC 导入同一套解码），超长导出会占内存；
//! 真正流式编码等有需求再做。

use std::path::Path;

use rusty_mp3::{Error as Mp3Error, Mp3Encoder, Mp3EncoderConfig};

/// 把 `source`（WAV）编码成 `target`（MP3 320 kbps）。
pub fn encode_wav_to_mp3(source: &Path, target: &Path) -> Result<(), String> {
    let mut audio = crate::wav::read(source)?;
    // MPEG-1 Layer III 最高只到 48 kHz。导出面板允许 96 kHz，给 MP3 时
    // 在这里落到 48 kHz，避免用户选了 96 kHz 才在编码阶段失败。
    if audio.sample_rate > 48_000 {
        audio = crate::wav::resample(&audio, 48_000);
    }
    if audio.channels == 0 || audio.channels > 2 {
        return Err(format!(
            "MP3 只支持单声道/立体声（当前 {} 声道）",
            audio.channels
        ));
    }
    if audio.samples.is_empty() {
        return Err("空音频不能编码成 MP3".to_owned());
    }

    let mut encoder = Mp3Encoder::new(Mp3EncoderConfig {
        bitrate_kbps: 320,
        vbr_quality: None,
    });
    encoder
        .push_pcm_f32(&audio.samples, audio.channels, audio.sample_rate)
        .map_err(|err| format!("MP3 编码失败：{err}"))?;
    encoder.finish();

    let mut out = Vec::new();
    loop {
        match encoder.next_packet() {
            Ok(packet) => out.extend_from_slice(&packet),
            Err(Mp3Error::Eof) => break,
            Err(Mp3Error::Again) => {
                return Err("MP3 编码器在收尾后仍要求更多输入".to_owned());
            }
            Err(err) => return Err(format!("MP3 收尾失败：{err}")),
        }
    }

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

    #[test]
    fn mp3_export_downsampled_96k_to_the_codec_limit() {
        let wav = temp("in-96k.wav");
        let mp3 = temp("out-96k.mp3");
        let decoded = temp("decoded-96k.wav");
        for path in [&mp3, &decoded] {
            let _ = std::fs::remove_file(path);
        }

        let mut writer = WavWriter::create(&wav, 2, 96_000, WavEncoding::Pcm24).unwrap();
        let samples: Vec<f32> = (0..96_000 * 2)
            .map(|index| ((index as f32) * 0.02).sin() * 0.3)
            .collect();
        writer.write(&samples).unwrap();
        writer.finish().unwrap();

        encode_wav_to_mp3(&wav, &mp3).unwrap();
        crate::decode::decode_to_pcm24_wav(&mp3, &decoded).unwrap();
        let info = crate::wav::probe(&decoded).unwrap();
        assert_eq!(info.sample_rate, 48_000);
        let diff = (info.frames as i64 - 48_000).abs();
        assert!(diff < 48_000 / 20, "时长偏差过大：{}", info.frames);
    }
}
