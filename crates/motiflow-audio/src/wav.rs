//! WAV 读写、重采样与波形峰值。
//!
//! 工程只保存路径；这里负责把文件变成引擎/UI 能用的 PCM。格式支持范围刻意
//! 收窄到「音频轨真的会用到的」：PCM16/24/32、Float32、单/双声道。
//! 不支持的类型明确报错，不做静默降级。

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

/// 解码后的交错 PCM。帧数 = `samples.len() / channels`。
#[derive(Clone, Debug)]
pub struct DecodedAudio {
    pub sample_rate: u32,
    pub channels: u16,
    pub samples: Vec<f32>,
}

impl DecodedAudio {
    pub fn frames(&self) -> usize {
        if self.channels == 0 {
            0
        } else {
            self.samples.len() / usize::from(self.channels)
        }
    }

    pub fn duration_sec(&self) -> f64 {
        if self.sample_rate == 0 {
            0.0
        } else {
            self.frames() as f64 / f64::from(self.sample_rate)
        }
    }
}

/// 波形峰值：每 `frames_per_bucket` 帧一个桶，存单声道混音的 min/max。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AudioPeaks {
    pub frames_per_bucket: u32,
    pub min: Vec<f32>,
    pub max: Vec<f32>,
}

impl AudioPeaks {
    pub fn len(&self) -> usize {
        self.min.len().min(self.max.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 取单个源帧所在的峰值桶。
    pub fn around_frame(&self, frame: u64) -> Option<(f32, f32)> {
        if self.frames_per_bucket == 0 {
            return None;
        }
        let index = (frame / u64::from(self.frames_per_bucket)) as usize;
        if index >= self.len() {
            return None;
        }
        Some((self.min[index], self.max[index]))
    }

    /// 汇总半开源帧区间 `[start_frame, end_frame)` 覆盖的所有峰值桶。
    /// 一个像素列通常覆盖很多帧，不能只抽查列首的一个桶，否则会漏掉响度峰值。
    pub fn range(&self, start_frame: u64, end_frame: u64) -> Option<(f32, f32)> {
        let bucket = u64::from(self.frames_per_bucket);
        if bucket == 0 || start_frame >= end_frame || self.is_empty() {
            return None;
        }
        let first = usize::try_from(start_frame / bucket).ok()?;
        if first >= self.len() {
            return None;
        }
        let last = usize::try_from((end_frame - 1) / bucket)
            .ok()?
            .min(self.len() - 1);
        let mut lo = self.min[first];
        let mut hi = self.max[first];
        for index in first + 1..=last {
            lo = lo.min(self.min[index]);
            hi = hi.max(self.max[index]);
        }
        Some((lo, hi))
    }
}

/// WAV 头信息，不读采样数据。导入时用它避免在 UI 线程读整个文件。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioInfo {
    pub sample_rate: u32,
    pub channels: u16,
    pub frames: u64,
}

/// 只解析头部：fmt + data 的长度。支持 fmt 在 data 前后的常规文件。
pub fn probe(path: &Path) -> Result<AudioInfo, String> {
    use std::io::{BufReader, Read, Seek};
    let file = File::open(path).map_err(|err| format!("读取 {} 失败：{err}", path.display()))?;
    let total = file.metadata().map(|m| m.len()).unwrap_or(0);
    let mut reader = BufReader::new(file);
    let mut header = [0u8; 12];
    reader
        .read_exact(&mut header)
        .map_err(|err| format!("读取 {} 头失败：{err}", path.display()))?;
    if &header[0..4] != b"RIFF" || &header[8..12] != b"WAVE" {
        return Err("不是 RIFF/WAVE 文件".to_owned());
    }
    let mut fmt: Option<WavFormat> = None;
    let mut data_len: Option<u64> = None;
    let mut pos = 12u64;
    let mut chunk_header = [0u8; 8];
    while pos + 8 <= total {
        reader
            .seek(SeekFrom::Start(pos))
            .and_then(|_| reader.read_exact(&mut chunk_header))
            .map_err(|err| format!("读取 WAV chunk 失败：{err}"))?;
        let id = [
            chunk_header[0],
            chunk_header[1],
            chunk_header[2],
            chunk_header[3],
        ];
        let len = u32::from_le_bytes([
            chunk_header[4],
            chunk_header[5],
            chunk_header[6],
            chunk_header[7],
        ]) as u64;
        let body = pos + 8;
        if body + len > total {
            return Err(format!(
                "WAV chunk「{}」越界：声明 {len} 字节，文件只剩 {}",
                String::from_utf8_lossy(&id),
                total - body
            ));
        }
        match &id {
            b"fmt " => {
                let mut bytes = vec![0u8; len.min(64) as usize];
                reader
                    .read_exact(&mut bytes)
                    .map_err(|err| format!("读取 fmt chunk 失败：{err}"))?;
                fmt = Some(parse_fmt(&bytes)?);
            }
            b"data" => data_len = Some(len),
            _ => {}
        }
        if fmt.is_some() && data_len.is_some() {
            break;
        }
        pos = body + len + (len & 1);
    }
    let fmt = fmt.ok_or_else(|| "缺少 fmt chunk".to_owned())?;
    let data_len = data_len.ok_or_else(|| "缺少 data chunk".to_owned())?;
    let frame_bytes = u64::from(fmt.channels) * fmt.bytes_per_sample as u64;
    if frame_bytes == 0 {
        return Err("WAV 格式的声道/位深为 0".to_owned());
    }
    Ok(AudioInfo {
        sample_rate: fmt.sample_rate,
        channels: fmt.channels,
        frames: data_len / frame_bytes,
    })
}

/// 读一个 WAV。会拒绝超大文件，避免手滑打开一个 4 GB 的录音把内存打满。
pub fn read(path: &Path) -> Result<DecodedAudio, String> {
    const MAX_BYTES: u64 = 1024 * 1024 * 1024;
    let meta = fs::metadata(path).map_err(|err| format!("读取 {} 失败：{err}", path.display()))?;
    if meta.len() > MAX_BYTES {
        return Err(format!("音频文件 {} 超过 1 GB，暂不支持", path.display()));
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    File::open(path)
        .and_then(|mut file| file.read_to_end(&mut bytes))
        .map_err(|err| format!("读取 {} 失败：{err}", path.display()))?;
    decode_wav(&bytes).map_err(|err| format!("{}：{err}", path.display()))
}

fn decode_wav(bytes: &[u8]) -> Result<DecodedAudio, String> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("不是 RIFF/WAVE 文件".to_owned());
    }
    let mut pos = 12usize;
    let mut fmt: Option<WavFormat> = None;
    let mut data: Option<&[u8]> = None;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let len = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
        pos += 8;
        let end = pos
            .checked_add(len)
            .ok_or_else(|| "WAV chunk 长度溢出".to_owned())?;
        if end > bytes.len() {
            return Err(format!(
                "WAV chunk「{}」越界：声明 {} 字节，实际只剩 {}",
                String::from_utf8_lossy(id),
                len,
                bytes.len().saturating_sub(pos)
            ));
        }
        match id {
            b"fmt " => fmt = Some(parse_fmt(&bytes[pos..end])?),
            b"data" => data = Some(&bytes[pos..end]),
            _ => {}
        }
        // chunk 按 2 字节对齐，奇数长度后面有一个 padding 字节。
        pos = end + (len & 1);
    }
    let fmt = fmt.ok_or_else(|| "缺少 fmt chunk".to_owned())?;
    let data = data.ok_or_else(|| "缺少 data chunk".to_owned())?;
    if fmt.channels == 0 {
        return Err("声道数为 0".to_owned());
    }
    if fmt.sample_rate == 0 {
        return Err("采样率为 0".to_owned());
    }
    if fmt.bytes_per_sample == 0 {
        return Err("样本位深为 0".to_owned());
    }
    let frame_bytes = usize::from(fmt.channels) * fmt.bytes_per_sample;
    let frames = data.len() / frame_bytes;
    if frames == 0 {
        return Err("data chunk 是空的".to_owned());
    }
    let mut samples = Vec::with_capacity(frames * usize::from(fmt.channels));
    for frame in 0..frames {
        for channel in 0..usize::from(fmt.channels) {
            let at = frame * frame_bytes + channel * fmt.bytes_per_sample;
            let sample = match (fmt.kind, fmt.bytes_per_sample) {
                (SampleKind::Pcm, 1) => (f32::from(data[at]) - 128.0) / 128.0,
                (SampleKind::Pcm, 2) => {
                    f32::from(i16::from_le_bytes([data[at], data[at + 1]])) / 32_768.0
                }
                (SampleKind::Pcm, 3) => {
                    let value = i32::from_le_bytes([data[at], data[at + 1], data[at + 2], 0]);
                    // 符号扩展到 24 bit 再归一化。
                    let value = (value << 8) >> 8;
                    value as f32 / 8_388_608.0
                }
                (SampleKind::Pcm, 4) => {
                    let value =
                        i32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]);
                    value as f32 / 2_147_483_648.0
                }
                (SampleKind::Float, 4) => {
                    f32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
                }
                _ => {
                    return Err(format!(
                        "暂不支持 {}-bit {:?} WAV",
                        fmt.bytes_per_sample * 8,
                        fmt.kind
                    ));
                }
            };
            samples.push(sample.clamp(-1.0, 1.0));
        }
    }
    Ok(DecodedAudio {
        sample_rate: fmt.sample_rate,
        channels: fmt.channels,
        samples,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SampleKind {
    Pcm,
    Float,
}

#[derive(Clone, Copy, Debug)]
struct WavFormat {
    channels: u16,
    sample_rate: u32,
    bytes_per_sample: usize,
    kind: SampleKind,
}

fn parse_fmt(bytes: &[u8]) -> Result<WavFormat, String> {
    if bytes.len() < 16 {
        return Err("fmt chunk 小于 16 字节".to_owned());
    }
    let mut tag = u16::from_le_bytes([bytes[0], bytes[1]]);
    let channels = u16::from_le_bytes([bytes[2], bytes[3]]);
    let sample_rate = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
    let bits = u16::from_le_bytes([bytes[14], bytes[15]]);
    if tag == 0xFFFE {
        // WAVE_FORMAT_EXTENSIBLE：SubFormat GUID 的前两个字节就是真实 tag。
        if bytes.len() < 40 {
            return Err("WAVE_FORMAT_EXTENSIBLE 的 fmt chunk 太短".to_owned());
        }
        tag = u16::from_le_bytes([bytes[24], bytes[25]]);
    }
    let kind = match tag {
        1 => SampleKind::Pcm,
        3 => SampleKind::Float,
        _ => return Err(format!("不支持的 WAV 编码 tag={tag}")),
    };
    if bits == 0 || !bits.is_multiple_of(8) {
        return Err(format!("不支持的位深 {bits}"));
    }
    Ok(WavFormat {
        channels,
        sample_rate,
        bytes_per_sample: usize::from(bits / 8),
        kind,
    })
}

/// 线性重采样到目标采样率。声道数不变；同采样率时原样返回。
pub fn resample(audio: &DecodedAudio, target_rate: u32) -> DecodedAudio {
    if target_rate == 0 || audio.sample_rate == target_rate || audio.frames() == 0 {
        return audio.clone();
    }
    let channels = usize::from(audio.channels);
    let src_frames = audio.frames();
    let ratio = f64::from(audio.sample_rate) / f64::from(target_rate);
    let out_frames = ((src_frames as f64) * f64::from(target_rate) / f64::from(audio.sample_rate))
        .round() as usize;
    let mut samples = Vec::with_capacity(out_frames * channels);
    for frame in 0..out_frames {
        let src = frame as f64 * ratio;
        let i0 = src.floor() as usize;
        let i1 = (i0 + 1).min(src_frames.saturating_sub(1));
        let frac = (src - i0 as f64) as f32;
        for channel in 0..channels {
            let a = audio.samples[i0 * channels + channel];
            let b = audio.samples[i1 * channels + channel];
            samples.push(a + (b - a) * frac);
        }
    }
    DecodedAudio {
        sample_rate: target_rate,
        channels: audio.channels,
        samples,
    }
}

/// 把一段单声道补录写进已有片段，保留补录区之前和之后的采样。
///
/// `base` 必须已经裁到片段使用的源范围、重采样到 `sample_rate`；`None` 表示
/// 手动建立的空白区域，此时用 `empty_frames` 个静音帧作为底。原片段是双声道时，
/// 新输入等幅写入左右声道，不会把其余旧采样折叠成单声道。
pub fn punch_in_mono(
    base: Option<&DecodedAudio>,
    empty_frames: usize,
    replacement: &[f32],
    at: usize,
    sample_rate: u32,
) -> Result<DecodedAudio, String> {
    if sample_rate == 0 {
        return Err("补录采样率为 0".to_owned());
    }
    let channels = base.map_or(1, |audio| usize::from(audio.channels));
    if !(1..=2).contains(&channels) {
        return Err("补录只支持单声道或双声道片段".to_owned());
    }
    if base.is_some_and(|audio| audio.sample_rate != sample_rate) {
        return Err("补录前必须先把原片段重采样到录音采样率".to_owned());
    }
    let frames = base.map_or(empty_frames, DecodedAudio::frames);
    if at > frames || replacement.len() > frames - at {
        return Err("补录范围超出目标片段".to_owned());
    }
    let sample_count = frames
        .checked_mul(channels)
        .ok_or_else(|| "补录片段过长".to_owned())?;
    let mut samples = base.map_or_else(|| vec![0.0; sample_count], |audio| audio.samples.clone());
    for (offset, sample) in replacement.iter().copied().enumerate() {
        let frame = at + offset;
        for channel in 0..channels {
            samples[frame * channels + channel] = sample;
        }
    }
    Ok(DecodedAudio {
        sample_rate,
        channels: channels as u16,
        samples,
    })
}

/// 计算波形峰值。多声道先混成单声道（等权平均），每 `frames_per_bucket` 帧一个桶。
pub fn compute_peaks(audio: &DecodedAudio, frames_per_bucket: u32) -> AudioPeaks {
    let bucket = frames_per_bucket.max(1) as usize;
    let channels = usize::from(audio.channels).max(1);
    let frames = audio.frames();
    let buckets = frames.div_ceil(bucket);
    let mut min = vec![0.0f32; buckets];
    let mut max = vec![0.0f32; buckets];
    for (index, slot) in min.iter_mut().enumerate() {
        let start = index * bucket;
        let end = ((index + 1) * bucket).min(frames);
        let mut lo = 1.0f32;
        let mut hi = -1.0f32;
        for frame in start..end {
            let mut sum = 0.0f32;
            for channel in 0..channels {
                sum += audio.samples[frame * channels + channel];
            }
            let sample = sum / channels as f32;
            lo = lo.min(sample);
            hi = hi.max(sample);
        }
        if start < end {
            *slot = lo;
            max[index] = hi;
        }
    }
    AudioPeaks {
        frames_per_bucket: bucket as u32,
        min,
        max,
    }
}

/// 写文件的采样编码。录音固定 PCM24；导出可选。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WavEncoding {
    /// 16 bit 定点：兼容性最好、体积最小（量化噪声约 -96 dBFS）。
    Pcm16,
    /// 24 bit 定点：工程内部统一格式，录音和导入都用它。
    #[default]
    Pcm24,
    /// 32 bit 浮点：不再量化，但部分老播放器不认。
    Float32,
}

impl WavEncoding {
    pub const ALL: [Self; 3] = [Self::Pcm16, Self::Pcm24, Self::Float32];

    pub fn bits(self) -> u16 {
        match self {
            Self::Pcm16 => 16,
            Self::Pcm24 => 24,
            Self::Float32 => 32,
        }
    }

    pub fn bytes_per_sample(self) -> usize {
        usize::from(self.bits() / 8)
    }

    /// RIFF `fmt` 里的编码 tag：1 = 整数 PCM，3 = IEEE float。
    fn tag(self) -> u16 {
        match self {
            Self::Pcm16 | Self::Pcm24 => 1,
            Self::Float32 => 3,
        }
    }

    /// 给 UI/日志看的中文名。
    pub fn label(self) -> &'static str {
        match self {
            Self::Pcm16 => "16 bit PCM",
            Self::Pcm24 => "24 bit PCM",
            Self::Float32 => "32 bit 浮点",
        }
    }

    pub fn extension(self) -> &'static str {
        "wav"
    }
}

