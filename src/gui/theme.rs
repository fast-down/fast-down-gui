//! Fluent / WinUI 3 设计令牌：浅色、深色、失焦（inactive）与窗口背景材质。

use cpui::{Color, Theme};

/// WinUI 3 语义配色的浅色与深色主题。
pub fn fluent_themes() -> (Theme, Theme) {
    let mut light = Theme::light();
    light.background = Color::hex(0xF3F3F3);
    light.foreground = Color::hex(0x1A1A1A);
    light.surface = Color::hex(0xFFFFFF);
    light.muted = Color::hex(0xE7E7E7);
    light.muted_foreground = Color::hex(0x5D5D5D);
    light.border = Color::hex(0xE5E5E5);
    light.border_strong = Color::hex(0xC8C8C8);
    light.accent = Color::hex(0x005FB8);
    light.accent_hover = Color::hex(0x106EBE);
    light.accent_active = Color::hex(0x004C99);
    light.accent_foreground = Color::hex(0xFFFFFF);
    light.secondary = Color::hex(0xFAFAFA);
    light.secondary_foreground = Color::hex(0x1A1A1A);
    light.danger = Color::hex(0xC42B1C);
    light.danger_hover = Color::hex(0xB32518);
    light.danger_active = Color::hex(0x9E1F13);
    light.danger_foreground = Color::hex(0xFFFFFF);
    light.success = Color::hex(0x0F7B0F);
    light.success_foreground = Color::hex(0xFFFFFF);
    light.warning = Color::hex(0x9D5D00);
    light.warning_foreground = Color::hex(0xFFFFFF);
    light.ring = Color::hex(0x005FB8).alpha(0.35);
    light.shadow = Color::hex(0x000000).alpha(0.10);
    light.scrim = Color::hex(0x000000).alpha(0.35);
    light.tooltip = Color::hex(0x2B2B2B);
    light.tooltip_foreground = Color::hex(0xFFFFFF);
    light.selection = Color::hex(0x005FB8).alpha(0.22);
    light.radius_sm = 4.0;
    light.radius = 4.0;
    light.radius_lg = 8.0;
    light.control_height_sm = 28.0;
    light.control_height = 32.0;
    light.control_height_lg = 36.0;
    light.row_height = 34.0;
    light.spacing = 8.0;
    light.motion = 0.10;
    light.font_size = 14.0;
    light.font_size_sm = 12.0;
    light.font_size_heading = 20.0;
    light.font_size_title = 28.0;

    let mut dark = Theme::dark();
    dark.background = Color::hex(0x202020);
    dark.foreground = Color::hex(0xFFFFFF);
    dark.surface = Color::hex(0x2C2C2C);
    dark.muted = Color::hex(0x333333);
    dark.muted_foreground = Color::hex(0xA6A6A6);
    dark.border = Color::hex(0x3D3D3D);
    dark.border_strong = Color::hex(0x5A5A5A);
    dark.accent = Color::hex(0x60CDFF);
    dark.accent_hover = Color::hex(0x7CD4FD);
    dark.accent_active = Color::hex(0x4CC2F1);
    dark.accent_foreground = Color::hex(0x000000);
    dark.secondary = Color::hex(0x2D2D2D);
    dark.secondary_foreground = Color::hex(0xFFFFFF);
    dark.danger = Color::hex(0xC42B1C);
    dark.danger_hover = Color::hex(0xD13438);
    dark.danger_active = Color::hex(0xA4262C);
    dark.danger_foreground = Color::hex(0xFFFFFF);
    dark.success = Color::hex(0x6CCB5F);
    dark.success_foreground = Color::hex(0x000000);
    dark.warning = Color::hex(0xF0B429);
    dark.warning_foreground = Color::hex(0x000000);
    dark.ring = Color::hex(0x60CDFF).alpha(0.45);
    dark.shadow = Color::hex(0x000000).alpha(0.35);
    dark.scrim = Color::hex(0x000000).alpha(0.55);
    dark.tooltip = Color::hex(0xF0F0F0);
    dark.tooltip_foreground = Color::hex(0x1A1A1A);
    dark.selection = Color::hex(0x60CDFF).alpha(0.25);
    dark.radius_sm = 4.0;
    dark.radius = 4.0;
    dark.radius_lg = 8.0;
    dark.control_height_sm = 28.0;
    dark.control_height = 32.0;
    dark.control_height_lg = 36.0;
    dark.row_height = 34.0;
    dark.spacing = 8.0;
    dark.motion = 0.10;
    dark.font_size = 14.0;
    dark.font_size_sm = 12.0;
    dark.font_size_heading = 20.0;
    dark.font_size_title = 28.0;
    (light, dark)
}

/// 应用级主题对：CPUI 的 `set_themes` 在所有窗口间同步，因此按整个应用是否拥有焦点切换
/// WinUI 的失焦配色（强调色、选中指示、主按钮等统一变灰）。
pub fn app_themes(focused: bool) -> (Theme, Theme) {
    let (mut light, mut dark) = fluent_themes();
    if !focused {
        light.accent = Color::hex(0x8A8A8A);
        light.accent_hover = Color::hex(0x7A7A7A);
        light.accent_active = Color::hex(0x6A6A6A);
        light.ring = Color::hex(0x8A8A8A).alpha(0.30);
        light.selection = Color::hex(0x000000).alpha(0.12);
        dark.accent = Color::hex(0x6E6E6E);
        dark.accent_hover = Color::hex(0x7A7A7A);
        dark.accent_active = Color::hex(0x5E5E5E);
        dark.accent_foreground = Color::hex(0xFFFFFF);
        dark.ring = Color::hex(0x8A8A8A).alpha(0.35);
        dark.selection = Color::hex(0xFFFFFF).alpha(0.18);
    }
    (light, dark)
}

/// 内容面板的实色背景（WinUI LayerFillColorDefault），不随亚克力透出。
pub fn solid_pane(theme: &Theme) -> Color {
    if theme.is_dark() {
        Color::hex(0x202020)
    } else {
        Color::hex(0xF3F3F3)
    }
}

/// 亚克力窗口的染色层：深色/浅色半透明 tint 覆盖模糊背景，保证点击命中并接近 WinUI 观感。
/// 模糊与主染色由系统亚克力提供，这里只补一层很淡的色调并保持像素 alpha 非零。
pub fn acrylic_tint(dark: bool) -> Color {
    if dark {
        Color::hex(0x202020).alpha(0.15)
    } else {
        Color::hex(0xF3F3F3).alpha(0.20)
    }
}
