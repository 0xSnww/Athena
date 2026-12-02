use crate::state::{AthenaWorkspace, CenterView};
use crate::theme::AthenaTheme;
use crate::widgets::square_lucide_btn;
use gpui_kit::assets::IconName;
use gpui_kit::{
    AnyElement, Context, IntoElement, ParentElement, StatefulInteractiveElement, Styled, Window,
    div, px,
};

/// Compact monochrome header navigation & utility icon strip (replaces the old bulky 54px boxed left rail).
pub fn render_rail(
    ws: &AthenaWorkspace,
    _window: &mut Window,
    cx: &mut Context<AthenaWorkspace>,
) -> AnyElement {
    let nav_items: &[(CenterView, IconName)] = &[
        (CenterView::Chat, IconName::MessageSquare),
        (CenterView::Diff, IconName::FileDiff),
        (CenterView::Worktrees, IconName::GitBranch),
        (CenterView::Browser, IconName::Globe),
        (CenterView::Devices, IconName::Smartphone),
        (CenterView::Swarm, IconName::Sparkles),
        (CenterView::Environments, IconName::Network),
        (CenterView::Automations, IconName::Clock),
    ];

    let mut strip = div().flex().items_center().gap(px(2.0));

    for (idx, (view, icon)) in nav_items.iter().enumerate() {
        let target = *view;
        let active = ws.center_view == target;
        strip = strip.child(
            square_lucide_btn(("hdr-nav", idx), *icon, active, 28.0).on_click(cx.listener(
                move |this, _, window, cx| {
                    this.set_center_view(target, window, cx);
                },
            )),
        );
    }

    strip
        .child(
            div()
                .w(px(1.0))
                .h(px(14.0))
                .mx(px(4.0))
                .bg(AthenaTheme::border_hairline()),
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
            square_lucide_btn("hdr-buddy", IconName::Bot, ws.show_buddy, 28.0).on_click(
                cx.listener(|this, _, _, cx| {
                    this.show_buddy = !this.show_buddy;
                    cx.notify();
                }),
            ),
        )
        .child(
            square_lucide_btn(
                "hdr-ascii",
                IconName::Moon,
                !matches!(ws.ascii_preset, athena_core::AsciiPreset::Off),
                28.0,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                let next = this.ascii_preset.next();
                this.set_ascii_preset(next, cx);
            })),
        )
        .child(
            square_lucide_btn(
                "hdr-settings",
                IconName::Settings,
                ws.center_view == CenterView::Settings,
                28.0,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.set_center_view(CenterView::Settings, window, cx);
            })),
        )
        .into_any_element()
}
