//! 应用级设置：输出设备、缓冲、主输出、限幅器。
//!
//! 这些**不进工程、不进撤销、不进 `ChangeSet`**——换台电脑打开同一个工程，
//! 混音参数不该跟着走。唯一职责：调引擎 API + 失败回退 + 落盘。
//!
//! 失败回退的规矩写在这里一份：切设备/切缓冲失败时把值改回去，别把坏设置
//! 留在配置里（否则下次启动还是坏的）。

use motiflow_audio::Engine;

use crate::audio_client::RemoteEngine;
use crate::storage;

/// 引擎上「应用级设置」能碰的那几个入口。
///
/// 抽成 trait 只为一件事：测试台不开声卡，拿不到真的 `Engine`。没有它，
/// 「重建之后设置有没有全部下发」只能靠人耳听——节拍器音量就是这么漏的。
pub trait EngineSettings {
    fn set_master_gain(&self, gain: f32);
    fn set_limiter(&self, on: bool);
    fn set_metronome_gain(&self, gain: f32);
}

impl EngineSettings for Engine {
    fn set_master_gain(&self, gain: f32) {
        Engine::set_master_gain(self, gain);
    }

    fn set_limiter(&self, on: bool) {
        Engine::set_limiter(self, on);
    }

    fn set_metronome_gain(&self, gain: f32) {
        Engine::set_metronome_gain(self, gain);
    }
}

impl EngineSettings for RemoteEngine {
    fn set_master_gain(&self, gain: f32) {
        RemoteEngine::set_master_gain(self, gain);
    }

    fn set_limiter(&self, on: bool) {
        RemoteEngine::set_limiter(self, on);
    }

    fn set_metronome_gain(&self, gain: f32) {
        RemoteEngine::set_metronome_gain(self, gain);
    }
}

pub struct SettingsController {
    values: storage::Settings,
}

impl SettingsController {
    pub fn load() -> Self {
        Self {
            values: storage::Settings::load(),
        }
    }

    /// 测试台用：不读配置文件，全用默认值。
    pub fn defaults() -> Self {
        Self {
            values: storage::Settings::default(),
        }
    }

    // ------------------------------------------------------------ 读

    pub fn master_gain(&self) -> f32 {
        self.values.master_gain
    }

    pub fn limiter(&self) -> bool {
        self.values.limiter
    }

    pub fn device(&self) -> Option<&str> {
        self.values.device.as_deref()
    }

    pub fn buffer_size(&self) -> Option<u32> {
        self.values.buffer_size
    }

    pub fn sample_rate(&self) -> Option<u32> {
        self.values.sample_rate
    }

    pub fn metro_gain(&self) -> f32 {
        self.values.metro_gain
    }

    /// 音源导入对话框的起始目录（也用于「扫描导入」）。
    pub fn instrument_dir(&self) -> Option<&std::path::Path> {
        self.values.instrument_dir.as_deref()
    }

    /// 最近用过的音源，最近的在前。
    pub fn recent_instruments(&self) -> &[std::path::PathBuf] {
        &self.values.recent_instruments
    }

    pub fn input_device(&self) -> Option<&str> {
        self.values.input_device.as_deref()
    }

    pub fn count_in_bars(&self) -> u32 {
        self.values.count_in_bars
    }

    pub fn record_offset_ms(&self) -> i32 {
        self.values.record_offset_ms
    }

    // ------------------------------------------------------------ 写

    /// 主输出推子的拖动目标。界限与夹取在 [`Self::set_master_gain`]。
    pub fn master_gain_mut(&mut self) -> &mut f32 {
        &mut self.values.master_gain
    }

    /// 节拍器推子的拖动目标。夹取在 [`Self::set_metro_gain`]。
    pub fn metro_gain_mut(&mut self) -> &mut f32 {
        &mut self.values.metro_gain
    }

    pub fn set_master_gain(&mut self, gain: f32) {
        if !gain.is_finite() {
            return;
        }
        self.values.master_gain = gain.clamp(storage::MASTER_MIN, storage::MASTER_MAX);
    }

    pub fn set_limiter(&mut self, on: bool) {
        self.values.limiter = on;
    }

    pub fn set_device(&mut self, name: Option<String>) {
        self.values.device = name;
    }

    pub fn set_buffer_size(&mut self, size: Option<u32>) {
        self.values.buffer_size = size;
    }

    pub fn set_sample_rate(&mut self, rate: Option<u32>) {
        self.values.sample_rate = rate;
    }

    pub fn set_metro_gain(&mut self, gain: f32) {
        self.values.metro_gain = gain.clamp(0.0, 1.0);
    }

    pub fn set_input_device(&mut self, name: Option<String>) {
        self.values.input_device = name;
    }

    pub fn set_count_in_bars(&mut self, bars: u32) {
        self.values.count_in_bars = if storage::COUNT_IN_CHOICES.contains(&bars) {
            bars
        } else {
            0
        };
    }

    pub fn set_record_offset_ms(&mut self, ms: i32) {
        self.values.record_offset_ms = ms.clamp(
            -storage::RECORD_OFFSET_LIMIT_MS,
            storage::RECORD_OFFSET_LIMIT_MS,
        );
    }