/// 流式写 WAV。先写占位头，收尾时回填长度。
///
/// 小端、无扩展头；PCM/Float 都能被常见播放器和本文件的 [`read`] 读回来。
pub struct WavWriter {
    file: File,
    channels: u16,
    sample_rate: u32,
    encoding: WavEncoding,
    data_bytes: u64,
}

impl WavWriter {
    pub fn create(
        path: &Path,
        channels: u16,
        sample_rate: u32,
        encoding: WavEncoding,
    ) -> Result<Self, String> {
        if channels == 0 || channels > 2 {
            return Err(format!("声道数必须是 1 或 2（当前 {channels}）"));
        }
        if sample_rate == 0 {
            return Err("采样率不能是 0".to_owned());
        }
        if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            fs::create_dir_all(dir)
                .map_err(|err| format!("创建目录 {} 失败：{err}", dir.display()))?;
        }
        let mut file =
            File::create(path).map_err(|err| format!("创建 {} 失败：{err}", path.display()))?;
        write_header(&mut file, channels, sample_rate, encoding, 0)?;
        Ok(Self {
            file,
            channels,
            sample_rate,
            encoding,
            data_bytes: 0,
        })
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn encoding(&self) -> WavEncoding {
        self.encoding
    }

    pub fn frames(&self) -> u64 {
        let block = u64::from(self.channels) * self.encoding.bytes_per_sample() as u64;
        self.data_bytes.checked_div(block).unwrap_or(0)
    }

