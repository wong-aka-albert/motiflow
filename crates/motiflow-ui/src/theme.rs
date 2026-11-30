//! 颜色、字体、文字与基础绘制。数值逐条对应 `design/autodemo.html` 的 CSS 变量。

use std::sync::Arc;

use eframe::egui::{
    self, Align, Align2, Color32, FontData, FontDefinitions, FontFamily, FontId, Painter, Pos2,
    Rect, Shape, Stroke, TextStyle, Vec2,
    epaint::{Mesh, RectShape, Vertex, WHITE_UV},
};

// ---- CSS 变量 ----
pub const BG0: Color32 = Color32::from_rgb(0x12, 0x12, 0x14);
pub const BG1: Color32 = Color32::from_rgb(0x18, 0x19, 0x1c);
pub const BG2: Color32 = Color32::from_rgb(0x1e, 0x1f, 0x23);
pub const BG3: Color32 = Color32::from_rgb(0x25, 0x26, 0x2b);
pub const HOVER: Color32 = Color32::from_rgb(0x2f, 0x30, 0x37);
pub const BORDER: Color32 = Color32::from_rgb(0x2c, 0x2d, 0x34);
pub const BORDER_HI: Color32 = Color32::from_rgb(0x3b, 0x3c, 0x45);
pub const TEXT: Color32 = Color32::from_rgb(0xd8, 0xd9, 0xdd);
pub const TEXT_DIM: Color32 = Color32::from_rgb(0x8e, 0x8f, 0x99);
pub const TEXT_FAINT: Color32 = Color32::from_rgb(0x5a, 0x5b, 0x65);
pub const ACCENT: Color32 = Color32::from_rgb(0xf0, 0x8a, 0x3e);
pub const ACCENT_HI: Color32 = Color32::from_rgb(0xff, 0x9a, 0x52);
pub const BLUE: Color32 = Color32::from_rgb(0x5a, 0x9c, 0xf8);
pub const GREEN: Color32 = Color32::from_rgb(0x45, 0xc9, 0x9a);
pub const RED: Color32 = Color32::from_rgb(0xef, 0x5a, 0x63);
pub const PURPLE: Color32 = Color32::from_rgb(0xa9, 0x8c, 0xf0);
pub const PINK: Color32 = Color32::from_rgb(0xe0, 0x7a, 0xb0);
pub const YELLOW: Color32 = Color32::from_rgb(0xd9, 0xb6, 0x4a);
pub const CYAN: Color32 = Color32::from_rgb(0x4f, 0xc3, 0xd9);
pub const REC: Color32 = Color32::from_rgb(0xb8, 0x54, 0x5a);

// ---- 尺寸 ----
pub const MENUBAR_H: f32 = 33.0;
pub const TOOLBAR_H: f32 = 45.0;
pub const ACTIVITY_W: f32 = 45.0;
pub const SIDEBAR_W: f32 = 188.0;
pub const INSPECTOR_W: f32 = 212.0;
pub const INSPECTOR_RAIL_W: f32 = 30.0;
pub const STATUS_H: f32 = 23.0;
pub const KEYBOARD_H: f32 = 72.0;
pub const HEADER_W: f32 = 184.0;
pub const RULER_H: f32 = 25.0;
pub const SECTION_H: f32 = 26.0;
pub const CHORD_H: f32 = 38.0;
pub const TRACK_H: f32 = 46.0;
pub const ADD_TRACK_H: f32 = 32.0;
pub const EDITOR_H: f32 = 284.0;

pub fn alpha(c: Color32, a: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (a.clamp(0.0, 1.0) * 255.0) as u8)
}

pub fn rgba(hex: u32, a: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(
        (hex >> 16) as u8,
        (hex >> 8) as u8,
        hex as u8,
        (a.clamp(0.0, 1.0) * 255.0) as u8,
    )
}

// ---- 字体 ----
pub fn ui() -> FontFamily {
    FontFamily::Proportional
}
pub fn sb() -> FontFamily {
    FontFamily::Name("ui-sb".into())
}
pub fn bd() -> FontFamily {
    FontFamily::Name("ui-bd".into())
}
pub fn mono() -> FontFamily {
    FontFamily::Monospace
}
/// 乐器图标用的 emoji 家族（见 [`install`]）。
pub fn emoji() -> FontFamily {
    FontFamily::Name("ui-emoji".into())
}

