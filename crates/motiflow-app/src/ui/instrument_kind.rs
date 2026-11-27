//! 音色 → 乐器类别：浏览器列表、轨头、检查器左侧那个小图标的唯一来源。
//!
//! 为什么靠名字猜：SFZ **没有**标准分类字段（文件里只有采样路径和 opcode），
//! VST3 也不告诉宿主「我是钢琴」。要在列表里一眼分出「这是钢琴还是鼓」，
//! 只能从用户给音色起的名字里读——`Headroom Piano`、`warm_pad`、`鼓组`。
//!
//! 猜错不致命：图标只是辅助，名字还在旁边。所以关键字表宁多勿少，
//! 命不中一律归 [`InstrumentKind::Other`]（音符图标），**不**乱猜成某一类。
//!
//! 这里只管分类，字形在 [`InstrumentKind::emoji`]：图标用的是 **Segoe UI Symbol
//! 里的单色 emoji**（🥁🎸🎹），不自绘——见 `ui::theme::install` 里的 `ui-emoji` 家族。

use std::path::Path;

use motiflow_core::project::Instrument;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InstrumentKind {
    /// 钢琴、电钢、风琴、手风琴这一类键盘。
    Keys,
    /// 吉他、贝斯、竖琴等弹拨。
    Guitar,
    /// 提琴、弦乐组。
    Strings,
    /// 木管 + 铜管。
    Wind,
    /// 鼓组、打击乐。
    Drum,
    /// 人声、合唱。
    Vocal,
    /// 合成器、Pad、Lead、Chiptune。
    Synth,
    /// 音效、噪声、氛围。
    Fx,
    /// VST3 插件。不看名字：插件本身是什么音色，光看文件名猜不准。
    Plugin,
    /// 音频轨（录音/内录）。音色列表里不会出现，只在轨头上用。
    Audio,
    /// 认不出来。
    Other,
}

/// 关键字表：**按顺序**匹配，先命中的赢。
///
/// 排序原则是「越具体的越靠前」：
/// - `bass` 这种到处都有的词排在弦乐/合成器之后，否则 `contrabass` 会变贝斯、
///   `bass synth` 会变吉他；
/// - `NoFX` 里的 `fx` 排在键盘之后，`Grand Piano NoFX` 仍然归键盘。
const RULES: &[(InstrumentKind, &[&str])] = &[
    (
        InstrumentKind::Drum,
        &[
            "drum", "kick", "snare", "hihat", "hi-hat", "cymbal", "perc", "clap", "tom-tom",
            "tabla", "djembe", "cajon", "taiko", "shaker", "tambour", "鼓", "打击",
        ],
    ),
    (
        InstrumentKind::Keys,
        &[
            "piano",
            "pno",
            "grand",
            "keys",
            "keyboard",
            "clav",
            "harpsichord",
            "rhodes",
            "wurli",
            "e-piano",
            "epiano",
            "celesta",
            "organ",
            "orgue",
            "harmonium",
            "accordion",
            "钢琴",
            "键盘",
            "风琴",
            "手风琴",
        ],
    ),
    (
        InstrumentKind::Strings,
        &[
            "string",
            "violin",
            "viola",
            "cello",
            "contrabass",
            "double bass",
            "fiddle",
            "bowed",
            "pizzicato",
            "弦乐",
            "提琴",
            "大提琴",
            "小提琴",
        ],
    ),
    (
        InstrumentKind::Wind,
        &[
            "flute",
            "oboe",
            "clarinet",
            "bassoon",
            "sax",
            "trumpet",
            "trombone",
            "tuba",
            "horn",
            "brass",
            "woodwind",
            "recorder",
            "whistle",
            "shakuhachi",
            "duduk",
            "长笛",
            "单簧管",
            "萨克斯",
            "小号",
            "长号",
            "圆号",
            "铜管",
            "木管",
            "管乐",
        ],
    ),
    (
        InstrumentKind::Vocal,
        &[
            "vocal", "voice", "choir", "choral", "soprano", "aah", "ooh", "人声", "合唱", "吟唱",
        ],
    ),
    (
        InstrumentKind::Synth,
        &[
            "synth",
            "pad",
            "chiptune",
            "arp",
            "pluck",
            "supersaw",
            "wavetable",
            "vocoder",
            "analog",
            "analogue",
            "square",
            "saw",
            "pulse",
            "振荡",
            "合成器",
        ],
    ),
    (
        InstrumentKind::Guitar,
        &[
            "guitar",
            "gtr",
            "strat",
            "telecaster",
            "les paul",
            "bass",
            "banjo",
            "mandolin",
            "ukulele",
            "harp",
            "lute",
            "吉他",
            "贝斯",
            "琵琶",
            "拨弦",
        ],
    ),
    (
        InstrumentKind::Fx,
        &[
            "fx", "noise", "texture", "atmo", "ambien", "riser", "impact", "sweep", "foley",
            "glitch", "drone", "音效", "噪声", "氛围",
        ],
    ),
];