    /// 追加交错 f32 采样。定点格式超出 `[-1, 1]` 会被硬削顶（录音已经太响）；
    /// 浮点格式原样写，NaN/Inf 记为 0，避免写坏文件头之外的数据。
    pub fn write(&mut self, interleaved: &[f32]) -> Result<(), String> {
        let width = self.encoding.bytes_per_sample();
        let mut bytes = Vec::with_capacity(interleaved.len() * width);
        for sample in interleaved {
            let sample = if sample.is_finite() { *sample } else { 0.0 };
            match self.encoding {
                WavEncoding::Pcm16 => {
                    let value = (sample.clamp(-1.0, 1.0) * 32_767.0).round() as i16;
                    bytes.extend_from_slice(&value.to_le_bytes());
                }
                WavEncoding::Pcm24 => {
                    let value = (sample.clamp(-1.0, 1.0) * 8_388_607.0).round() as i32;
                    bytes.extend_from_slice(&value.to_le_bytes()[..3]);
                }
                WavEncoding::Float32 => bytes.extend_from_slice(&sample.to_le_bytes()),
            }
        }
        self.file
            .write_all(&bytes)
            .map_err(|err| format!("写音频数据失败：{err}"))?;
        self.data_bytes = self
            .data_bytes
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| "音频太长，WAV 超过 4 GB".to_owned())?;
        if self.data_bytes + 36 > u64::from(u32::MAX) {
            return Err("音频太长，WAV 超过 4 GB".to_owned());
        }
        Ok(())
    }

    /// 回填 RIFF/data 长度并刷盘。调用后 writer 不再可用。
    pub fn finish(mut self) -> Result<(), String> {
        self.file
            .seek(SeekFrom::Start(0))
            .map_err(|err| format!("回写 WAV 头失败：{err}"))?;
        write_header(
            &mut self.file,
            self.channels,
            self.sample_rate,
            self.encoding,
            self.data_bytes,
        )?;
        self.file
            .sync_all()
            .map_err(|err| format!("刷盘失败：{err}"))
    }
}

