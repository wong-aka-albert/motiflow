//! 纯 Rust 解码：常见音频 → PCM24 WAV。
//!
//! 走 `symphonia`（MPL-2.0）：MP3/FLAC/AAC/OGG-Vorbis/ALAC/AIFF/CAF/WAV 都能解，
//! 不依赖任何外部工具。冷门格式（WMA/Opus/AC3…）不在编译进来的格式表里，
//! 返回 [`DecodeError::Unsupported`]，由调用方给出可读提示。
//!
//! 解码是逐包进行的，只在内存里保留「一包」的交错样本；写盘仍用工程自己的
//! [`WavWriter`]，所以导入结果和录音/导出用的是同一套 PCM24 编码。

use std::fs::File;
use std::path::Path;

use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

use crate::wav::{WavEncoding, WavWriter};

/// 原生解码的结果。`Unsupported` = 我们不支持这种格式；`Failed` = 支持这种
/// 格式但文件本身有问题。两者给用户的提示不一样。
#[derive(Debug)]
pub enum DecodeError {
    Unsupported(String),
    Failed(String),
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported(message) | Self::Failed(message) => f.write_str(message),
        }
    }
}

/// 把 `source` 解成 PCM24 WAV 写到 `target`。
pub fn decode_to_pcm24_wav(source: &Path, target: &Path) -> Result<(), DecodeError> {
    let file = File::open(source)
        .map_err(|err| DecodeError::Failed(format!("打开 {} 失败：{err}", source.display())))?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());

    let mut hint = Hint::new();
    if let Some(extension) = source.extension().and_then(|ext| ext.to_str()) {
        hint.with_extension(extension);
    }
    let mut format = symphonia::default::get_probe()
        .probe(
            &hint,
            stream,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|err| DecodeError::Unsupported(format!("认不出这个容器：{err}")))?;

    let track = format
        .default_track(TrackType::Audio)
        .ok_or_else(|| DecodeError::Unsupported("文件里没有音频轨".to_owned()))?;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|params| params.audio())
        .ok_or_else(|| DecodeError::Unsupported("没有可用的音频编码参数".to_owned()))?;
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(params, &AudioDecoderOptions::default())
        .map_err(|err| DecodeError::Unsupported(format!("不支持的编码：{err}")))?;
    let track_id = track.id;

    let mut writer: Option<WavWriter> = None;
    let mut buffer: Vec<f32> = Vec::new();
    loop {
        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            // 链式 OGG 会要求重建解码器；导入按「读到哪算哪」处理。
            Err(SymphoniaError::ResetRequired) => break,
            Err(err) => return Err(DecodeError::Failed(format!("读包失败：{err}"))),
        };
        if packet.track_id != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(audio) => {
                let spec = audio.spec();
                let channels = spec.channels().count();
                if channels == 0 || channels > 2 {
                    return Err(DecodeError::Unsupported(format!(
                        "{channels} 声道（工程只接受单声道/立体声）"
                    )));
                }
                if writer.is_none() {
                    writer = Some(
                        WavWriter::create(target, channels as u16, spec.rate(), WavEncoding::Pcm24)
                            .map_err(DecodeError::Failed)?,
                    );
                }
                buffer.resize(audio.samples_interleaved(), 0.0);
                audio.copy_to_slice_interleaved(&mut buffer);
                if let Some(writer) = writer.as_mut() {
                    writer.write(&buffer).map_err(DecodeError::Failed)?;
                }
            }
            // 单个坏包跳过：不因为一帧解码失败丢掉整段。
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(err) => return Err(DecodeError::Failed(format!("解码失败：{err}"))),
        }
    }

    let Some(writer) = writer else {
        return Err(DecodeError::Failed("没有解出任何音频".to_owned()));
    };
    writer.finish().map_err(DecodeError::Failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("motiflow-decode-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(name)
    }

    fn write_source_wav(path: &Path, frames: usize) {
        let mut writer = WavWriter::create(path, 2, 48_000, WavEncoding::Pcm24).unwrap();
        let samples: Vec<f32> = (0..frames * 2)
            .map(|index| ((index as f32) * 0.01).sin() * 0.5)
            .collect();
        writer.write(&samples).unwrap();
        writer.finish().unwrap();
    }

    #[test]
    fn decodes_wav_through_the_same_path() {
        let source = temp("plain.wav");
        let target = temp("plain-out.wav");
        let _ = std::fs::remove_file(&target);
        write_source_wav(&source, 480);
        decode_to_pcm24_wav(&source, &target).expect("WAV 应该能解");
        let info = crate::wav::probe(&target).unwrap();
        assert_eq!(info.channels, 2);
        assert_eq!(info.sample_rate, 48_000);
        assert_eq!(info.frames, 480);
    }

    /// FLAC 解码不需要任何外部工具：仓库里带了一个 0.2 秒的样本。
    #[test]
    fn decodes_the_checked_in_flac_fixture() {
        let fixture =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tiny.flac");
        let target = temp("fixture-out.wav");
        let _ = std::fs::remove_file(&target);
        decode_to_pcm24_wav(&fixture, &target).expect("FLAC 应该能解");
        let info = crate::wav::probe(&target).unwrap();
        assert_eq!(info.sample_rate, 44_100);
        assert_eq!(info.channels, 2);
        assert_eq!(info.frames, 8_820, "0.2 秒 @ 44.1 kHz");
    }

    /// 不认识的格式要明确返回 Unsupported（由上层给出可读提示），不能 panic。
    #[test]
    fn unknown_containers_are_reported_as_unsupported() {
        let source = temp("fake.wma");
        std::fs::write(&source, b"not an audio file").unwrap();
        match decode_to_pcm24_wav(&source, &temp("fake-out.wav")) {
            Err(DecodeError::Unsupported(_)) => {}
            other => panic!("应报 Unsupported，实际：{other:?}"),
        }
    }
}