pub fn f(size: f32) -> FontId {
    FontId::new(size, ui())
}
pub fn fsb(size: f32) -> FontId {
    FontId::new(size, sb())
}
pub fn fbd(size: f32) -> FontId {
    FontId::new(size, bd())
}
pub fn fmono(size: f32) -> FontId {
    FontId::new(size, mono())
}
/// emoji 字形（音色列表左侧的乐器图标）。字号就是图标边长。
pub fn femo(size: f32) -> FontId {
    FontId::new(size, emoji())
}

/// 系统字体目录：优先 `%WINDIR%`、其次 `%SystemRoot%`，都没有时才退回 Windows 的
/// 默认安装盘。这样不写死盘符，系统装在别的盘或改了目录也能找到字体。
fn fonts_dir() -> std::path::PathBuf {
    std::env::var_os("WINDIR")
        .or_else(|| std::env::var_os("SystemRoot"))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"))
        .join("Fonts")
}

fn load(fonts: &mut FontDefinitions, name: &str, path: &std::path::Path, index: u32) -> bool {
    match std::fs::read(path) {
        Ok(bytes) => {
            let mut data = FontData::from_owned(bytes);
            data.index = index;
            fonts.font_data.insert(name.to_owned(), Arc::new(data));
            true
        }
        Err(_) => {
            eprintln!("[ui] 找不到字体 {}，回退到 egui 内置字体", path.display());
            false
        }
    }
}

fn fallback(fonts: &FontDefinitions, fam: FontFamily) -> Vec<String> {
    fonts.families.get(&fam).cloned().unwrap_or_default()
}

pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    // Windows 上直接读系统字体：Segoe UI 的三个字重 + 微软雅黑 + Consolas。
    // 字体目录从 %WINDIR% / %SystemRoot% 拼，不写死盘符；文件缺失时静默回退，不影响启动。
    let dir = fonts_dir();
    load(&mut fonts, "segoeui", &dir.join("segoeui.ttf"), 0);
    load(&mut fonts, "segoeui-sb", &dir.join("seguisb.ttf"), 0);
    load(&mut fonts, "segoeui-bd", &dir.join("segoeuib.ttf"), 0);
    load(&mut fonts, "msyh", &dir.join("msyh.ttc"), 0);
    load(&mut fonts, "msyhbd", &dir.join("msyhbd.ttc"), 0);
    load(&mut fonts, "consola", &dir.join("consola.ttf"), 0);
    // 乐器图标用的 emoji：只认 **Segoe UI Symbol**，不认 Segoe UI Emoji。
    // 后者是彩色字体（COLR/CPAL），epaint 只会画出它底下的空轮廓；
    // Segoe UI Symbol 是普通的单色轮廓字体，🥁🎛🔌 这些新 emoji 它全都有。
    load(&mut fonts, "seguisym", &dir.join("seguisym.ttf"), 0);

    let prop_fallback = fallback(&fonts, FontFamily::Proportional);
    let mono_fallback = fallback(&fonts, FontFamily::Monospace);

    let mut regular = Vec::new();
    if fonts.font_data.contains_key("segoeui") {
        regular.push("segoeui".to_owned());
    }
    if fonts.font_data.contains_key("msyh") {
        regular.push("msyh".to_owned());
    }
    regular.extend(prop_fallback.iter().cloned());

    let mut semibold = Vec::new();
    if fonts.font_data.contains_key("segoeui-sb") {
        semibold.push("segoeui-sb".to_owned());
    }
    if fonts.font_data.contains_key("msyhbd") {
        semibold.push("msyhbd".to_owned());
    }
    semibold.extend(regular.iter().cloned());

    let mut bold = Vec::new();
    if fonts.font_data.contains_key("segoeui-bd") {
        bold.push("segoeui-bd".to_owned());
    }
    if fonts.font_data.contains_key("msyhbd") {
        bold.push("msyhbd".to_owned());
    }
    bold.extend(regular.iter().cloned());

    let mut mono_family = Vec::new();
    if fonts.font_data.contains_key("consola") {
        mono_family.push("consola".to_owned());
    }
    if fonts.font_data.contains_key("msyh") {
        mono_family.push("msyh".to_owned());
    }
    mono_family.extend(mono_fallback.iter().cloned());

    fonts.families.insert(FontFamily::Proportional, regular);
    fonts
        .families
        .insert(FontFamily::Name("ui-sb".into()), semibold);
    fonts
        .families
        .insert(FontFamily::Name("ui-bd".into()), bold);
    fonts.families.insert(FontFamily::Monospace, mono_family);

    // emoji 家族排在普通文字之外：它只用来画音色列表里的乐器图标，
    // 混进 `Proportional` 会改变正文里那些符号的字形（●、×、→ 都有人用）。
    // Segoe UI Symbol 缺席时退回 egui 自带的那套（Noto Emoji），
    // 少数新 emoji（🥁🎛）在那套里没有字形，会画成方框——不致命。
    let mut emoji_family = Vec::new();
    if fonts.font_data.contains_key("seguisym") {
        emoji_family.push("seguisym".to_owned());
    }
    emoji_family.extend(prop_fallback.iter().cloned());
    fonts
        .families
        .insert(FontFamily::Name("ui-emoji".into()), emoji_family);

    ctx.set_fonts(fonts);

    ctx.set_theme(egui::ThemePreference::Dark);
    let mut style = (*ctx.style_of(egui::Theme::Dark)).clone();
    style.visuals = egui::Visuals::dark();
    style.visuals.override_text_color = Some(TEXT);
    style.visuals.panel_fill = BG2;
    style.visuals.window_fill = BG1;
    style.visuals.extreme_bg_color = BG0;
    style.visuals.faint_bg_color = BG1;
    style.visuals.code_bg_color = BG0;
    style.visuals.selection.bg_fill = alpha(ACCENT, 0.25);
    style.visuals.selection.stroke = Stroke::new(1.0, ACCENT);
    style.spacing.item_spacing = Vec2::ZERO;
    style.spacing.button_padding = Vec2::ZERO;
    style.spacing.interact_size = Vec2::ZERO;
    style.spacing.window_margin = egui::Margin::same(0);
    style.animation_time = 0.18;
    style.text_styles.clear();
    style
        .text_styles
        .insert(TextStyle::Body, FontId::new(13.0, ui()));
    style
        .text_styles
        .insert(TextStyle::Button, FontId::new(12.0, ui()));
    style
        .text_styles
        .insert(TextStyle::Small, FontId::new(11.0, ui()));
    style
        .text_styles
        .insert(TextStyle::Heading, FontId::new(15.0, sb()));
    style
        .text_styles
        .insert(TextStyle::Monospace, FontId::new(11.0, mono()));
    ctx.set_style_of(egui::Theme::Dark, style.clone());
    ctx.set_style_of(egui::Theme::Light, style);
}

// ---- 文字 ----

fn job(text: &str, font: FontId, color: Color32, spacing: f32) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    job.halign = Align::LEFT;
    job.append(
        text,
        0.0,
        egui::TextFormat {
            font_id: font,
            color,
            extra_letter_spacing: spacing,
            ..Default::default()
        },
    );
    job
}

pub fn text_size(p: &Painter, s: &str, font: FontId, spacing: f32) -> Vec2 {
    p.layout_job(job(s, font, Color32::WHITE, spacing)).size()
}

fn anchor(pos: Pos2, align: Align2, size: Vec2) -> Pos2 {
    let fx = (align.x().to_sign() + 1.0) * 0.5;
    let fy = (align.y().to_sign() + 1.0) * 0.5;
    pos2(pos.x - size.x * fx, pos.y - size.y * fy)
}

pub fn pos2(x: f32, y: f32) -> Pos2 {
    Pos2::new(x, y)
}

pub fn text(
    p: &Painter,
    pos: Pos2,
    align: Align2,
    s: impl AsRef<str>,
    font: FontId,
    color: Color32,
    spacing: f32,
) {
    let g = p.layout_job(job(s.as_ref(), font, color, spacing));
    let at = anchor(pos, align, g.size());
    p.galley(at, g, color);
}

