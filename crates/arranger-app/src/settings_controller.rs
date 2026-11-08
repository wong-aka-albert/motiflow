//! 应用级设置：输出设备、缓冲、主输出、限幅器。
//!
//! 这些**不进工程、不进撤销、不进 `ChangeSet`**——换台电脑打开同一个工程，
//! 混音参数不该跟着走。唯一职责：调引擎 API + 失败回退 + 落盘。
//!
//! 失败回退的规矩写在这里一份：切设备/切缓冲失败时把值改回去，别把坏设置
//! 留在配置里（否则下次启动还是坏的）。

use arranger_audio::Engine;

use crate::storage;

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

    /// 把非工程参数重新下发给引擎（重启、换引擎、切设备之后都要来一次）。
    pub fn apply_to(&self, engine: &Engine) {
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
    use super::*;

    fn fresh() -> SettingsController {
        // 不读盘：测试只关心规则，不关心这台机器的配置目录里有什么。
        SettingsController {
            values: storage::Settings::default(),
        }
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