    /// 设置音源导入的起始目录。传 `None` 清除。
    pub fn set_instrument_dir(&mut self, dir: Option<std::path::PathBuf>) {
        self.values.instrument_dir = dir.map(|dir| storage::absolute(&dir));
    }

    /// 记一次「用过这个音源」。
    pub fn remember_instrument(&mut self, path: &std::path::Path) {
        self.values.remember_instrument(path);
    }

    /// 把非工程参数重新下发给引擎（启动、重启、换引擎、切设备之后都要来一次）。
    ///
    /// **应用级设置只在这里列一份。** 早先 `rebuild_engine` 自己手写了
    /// master + limiter 两行，漏了节拍器音量：换音源/改采样率之后节拍器回到 50%。
    /// 新增设置项只要加到这里，就不会再有第二个列表可以漏。
    pub fn export_bits(&self) -> u16 {
        self.values.export_bits
    }

    pub fn export_format(&self) -> &str {
        &self.values.export_format
    }

    pub fn export_tail(&self) -> f32 {
        self.values.export_tail
    }

    pub fn export_stems(&self) -> bool {
        self.values.export_stems
    }

    /// 记下这次导出的选项（下次打开对话框用同一套）。
    pub fn set_export_prefs(&mut self, rate: u32, bits: u16, format: &str, tail: f32, stems: bool) {
        self.values.export_sample_rate = rate;
        self.values.export_bits = bits;
        self.values.export_format = format.to_owned();
        self.values.export_tail = tail;
        self.values.export_stems = stems;
    }

    pub fn apply_to(&self, engine: &impl EngineSettings) {
        engine.set_master_gain(self.values.master_gain);
        engine.set_limiter(self.values.limiter);
        engine.set_metronome_gain(self.values.metro_gain);
    }

    pub fn save(&self) -> Result<(), String> {
        self.values.save()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    fn fresh() -> SettingsController {
        // 不读盘：测试只关心规则，不关心这台机器的配置目录里有什么。
        SettingsController {
            values: storage::Settings::default(),
        }
    }

    /// 假的引擎：只记「谁被设置了什么」，不碰声卡。
    #[derive(Default)]
    struct SpyEngine {
        master: Cell<Option<f32>>,
        limiter: Cell<Option<bool>>,
        metro: Cell<Option<f32>>,
    }

    impl EngineSettings for SpyEngine {
        fn set_master_gain(&self, gain: f32) {
            self.master.set(Some(gain));
        }

        fn set_limiter(&self, on: bool) {
            self.limiter.set(Some(on));
        }

        fn set_metronome_gain(&self, gain: f32) {
            self.metro.set(Some(gain));
        }
    }

    #[test]
    fn apply_to_pushes_every_app_level_setting() {
        let mut settings = fresh();
        settings.set_master_gain(0.42);
        settings.set_limiter(true);
        settings.set_metro_gain(0.83);

        let engine = SpyEngine::default();
        settings.apply_to(&engine);

        assert_eq!(engine.master.get(), Some(0.42), "主输出没下发");
        assert_eq!(engine.limiter.get(), Some(true), "限幅器没下发");
        assert_eq!(
            engine.metro.get(),
            Some(0.83),
            "节拍器音量没下发：重建引擎后它就会回到默认 50%"
        );
    }

    #[test]
    fn master_gain_is_clamped_to_the_slider_range() {
        let mut settings = fresh();

        settings.set_master_gain(storage::MASTER_MAX + 10.0);
        assert_eq!(settings.master_gain(), storage::MASTER_MAX);

        settings.set_master_gain(storage::MASTER_MIN - 10.0);
        assert_eq!(settings.master_gain(), storage::MASTER_MIN);
    }

    #[test]
    fn master_gain_ignores_non_finite_input() {
        let mut settings = fresh();
        let before = settings.master_gain();

        settings.set_master_gain(f32::NAN);

        assert_eq!(settings.master_gain(), before);
    }

    #[test]
    fn recording_settings_are_validated() {
        let mut settings = fresh();
        settings.set_input_device(Some("麦克风".to_owned()));
        settings.set_count_in_bars(2);
        settings.set_record_offset_ms(1234);

        assert_eq!(settings.input_device(), Some("麦克风"));
        assert_eq!(settings.count_in_bars(), 2);
        assert_eq!(
            settings.record_offset_ms(),
            storage::RECORD_OFFSET_LIMIT_MS,
            "补偿要夹到 ±500ms"
        );

        settings.set_count_in_bars(3);
        assert_eq!(settings.count_in_bars(), 0, "只接受 0/1/2 小节");
    }

    #[test]
    fn limiter_and_device_roundtrip() {
        let mut settings = fresh();

        settings.set_limiter(true);
        settings.set_device(Some("扬声器".to_owned()));
        settings.set_buffer_size(Some(512));

        assert!(settings.limiter());
        assert_eq!(settings.device(), Some("扬声器"));
        assert_eq!(settings.buffer_size(), Some(512));
    }
}