/// 单行、超宽省略号。用于片段名、设备名、检查器标题。
#[allow(clippy::too_many_arguments)]
pub fn text_elided(
    p: &Painter,
    pos: Pos2,
    align: Align2,
    s: impl AsRef<str>,
    font: FontId,
    color: Color32,
    spacing: f32,
    max_w: f32,
) {
    let mut j = job(s.as_ref(), font, color, spacing);
    j.wrap.max_width = max_w.max(1.0);
    j.wrap.max_rows = 1;
    j.wrap.break_anywhere = true;
    let g = p.layout_job(j);
    let at = anchor(pos, align, g.size());
    p.galley(at, g, color);
}

/// 乐器类别的 emoji 图标：居中画在 `center`，`size` 既是字号也是图标边长。
///
/// 单独一个函数是为了三处（浏览器行 / 检查器音色行 / 轨头）用同一套字号和
/// 垂直校正——emoji 字形的基线位置和普通文字不一样，各画各的就会高低不齐。
pub fn emoji_icon(p: &Painter, center: Pos2, emoji: &str, size: f32, color: Color32) {
    text(
        p,
        center,
        Align2::CENTER_CENTER,
        emoji,
        femo(size),
        color,
        0.0,
    );
}

/// 多行、可换行，`line_height` 对应 CSS 的 line-height。
pub fn wrapped(
    p: &Painter,
    rect: Rect,
    s: impl AsRef<str>,
    font: FontId,
    color: Color32,
    line_height: f32,
) {
    let mut j = egui::text::LayoutJob::default();
    j.wrap.max_width = rect.width().max(1.0);
    j.wrap.break_anywhere = true;
    j.halign = Align::LEFT;
    j.append(
        s.as_ref(),
        0.0,
        egui::TextFormat {
            font_id: font,
            color,
            line_height: Some(line_height),
            valign: Align::Center,
            ..Default::default()
        },
    );
    let g = p.layout_job(j);
    p.galley(rect.left_top(), g, color);
}

// ---- 图形 ----

/// box-shadow / glow 的近似：带 blur 的矩形。
pub fn glow(p: &Painter, rect: Rect, cr: egui::CornerRadius, color: Color32, blur: f32) {
    p.add(Shape::Rect(
        RectShape::filled(rect, cr, color).with_blur_width(blur),
    ));
}

/// 竖向线性渐变（等价 CSS linear-gradient）。
pub fn vgrad(p: &Painter, rect: Rect, top: Color32, bottom: Color32) {
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let mut mesh = Mesh::default();
    mesh.vertices.push(Vertex {
        pos: rect.left_top(),
        uv: WHITE_UV,
        color: top,
    });
    mesh.vertices.push(Vertex {
        pos: rect.right_top(),
        uv: WHITE_UV,
        color: top,
    });
    mesh.vertices.push(Vertex {
        pos: rect.right_bottom(),
        uv: WHITE_UV,
        color: bottom,
    });
    mesh.vertices.push(Vertex {
        pos: rect.left_bottom(),
        uv: WHITE_UV,
        color: bottom,
    });
    mesh.indices = vec![0, 1, 2, 0, 2, 3];
    p.add(Shape::mesh(mesh));
}

pub fn hairline(p: &Painter, a: Pos2, b: Pos2, color: Color32) {
    p.line_segment([a, b], Stroke::new(1.0, color));
}

pub fn border_bottom(p: &Painter, rect: Rect, color: Color32) {
    hairline(
        p,
        pos2(rect.left(), rect.bottom() - 0.5),
        pos2(rect.right(), rect.bottom() - 0.5),
        color,
    );
}

pub fn border_top(p: &Painter, rect: Rect, color: Color32) {
    hairline(
        p,
        pos2(rect.left(), rect.top() + 0.5),
        pos2(rect.right(), rect.top() + 0.5),
        color,
    );
}

pub fn border_right(p: &Painter, rect: Rect, color: Color32) {
    hairline(
        p,
        pos2(rect.right() - 0.5, rect.top()),
        pos2(rect.right() - 0.5, rect.bottom()),
        color,
    );
}

pub fn border_left(p: &Painter, rect: Rect, color: Color32) {
    hairline(
        p,
        pos2(rect.left() + 0.5, rect.top()),
        pos2(rect.left() + 0.5, rect.bottom()),
        color,
    );
}
