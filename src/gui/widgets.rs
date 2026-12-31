//! 可复用的 WinUI 3 风格界面组件。各个窗口/页面只组合这里的组件与 CPUI 控件，
//! 不在页面里重复堆样式细节。

use crate::persist::TaskStatus;
use cpui::{Color, IconName, Style, Theme, Ui};
use std::fmt::Display;

/// 卡片内的小标题（WinUI BodyStrong 16）。
pub fn section_title(ui: &mut Ui<'_>, text: impl Display) {
    ui.text(text).text_size(16.0).font_semibold();
}

/// 页面标题栏：大标题 + 说明 + 右侧操作区。
pub fn page_header(
    ui: &mut Ui<'_>,
    title: impl Display,
    subtitle: impl Display,
    trailing: impl FnOnce(&mut Ui<'_>),
) {
    ui.row()
        .w_fill()
        .px(28)
        .pt(22)
        .pb(12)
        .gap(12)
        .items_center()
        .children(|ui| {
            ui.text(title).text_size(26.0).font_semibold();
            ui.text(subtitle).muted().text_sm();
            ui.spacer();
            trailing(ui);
        });
}

/// 内容卡片：Fluent `CardBackgroundFillColorDefault` 表面 + 1px 描边 + 8px 圆角。
pub fn card(ui: &mut Ui<'_>, children: impl FnOnce(&mut Ui<'_>)) {
    let theme = ui.theme();
    ui.container(
        Style::column()
            .w_fill()
            .p(16)
            .gap(10)
            .bg(theme.surface)
            .border(1, theme.border)
            .rounded(8),
    )
    .children(children);
}

/// 带标题的分组卡片。
pub fn section_card(ui: &mut Ui<'_>, title: impl Display, children: impl FnOnce(&mut Ui<'_>)) {
    card(ui, |ui| {
        section_title(ui, title);
        children(ui);
    });
}

/// WinUI SettingsCard：左侧标题/说明，右侧控件，每项一张独立扁平卡片。
pub fn setting_card(
    ui: &mut Ui<'_>,
    title: impl Display,
    description: impl Display,
    control: impl FnOnce(&mut Ui<'_>),
) {
    let theme = ui.theme();
    ui.container(
        Style::row()
            .w_fill()
            .px(16)
            .py(12)
            .gap(16)
            .items_center()
            .bg(theme.surface)
            .border(1, theme.border)
            .rounded(8),
    )
    .children(|ui| {
        ui.column().fill().gap(2).children(|ui| {
            ui.text(title).font_medium();
            let description = description.to_string();
            if !description.is_empty() {
                ui.text(description).text_sm().muted();
            }
        });
        control(ui);
    });
}

/// 窗口底部操作栏：分隔线 + 按钮区。
pub fn footer_bar(ui: &mut Ui<'_>, children: impl FnOnce(&mut Ui<'_>)) {
    ui.separator();
    ui.row()
        .w_fill()
        .px(28)
        .py(12)
        .gap(8)
        .items_center()
        .children(children);
}

/// 任务状态徽章。
pub fn status_badge(ui: &mut Ui<'_>, status: TaskStatus) {
    let label = match status {
        TaskStatus::Pending => "等待中",
        TaskStatus::Running => "下载中",
        TaskStatus::Paused => "已暂停",
        TaskStatus::Completed => "已完成",
        TaskStatus::Failed => "错误",
    };
    match status {
        TaskStatus::Running => {
            ui.badge(label).success();
        }
        TaskStatus::Pending => {
            ui.badge(label).primary();
        }
        TaskStatus::Paused => {
            ui.badge(label).warning();
        }
        TaskStatus::Completed => {
            ui.badge(label).primary();
        }
        TaskStatus::Failed => {
            ui.badge(label).danger();
        }
    }
}

/// WinUI NavigationView 导航项：左侧 3px 强调色指示条 + CPUI 侧栏条目。
#[allow(clippy::too_many_arguments)]
pub fn nav_item<V: PartialEq + Copy>(
    ui: &mut Ui<'_>,
    current: &mut V,
    value: V,
    label: impl Display,
    icon: IconName,
    badge: Option<String>,
    selected: bool,
    theme: &Theme,
) {
    ui.row().w_fill().gap(2).items_center().children(|ui| {
        let bar = if selected {
            theme.accent
        } else {
            Color::hex(0).alpha(0.0)
        };
        ui.container(Style::row().w(3).h(16).rounded(2).bg(bar));
        let item = ui.sidebar_item(current, value, label).icon(icon);
        if let Some(badge) = badge {
            item.badge(badge);
        } else {
            let _ = item.response();
        }
    });
}