impl InstrumentKind {
    /// 全部类别（测试和将来的分类图例用）。
    pub const ALL: [InstrumentKind; 11] = [
        Self::Keys,
        Self::Guitar,
        Self::Strings,
        Self::Wind,
        Self::Drum,
        Self::Vocal,
        Self::Synth,
        Self::Fx,
        Self::Plugin,
        Self::Audio,
        Self::Other,
    ];

    /// 按名字（可以带目录）分类。大小写不敏感。
    pub fn of_name(name: &str) -> Self {
        let lower = name.to_lowercase();
        for (kind, words) in RULES {
            // 关键字里也有带空格的（`double bass`），所以不能按分隔符切词。
            if words.iter().any(|word| lower.contains(word)) {
                return *kind;
            }
        }
        Self::Other
    }

    /// 按音色文件路径分类。**整条路径都看**：`vendor/pianos/headroom/Headroom.sfz`
    /// 这种名字里没写钢琴、目录里写了的情况很常见。
    pub fn of_path(path: &Path) -> Self {
        Self::of_name(&path.to_string_lossy())
    }

    pub fn of_instrument(instrument: &Instrument) -> Self {
        match instrument {
            Instrument::Sfizz { sfz_path } => Self::of_path(sfz_path),
            Instrument::Vst3 { .. } => Self::Plugin,
            Instrument::Unloaded => Self::Other,
        }
    }

