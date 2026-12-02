use crate::state::{AthenaWorkspace, CenterView};
use crate::theme::AthenaTheme;
use crate::widgets::square_lucide_btn;
use gpui_kit::assets::IconName;
use gpui_kit::{
    AnyElement, Context, IntoElement, ParentElement, StatefulInteractiveElement, Styled, Window,
    div, px,
};

/// Ultra-clean 5-icon header utility strip (matching Zeron & Grok Build restraint).
/// Secondary workspace views live cleanly in the left sidebar & Command Palette (⌘K).
pub fn render_rail(
    ws: &AthenaWorkspace,
    _window: &mut Window,
    cx: &mut Context<AthenaWorkspace>,
) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(3.0))
        .child(
            square_lucide_btn(
                "hdr-diff",
                IconName::FileDiff,
                ws.center_view == CenterView::Diff,
                28.0,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                let next = if this.center_view == CenterView::Diff {
                    CenterView::Chat
                } else {
                    CenterView::Diff
                };
                this.set_center_view(next, window, cx);
            })),
        )
        .child(
            square_lucide_btn(
                "hdr-browser",
                IconName::Globe,
                ws.center_view == CenterView::Browser,
                28.0,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                let next = if this.center_view == CenterView::Browser {
                    CenterView::Chat
                } else {
                    CenterView::Browser
                };
                this.set_center_view(next, window, cx);
            })),
        )
        .child(
            square_lucide_btn(
                "hdr-term",
                IconName::Terminal,
                ws.show_terminal_drawer,
                28.0,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.show_terminal_drawer = !this.show_terminal_drawer;
                cx.notify();
            })),
        )
        .child(
            div()
                .w(px(1.0))
                .h(px(13.0))
                .mx(px(3.0))
                .bg(AthenaTheme::border_hairline()),
        )
        .child(
            square_lucide_btn("hdr-buddy", IconName::Bot, ws.show_buddy, 28.0).on_click(
                cx.listener(|this, _, _, cx| {
                    this.show_buddy = !this.show_buddy;
                    cx.notify();
                }),
            ),
        )
        .child(
            square_lucide_btn(
                "hdr-settings",
                IconName::Settings,
                ws.center_view == CenterView::Settings,
                28.0,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                let next = if this.center_view == CenterView::Settings {
                    CenterView::Chat
                } else {
                    CenterView::Settings
                };
                this.set_center_view(next, window, cx);
            })),
        )
        .into_any_element()
}
