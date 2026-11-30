//! 交互测试台的「坐标探针」。
//!
//! 测试要「点在片段上」，可片段画在哪是布局算出来的。与其在测试里复制一遍
//! 布局公式（改一次布局就全部失效），不如让**画的那一帧顺手记一下**。
//!
//! 只在测试构建里存在（`#[cfg(test)]`），发布二进制里一行都不剩。
//! 用 thread_local：`cargo test` 默认多线程跑，各测各的。

#![cfg(test)]

use std::cell::RefCell;

use eframe::egui::Rect;
use motiflow_core::project::{ClipId, ClipRef, TrackId};

thread_local! {
    static CLIPS: RefCell<Vec<(ClipRef, Rect)>> = const { RefCell::new(Vec::new()) };
    static TRACKS: RefCell<Vec<(TrackId, Rect)>> = const { RefCell::new(Vec::new()) };
    static NOTES: RefCell<Vec<(usize, Rect)>> = const { RefCell::new(Vec::new()) };
    static EDITOR_GRID: RefCell<Option<Rect>> = const { RefCell::new(None) };
    static EDITOR_AXES: RefCell<Option<(Rect, Rect)>> = const { RefCell::new(None) };
    static BROWSER: RefCell<Vec<(usize, Rect)>> = const { RefCell::new(Vec::new()) };
    static BROWSER_ICONS: RefCell<Vec<(usize, Rect)>> = const { RefCell::new(Vec::new()) };
    static BROWSER_HITS: RefCell<Vec<(usize, Rect)>> = const { RefCell::new(Vec::new()) };
    static BROWSER_LIST: RefCell<Option<Rect>> = const { RefCell::new(None) };
    static INSPECTOR: RefCell<Vec<(&'static str, Rect)>> = const { RefCell::new(Vec::new()) };
    static FADERS: RefCell<Vec<(TrackId, Rect)>> = const { RefCell::new(Vec::new()) };
    static SETTINGS: RefCell<Vec<(&'static str, Rect)>> = const { RefCell::new(Vec::new()) };
    static TOOLBAR: RefCell<Vec<(&'static str, Rect)>> = const { RefCell::new(Vec::new()) };
    static RULER: RefCell<Option<Rect>> = const { RefCell::new(None) };
    static SECTION_ROW: RefCell<Option<Rect>> = const { RefCell::new(None) };
    static LOOP_BRACE: RefCell<Option<(Rect, Rect, Rect)>> = const { RefCell::new(None) };
    static COLOR_SWATCHES: RefCell<Vec<(u32, Rect)>> = const { RefCell::new(Vec::new()) };
    static LANE_BODIES: RefCell<Vec<(u8, Rect)>> = const { RefCell::new(Vec::new()) };
    static LANE_POINTS: RefCell<Vec<(u8, usize, Rect)>> = const { RefCell::new(Vec::new()) };
    static LANE_CHIPS: RefCell<Vec<(u8, Rect)>> = const { RefCell::new(Vec::new()) };
    static LANE_RESIZE: RefCell<Vec<(u8, Rect)>> = const { RefCell::new(Vec::new()) };
    static AUTO_BUTTONS: RefCell<Vec<(u64, u8, Rect)>> = const { RefCell::new(Vec::new()) };
    static AUTO_BODIES: RefCell<Vec<(u64, u8, Rect)>> = const { RefCell::new(Vec::new()) };
    static AUTO_POINTS: RefCell<Vec<(u64, u8, usize, Rect)>> = const { RefCell::new(Vec::new()) };
    static SIDEBAR_DIVIDER: RefCell<Option<Rect>> = const { RefCell::new(None) };
    static INSPECTOR_DIVIDER: RefCell<Option<Rect>> = const { RefCell::new(None) };
}

/// 每帧开头清一次（测试自己调，App 不用知道）。
pub fn clear() {
    CLIPS.with(|clips| clips.borrow_mut().clear());
    TRACKS.with(|tracks| tracks.borrow_mut().clear());
    NOTES.with(|notes| notes.borrow_mut().clear());
    EDITOR_GRID.with(|slot| *slot.borrow_mut() = None);
    EDITOR_AXES.with(|slot| *slot.borrow_mut() = None);
    BROWSER.with(|rows| rows.borrow_mut().clear());
    BROWSER_HITS.with(|rows| rows.borrow_mut().clear());
    BROWSER_ICONS.with(|rows| rows.borrow_mut().clear());
    BROWSER_LIST.with(|slot| *slot.borrow_mut() = None);
    INSPECTOR.with(|rows| rows.borrow_mut().clear());
    FADERS.with(|faders| faders.borrow_mut().clear());
    SETTINGS.with(|rows| rows.borrow_mut().clear());
    TOOLBAR.with(|rows| rows.borrow_mut().clear());
    SIDEBAR_DIVIDER.with(|slot| *slot.borrow_mut() = None);
    INSPECTOR_DIVIDER.with(|slot| *slot.borrow_mut() = None);
    RULER.with(|rect| *rect.borrow_mut() = None);
    SECTION_ROW.with(|rect| *rect.borrow_mut() = None);
    LOOP_BRACE.with(|rect| *rect.borrow_mut() = None);
    COLOR_SWATCHES.with(|rows| rows.borrow_mut().clear());
    LANE_BODIES.with(|rows| rows.borrow_mut().clear());
    LANE_POINTS.with(|rows| rows.borrow_mut().clear());
    LANE_CHIPS.with(|rows| rows.borrow_mut().clear());
    LANE_RESIZE.with(|rows| rows.borrow_mut().clear());
    AUTO_BUTTONS.with(|rows| rows.borrow_mut().clear());
    AUTO_BODIES.with(|rows| rows.borrow_mut().clear());
    AUTO_POINTS.with(|rows| rows.borrow_mut().clear());
}

/// 片段这一帧画在哪（可交互的那块矩形，已经裁到轨道区）。
pub fn record_clip(at: ClipRef, rect: Rect) {
    CLIPS.with(|clips| clips.borrow_mut().push((at, rect)));
}

pub fn clip_rect(at: ClipRef) -> Option<Rect> {
    CLIPS.with(|clips| {
        clips
            .borrow()
            .iter()
            .find(|(recorded, _)| *recorded == at)
            .map(|(_, rect)| *rect)
    })
}

/// 按片段 ID 找（跨轨拖动之后下标会变，ID 不变）。
pub fn clip_rect_by_id(id: ClipId) -> Option<(ClipRef, Rect)> {
    CLIPS.with(|clips| {
        clips
            .borrow()
            .iter()
            .find(|(recorded, _)| recorded.clip == id)
            .copied()
    })
}

/// 轨头这一帧画在哪（重排要按它的名称行）。
pub fn record_track_header(id: TrackId, rect: Rect) {
    TRACKS.with(|tracks| tracks.borrow_mut().push((id, rect)));
}

pub fn track_header(id: TrackId) -> Option<Rect> {
    TRACKS.with(|tracks| {
        tracks
            .borrow()
            .iter()
            .find(|(recorded, _)| *recorded == id)
            .map(|(_, rect)| *rect)
    })
}

/// 卷帘里第 `index` 只音符这一帧画在哪。
pub fn record_note(index: usize, rect: Rect) {
    NOTES.with(|notes| notes.borrow_mut().push((index, rect)));
}

/// 卷帘主网格这一帧画在哪（测试点空白/框选用）。
pub fn record_editor_grid(rect: Rect) {
    EDITOR_GRID.with(|slot| *slot.borrow_mut() = Some(rect));
}

pub fn editor_grid() -> Option<Rect> {
    EDITOR_GRID.with(|slot| *slot.borrow())
}

/// 卷帘的两条轴：顶部时间轴、左侧键列（滚轮缩放/滚动按它们分区）。
pub fn record_editor_axes(timeline: Rect, keys: Rect) {
    EDITOR_AXES.with(|slot| *slot.borrow_mut() = Some((timeline, keys)));
}

pub fn editor_axes() -> Option<(Rect, Rect)> {
    EDITOR_AXES.with(|slot| *slot.borrow())
}

pub fn note_rect(index: usize) -> Option<Rect> {
    NOTES.with(|notes| {
        notes
            .borrow()
            .iter()
            .find(|(recorded, _)| *recorded == index)
            .map(|(_, rect)| *rect)
    })
}

/// 表情车道体这一帧画在哪（`lane` 是 `ExpressionLane::index()`）。
pub fn record_lane_body(lane: u8, rect: Rect) {
    LANE_BODIES.with(|rows| rows.borrow_mut().push((lane, rect)));
}

pub fn lane_body(lane: u8) -> Option<Rect> {
    LANE_BODIES.with(|rows| {
        rows.borrow()
            .iter()
            .find(|(recorded, _)| *recorded == lane)
            .map(|(_, rect)| *rect)
    })
}

/// 车道里第 `index` 个事件点/力度柱的命中矩形。
pub fn record_lane_point(lane: u8, index: usize, rect: Rect) {
    LANE_POINTS.with(|rows| rows.borrow_mut().push((lane, index, rect)));
}

pub fn lane_point(lane: u8, index: usize) -> Option<Rect> {
    LANE_POINTS.with(|rows| {
        rows.borrow()
            .iter()
            .find(|(recorded_lane, recorded_index, _)| {
                *recorded_lane == lane && *recorded_index == index
            })
            .map(|(_, _, rect)| *rect)
    })
}

/// 车道栏上的开关片（第 `lane` 条）。
pub fn record_lane_chip(lane: u8, rect: Rect) {
    LANE_CHIPS.with(|rows| rows.borrow_mut().push((lane, rect)));
}

pub fn lane_chip(lane: u8) -> Option<Rect> {
    LANE_CHIPS.with(|rows| {
        rows.borrow()
            .iter()
            .find(|(recorded, _)| *recorded == lane)
            .map(|(_, rect)| *rect)
    })
}

/// 车道头底边的高度拖手。
pub fn record_lane_resize(lane: u8, rect: Rect) {
    LANE_RESIZE.with(|rows| rows.borrow_mut().push((lane, rect)));
}

pub fn lane_resize(lane: u8) -> Option<Rect> {
    LANE_RESIZE.with(|rows| {
        rows.borrow()
            .iter()
            .find(|(recorded, _)| *recorded == lane)
            .map(|(_, rect)| *rect)
    })
}

/// 轨头的自动化开关（A = 音量，P = 声像）。
pub fn record_automation_button(track: u64, target: u8, rect: Rect) {
    AUTO_BUTTONS.with(|rows| rows.borrow_mut().push((track, target, rect)));
}

pub fn automation_button(track: u64, target: u8) -> Option<Rect> {
    AUTO_BUTTONS.with(|rows| {
        rows.borrow()
            .iter()
            .find(|(t, k, _)| *t == track && *k == target)
            .map(|(_, _, rect)| *rect)
    })
}

/// 轨道下方的自动化车道体。
pub fn record_automation_body(track: u64, target: u8, rect: Rect) {
    AUTO_BODIES.with(|rows| rows.borrow_mut().push((track, target, rect)));
}

pub fn automation_body(track: u64, target: u8) -> Option<Rect> {
    AUTO_BODIES.with(|rows| {
        rows.borrow()
            .iter()
            .find(|(t, k, _)| *t == track && *k == target)
            .map(|(_, _, rect)| *rect)
    })
}

/// 自动化断点的命中矩形。
pub fn record_automation_point(track: u64, target: u8, index: usize, rect: Rect) {
    AUTO_POINTS.with(|rows| rows.borrow_mut().push((track, target, index, rect)));
}

pub fn automation_point(track: u64, target: u8, index: usize) -> Option<Rect> {
    AUTO_POINTS.with(|rows| {
        rows.borrow()
            .iter()
            .find(|(t, k, i, _)| *t == track && *k == target && *i == index)
            .map(|(_, _, _, rect)| *rect)
    })
}

/// 浏览器里第 `index` 条音源的**名字区**这一帧画在哪（拖动从这儿开始）。
pub fn record_browser_row(index: usize, rect: Rect) {
    BROWSER.with(|rows| rows.borrow_mut().push((index, rect)));
}

/// 第 `index` 条音源左侧那个**乐器图标**这一帧画在哪（测试验「图标画了没有」）。
pub fn record_browser_icon(index: usize, rect: Rect) {
    BROWSER_ICONS.with(|rows| rows.borrow_mut().push((index, rect)));
}

pub fn browser_icon(index: usize) -> Option<Rect> {
    BROWSER_ICONS.with(|rows| {
        rows.borrow()
            .iter()
            .find(|(recorded, _)| *recorded == index)
            .map(|(_, rect)| *rect)
    })
}

/// 同一行的**命中矩形**（已经裁到列表视口）。半可见行只登记视口内那一截。
pub fn record_browser_row_hit(index: usize, rect: Rect) {
    BROWSER_HITS.with(|rows| rows.borrow_mut().push((index, rect)));
}

pub fn browser_row_hit(index: usize) -> Option<Rect> {
    BROWSER_HITS.with(|rows| {
        rows.borrow()
            .iter()
            .find(|(recorded, _)| *recorded == index)
            .map(|(_, rect)| *rect)
    })
}

/// 浏览器列表的视口矩形（滚动裁区这一帧的范围）。
///
/// 半可见行的交互矩形会被裁到这个范围里；测试用它区分「行矩形内」与
/// 「视口内」——视口外那半截不该响应任何点击/拖动/删除。
pub fn record_browser_list(rect: Rect) {
    BROWSER_LIST.with(|slot| *slot.borrow_mut() = Some(rect));
}

pub fn browser_list() -> Option<Rect> {
    BROWSER_LIST.with(|slot| *slot.borrow())
}

pub fn browser_row(index: usize) -> Option<Rect> {
    BROWSER.with(|rows| {
        rows.borrow()
            .iter()
            .find(|(recorded, _)| *recorded == index)
            .map(|(_, rect)| *rect)
    })
}

/// 检查器里某一行（"volume" / "pan"）这一帧画在哪。
pub fn record_inspector_row(name: &'static str, rect: Rect) {
    INSPECTOR.with(|rows| rows.borrow_mut().push((name, rect)));
}

/// 轨头推子的命中带这一帧在哪。
pub fn record_track_fader(id: TrackId, rect: Rect) {
    FADERS.with(|faders| faders.borrow_mut().push((id, rect)));
}

pub fn track_fader(id: TrackId) -> Option<Rect> {
    FADERS.with(|faders| {
        faders
            .borrow()
            .iter()
            .find(|(recorded, _)| *recorded == id)
            .map(|(_, rect)| *rect)
    })
}

pub fn inspector_row(name: &str) -> Option<Rect> {
    INSPECTOR.with(|rows| {
        rows.borrow()
            .iter()
            .find(|(recorded, _)| *recorded == name)
            .map(|(_, rect)| *rect)
    })
}

/// 设置面板里某个控件这一帧画在哪（"panel" 是面板本身）。
pub fn record_settings(name: &'static str, rect: Rect) {
    SETTINGS.with(|rows| rows.borrow_mut().push((name, rect)));
}

pub fn settings_rect(name: &str) -> Option<Rect> {
    SETTINGS.with(|rows| {
        rows.borrow()
            .iter()
            .find(|(recorded, _)| *recorded == name)
            .map(|(_, rect)| *rect)
    })
}

/// 顶栏按钮/网格档位这一帧的真实交互矩形。
pub fn record_toolbar(name: &'static str, rect: Rect) {
    TOOLBAR.with(|rows| rows.borrow_mut().push((name, rect)));
}

pub fn toolbar_rect(name: &str) -> Option<Rect> {
    TOOLBAR.with(|rows| {
        rows.borrow()
            .iter()
            .find(|(recorded, _)| *recorded == name)
            .map(|(_, rect)| *rect)
    })
}

/// 编排区标尺（不含循环括号那一条）这一帧的矩形。
pub fn record_ruler(rect: Rect) {
    RULER.with(|slot| *slot.borrow_mut() = Some(rect));
}

pub fn ruler() -> Option<Rect> {
    RULER.with(|slot| *slot.borrow())
}

/// 段落行这一帧的交互矩形（测试拖动创建用）。
pub fn record_section_row(rect: Rect) {
    SECTION_ROW.with(|slot| *slot.borrow_mut() = Some(rect));
}

pub fn section_row() -> Option<Rect> {
    SECTION_ROW.with(|slot| *slot.borrow())
}

/// 循环括号的整体、左把手、右把手（都由真实布局记录）。
pub fn record_loop_brace(body: Rect, start: Rect, end: Rect) {
    LOOP_BRACE.with(|slot| *slot.borrow_mut() = Some((body, start, end)));
}

pub fn loop_brace() -> Option<(Rect, Rect, Rect)> {
    LOOP_BRACE.with(|slot| *slot.borrow())
}

/// 轨道颜色色块（属性面板的当前色 + 调色板里的候选色）这一帧画在哪。
pub fn record_color_swatch(color: u32, rect: Rect) {
    COLOR_SWATCHES.with(|rows| rows.borrow_mut().push((color, rect)));
}

pub fn color_swatch(color: u32) -> Option<Rect> {
    COLOR_SWATCHES.with(|rows| {
        rows.borrow()
            .iter()
            .find(|(value, _)| *value == color)
            .map(|(_, rect)| *rect)
    })
}

/// 这一帧所有颜色色块（当前色 + 调色板候选），按颜色值查重前保留原始记录。
pub fn color_swatches() -> Vec<(u32, Rect)> {
    COLOR_SWATCHES.with(|rows| rows.borrow().clone())
}

/// 侧栏/检查器的拖动分隔条这一帧的真实命中矩形。
pub fn record_sidebar_divider(rect: Rect) {
    SIDEBAR_DIVIDER.with(|slot| *slot.borrow_mut() = Some(rect));
}

pub fn sidebar_divider() -> Option<Rect> {
    SIDEBAR_DIVIDER.with(|slot| *slot.borrow())
}

pub fn record_inspector_divider(rect: Rect) {
    INSPECTOR_DIVIDER.with(|slot| *slot.borrow_mut() = Some(rect));
}

pub fn inspector_divider() -> Option<Rect> {
    INSPECTOR_DIVIDER.with(|slot| *slot.borrow())
}