    /// 列表里显示的字形。
    ///
    /// 全是 Segoe UI Symbol 里**单色**的 emoji：彩色 emoji 字体（Segoe UI Emoji）
    /// epaint 画不出来，只会剩下空轮廓。🥁🎛🔌 这几个新 emoji 老字体没有，
    /// 正是选 Segoe UI Symbol 的原因（`NotoEmoji` 那套里缺口很多）。
    pub fn emoji(self) -> &'static str {
        match self {
            Self::Keys => "🎹",
            Self::Guitar => "🎸",
            Self::Strings => "🎻",
            Self::Wind => "🎷",
            Self::Drum => "🥁",
            Self::Vocal => "🎤",
            Self::Synth => "🎛",
            Self::Fx => "✨",
            Self::Plugin => "🔌",
            Self::Audio => "🔊",
            Self::Other => "🎵",
        }
    }

    /// 悬停提示/状态栏用的中文类别名。
    pub fn label(self) -> &'static str {
        match self {
            Self::Keys => "键盘",
            Self::Guitar => "弹拨",
            Self::Strings => "弦乐",
            Self::Wind => "管乐",
            Self::Drum => "打击乐",
            Self::Vocal => "人声",
            Self::Synth => "合成器",
            Self::Fx => "音效",
            Self::Plugin => "插件",
            Self::Audio => "音频",
            Self::Other => "其他",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_instruments_are_classified() {
        // 仓库里真实存在的几个音色：demo/测试都靠它们，猜错会被立刻看见。
        assert_eq!(
            InstrumentKind::of_name("Headroom Piano (NoFX)"),
            InstrumentKind::Keys
        );
        assert_eq!(
            InstrumentKind::of_name("Intimate Piano"),
            InstrumentKind::Keys
        );
        assert_eq!(InstrumentKind::of_name("warm_pad"), InstrumentKind::Synth);
        assert_eq!(
            InstrumentKind::of_name("chiptune_square"),
            InstrumentKind::Synth
        );
        // 认不出来就是「其他」，不要硬塞进某一类。
        assert_eq!(InstrumentKind::of_name("sine"), InstrumentKind::Other);
    }

    #[test]
    fn path_is_searched_too() {
        let path = Path::new("/libs/vendor/pianos/headroom/Headroom.sfz");
        assert_eq!(InstrumentKind::of_path(path), InstrumentKind::Keys);
    }

    #[test]
    fn specific_wins_over_generic() {
        // `bass` 排在弦乐/合成器后面：贝斯不能被当成「弦乐组」或「吉他」以外的类。
        assert_eq!(
            InstrumentKind::of_name("contrabass"),
            InstrumentKind::Strings
        );
        assert_eq!(InstrumentKind::of_name("bass synth"), InstrumentKind::Synth);
        assert_eq!(
            InstrumentKind::of_name("Bass Guitar"),
            InstrumentKind::Guitar
        );
        assert_eq!(
            InstrumentKind::of_name("Double Bass"),
            InstrumentKind::Strings
        );
        // `NoFX` 里的 fx 不该抢走钢琴。
        assert_eq!(
            InstrumentKind::of_name("Grand Piano NoFX"),
            InstrumentKind::Keys
        );
    }

    #[test]
    fn chinese_names_work() {
        assert_eq!(InstrumentKind::of_name("大钢琴"), InstrumentKind::Keys);
        assert_eq!(InstrumentKind::of_name("鼓组"), InstrumentKind::Drum);
        assert_eq!(InstrumentKind::of_name("弦乐合奏"), InstrumentKind::Strings);
    }

    #[test]
    fn vst3_is_plugin_and_unloaded_is_other() {
        let vst3 = Instrument::Vst3 {
            plugin_path: "/plugins/Piano.vst3".into(),
        };
        // 插件不按名字猜：文件名里写着 Piano 也一样挂「插件」图标。
        assert_eq!(InstrumentKind::of_instrument(&vst3), InstrumentKind::Plugin);
        assert_eq!(
            InstrumentKind::of_instrument(&Instrument::Unloaded),
            InstrumentKind::Other
        );
    }

    #[test]
    fn every_kind_has_its_own_glyph() {
        // 两个类别共用同一个字形的话，那个字形就白给了。
        for (i, a) in InstrumentKind::ALL.iter().enumerate() {
            for b in &InstrumentKind::ALL[i + 1..] {
                assert_ne!(a.emoji(), b.emoji(), "{a:?} 和 {b:?} 用了同一个字形");
            }
        }
    }

    /// 字形必须真的在字体里，否则界面上一排方框。
    ///
    /// 这条测试**只装 Segoe UI Symbol 一个字体**：`theme::install` 里那串
    /// Windows 字体 + egui 自带的 Noto Emoji 会掩盖缺字形的问题，
    /// 而 🥁🎛🔌 恰好就是 Noto Emoji 那套里没有的那几个。
    /// 缺字形时 epaint 默认画方框，这里把策略改成 `Panic`：排版直接炸，带字符名。
    #[test]
    fn glyphs_exist_in_segoe_ui_symbol() {
        use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily};

        let path = "C:/Windows/Fonts/seguisym.ttf";
        let Ok(bytes) = std::fs::read(path) else {
            // 没装这个字体（非 Windows）：跳过，不当成失败。
            return;
        };
        let mut fonts = FontDefinitions::default();
        fonts.font_data.clear();
        fonts.families.clear();
        fonts.font_data.insert(
            "seguisym".to_owned(),
            std::sync::Arc::new(FontData::from_owned(bytes)),
        );
        // 家族名和 `theme::emoji()` 一致：这条测试顺带验了「femo 用的是哪个家族」。
        fonts.families.insert(
            FontFamily::Name("ui-emoji".into()),
            vec!["seguisym".to_owned()],
        );

        let ctx = egui::Context::default();
        ctx.set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Panic);
        ctx.set_fonts(fonts);
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(400.0, 200.0),
            )),
            ..Default::default()
        };
        let mut output = ctx.run_ui(raw, |ui| {
            for kind in InstrumentKind::ALL {
                let _ = ui.painter().layout_no_wrap(
                    kind.emoji().to_owned(),
                    crate::ui::theme::femo(12.0),
                    Color32::WHITE,
                );
            }
        });
        // 没人接纹理上传时 epaint 会在 Drop 里报「Deltas need to be handled」。
        output.textures_delta.clear();
    }
}