/// 流式写 PCM24 WAV。录音路径专用；等价于固定 [`WavEncoding::Pcm24`] 的
/// [`WavWriter`]，保留这个名字是为了不动已验证的录音调用点。
pub struct Pcm24Writer {
    inner: WavWriter,
}

impl Pcm24Writer {
    pub fn create(path: &Path, channels: u16, sample_rate: u32) -> Result<Self, String> {
        Ok(Self {
            inner: WavWriter::create(path, channels, sample_rate, WavEncoding::Pcm24)?,
        })
    }

    pub fn channels(&self) -> u16 {
        self.inner.channels()
    }

    pub fn sample_rate(&self) -> u32 {
        self.inner.sample_rate()
    }

    pub fn frames(&self) -> u64 {
        self.inner.frames()
    }

    pub fn write(&mut self, interleaved: &[f32]) -> Result<(), String> {
        self.inner.write(interleaved)
    }

    pub fn finish(self) -> Result<(), String> {
        self.inner.finish()
    }
}

fn write_header(
    file: &mut File,
    channels: u16,
    sample_rate: u32,
    encoding: WavEncoding,
    data_bytes: u64,
) -> Result<(), String> {
    let block_align = u32::from(channels) * encoding.bytes_per_sample() as u32;
    let byte_rate = sample_rate
        .checked_mul(block_align)
        .ok_or_else(|| "采样率/声道数组合溢出".to_owned())?;
    let riff = 36u64 + data_bytes;
    if riff > u64::from(u32::MAX) {
        return Err("WAV 超过 4 GB".to_owned());
    }
    let mut header = Vec::with_capacity(44);
    header.extend_from_slice(b"RIFF");
    header.extend_from_slice(&(riff as u32).to_le_bytes());
    header.extend_from_slice(b"WAVE");
    header.extend_from_slice(b"fmt ");
    header.extend_from_slice(&16u32.to_le_bytes());
    header.extend_from_slice(&encoding.tag().to_le_bytes());
    header.extend_from_slice(&channels.to_le_bytes());
    header.extend_from_slice(&sample_rate.to_le_bytes());
    header.extend_from_slice(&byte_rate.to_le_bytes());
    header.extend_from_slice(&(block_align as u16).to_le_bytes());
    header.extend_from_slice(&encoding.bits().to_le_bytes());
    header.extend_from_slice(b"data");
    header.extend_from_slice(&(data_bytes.min(u64::from(u32::MAX)) as u32).to_le_bytes());
    file.write_all(&header)
        .map_err(|err| format!("写 WAV 头失败：{err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("motiflow-wav-{}-{name}.wav", std::process::id()))
    }

    #[test]
    fn pcm24_roundtrip_is_sample_accurate() {
        let path = temp("roundtrip");
        let mut writer = Pcm24Writer::create(&path, 2, 48_000).unwrap();
        let input = [0.0, 0.5, -0.5, 0.25, -0.25, 1.0];
        writer.write(&input).unwrap();
        writer.finish().unwrap();
        let decoded = read(&path).unwrap();
        let _ = fs::remove_file(&path);
        assert_eq!(decoded.channels, 2);
        assert_eq!(decoded.frames(), 3);
        for (a, b) in decoded.samples.iter().zip(input.iter()) {
            assert!((a - b).abs() < 1e-5, "{a} != {b}");
        }
    }

    #[test]
    fn every_encoding_roundtrips_through_the_reader() {
        let input = [0.0f32, 0.5, -0.5, 1.0, -1.0, 0.25];
        for encoding in WavEncoding::ALL {
            let path = temp(&format!("encoding-{}", encoding.bits()));
            let mut writer = WavWriter::create(&path, 2, 48_000, encoding).unwrap();
            assert_eq!(writer.encoding(), encoding);
            writer.write(&input).unwrap();
            writer.finish().unwrap();

            let info = probe(&path).unwrap();
            assert_eq!(info.sample_rate, 48_000, "{encoding:?}");
            assert_eq!(info.channels, 2, "{encoding:?}");
            assert_eq!(info.frames, 3, "{encoding:?}");

            let decoded = read(&path).unwrap();
            let _ = fs::remove_file(&path);
            assert_eq!(decoded.channels, 2, "{encoding:?}");
            assert_eq!(decoded.frames(), 3, "{encoding:?}");
            // 16 bit 的量化步长约 3e-5；24 bit / 浮点要精确得多。
            let tolerance = if encoding == WavEncoding::Pcm16 {
                1e-4
            } else {
                1e-6
            };
            for (a, b) in decoded.samples.iter().zip(input.iter()) {
                assert!(
                    (a - b).abs() <= tolerance,
                    "{encoding:?}: {a} != {b}（容差 {tolerance}）"
                );
            }
        }
    }

    #[test]
    fn float_encoding_keeps_samples_above_full_scale() {
        let path = temp("float-overs");
        let mut writer = WavWriter::create(&path, 1, 48_000, WavEncoding::Float32).unwrap();
        writer.write(&[1.5, -1.5]).unwrap();
        writer.finish().unwrap();
        let bytes = fs::read(&path).unwrap();
        let _ = fs::remove_file(&path);
        // 头 44 字节之后就是两个 f32；浮点不做削顶，过载原样留在文件里。
        assert_eq!(bytes.len(), 44 + 8);
        let first = f32::from_le_bytes(bytes[44..48].try_into().unwrap());
        assert_eq!(first, 1.5);
    }

    #[test]
    fn probe_reads_header_without_decoding() {
        let path = temp("probe");
        let mut writer = Pcm24Writer::create(&path, 2, 44_100).unwrap();
        writer.write(&[0.0; 441]).unwrap();
        writer.finish().unwrap();
        let info = probe(&path).unwrap();
        let _ = fs::remove_file(&path);
        assert_eq!(info.sample_rate, 44_100);
        assert_eq!(info.channels, 2);
        assert_eq!(info.frames, 220);
    }

    #[test]
    fn resampling_keeps_duration_and_channels() {
        let audio = DecodedAudio {
            sample_rate: 44_100,
            channels: 2,
            samples: (0..44_100 * 2).map(|i| (i % 100) as f32 / 100.0).collect(),
        };
        let out = resample(&audio, 48_000);
        assert_eq!(out.sample_rate, 48_000);
        assert_eq!(out.channels, 2);
        let expected = 48_000;
        assert!((out.frames() as i64 - expected as i64).abs() <= 1);
    }

    #[test]
    fn peaks_cover_every_bucket() {
        let audio = DecodedAudio {
            sample_rate: 4,
            channels: 1,
            samples: vec![0.0, 0.5, -0.5, 1.0, -1.0],
        };
        let peaks = compute_peaks(&audio, 2);
        assert_eq!(peaks.len(), 3);
        assert_eq!(peaks.min[0], 0.0);
        assert_eq!(peaks.max[0], 0.5);
        assert_eq!(peaks.min[1], -0.5);
        assert_eq!(peaks.max[1], 1.0);
        assert_eq!(peaks.min[2], -1.0);
        assert_eq!(peaks.max[2], -1.0);
    }

    #[test]
    fn punch_in_preserves_the_prefix_suffix_and_stereo_channels() {
        let base = DecodedAudio {
            sample_rate: 48_000,
            channels: 2,
            samples: vec![0.1, -0.1, 0.2, -0.2, 0.3, -0.3, 0.4, -0.4],
        };
        let out = punch_in_mono(Some(&base), 0, &[0.8, -0.8], 1, 48_000).unwrap();
        assert_eq!(
            out.samples,
            vec![0.1, -0.1, 0.8, 0.8, -0.8, -0.8, 0.4, -0.4]
        );
        assert_eq!(out.channels, 2);
    }

    #[test]
    fn punching_an_empty_region_keeps_the_unrecorded_tail_silent() {
        let out = punch_in_mono(None, 5, &[0.5, -0.5], 1, 48_000).unwrap();
        assert_eq!(out.samples, vec![0.0, 0.5, -0.5, 0.0, 0.0]);
        assert_eq!(out.frames(), 5);
        assert!(punch_in_mono(None, 2, &[0.5, -0.5], 1, 48_000).is_err());
    }

    #[test]
    fn peak_range_keeps_loud_buckets_that_single_column_sampling_missed() {
        let mut samples = vec![0.01f32; 1_024];
        samples[600] = 0.9;
        samples[700] = -0.8;
        let peaks = compute_peaks(
            &DecodedAudio {
                sample_rate: 48_000,
                channels: 1,
                samples,
            },
            256,
        );

        // 旧画法一列只看列首：这里只能看到 0.01，误以为整列都很安静。
        assert_eq!(peaks.around_frame(0), Some((0.01, 0.01)));
        // 同一列覆盖 1024 帧时必须汇总所有桶，不能漏掉中间的 ±0.9 峰值。
        assert_eq!(peaks.range(0, 1_024), Some((-0.8, 0.9)));
        assert_eq!(peaks.range(256, 512), Some((0.01, 0.01)));
        assert_eq!(peaks.range(512, 768), Some((-0.8, 0.9)));
        assert_eq!(peaks.range(1_024, 1_025), None);
    }
}
