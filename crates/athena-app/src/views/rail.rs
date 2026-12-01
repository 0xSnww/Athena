use crate::state::{AthenaWorkspace, CenterView};
use crate::theme::AthenaTheme;
use crate::widgets::square_lucide_btn;
use gpui_kit::assets::IconName;
use gpui_kit::{
    AnyElement, Context, IntoElement, ParentElement, StatefulInteractiveElement, Styled, Window,
    div, px,
};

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

    let mut top_col = div().flex().flex_col().items_center().gap(px(8.0));
    top_col = top_col.child(
        square_lucide_btn("rail-cmdk", IconName::Search, ws.command_palette_open, 34.0)
            .on_click(cx.listener(|this, _, _, cx| {
                this.command_palette_open = !this.command_palette_open;
                cx.notify();
            })),
    );

    for (idx, (view, icon)) in nav_items.iter().enumerate() {
        let target = *view;
        let active = ws.center_view == target;
        top_col = top_col.child(
            square_lucide_btn(("rail-nav", idx), *icon, active, 34.0).on_click(cx.listener(
                move |this, _, window, cx| {
                    this.set_center_view(target, window, cx);
                },
            )),
        );
    }

    let bottom_col = div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(8.0))
        .child(
            square_lucide_btn(
                "rail-ascii",
                IconName::Moon,
                !matches!(ws.ascii_preset, athena_core::AsciiPreset::Off),
                34.0,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                let next = this.ascii_preset.next();
                this.set_ascii_preset(next, cx);
                this.status_banner = Some(format!("ASCII backdrop: {}", next.label()));
            })),
        )
        .child(
            square_lucide_btn(
                "rail-term",
                IconName::Terminal,
                ws.show_terminal_drawer,
                34.0,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.show_terminal_drawer = !this.show_terminal_drawer;
                cx.notify();
            })),
        )
        .child(
            square_lucide_btn("rail-buddy", IconName::Bot, ws.show_buddy, 34.0).on_click(
                cx.listener(|this, _, _, cx| {
                    this.show_buddy = !this.show_buddy;
                    cx.notify();
                }),
            ),
        )
        .child(
            square_lucide_btn(
                "rail-settings",
                IconName::Settings,
                ws.center_view == CenterView::Settings,
                34.0,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.set_center_view(CenterView::Settings, window, cx);
            })),
        );

    div()
        .w(px(54.0))
        .h_full()
        .bg(AthenaTheme::rail_bg())
        .border_r_1()
        .border_color(AthenaTheme::border_hairline())
        .pt(px(12.0))
        .pb(px(12.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_between()
        .child(top_col)
        .child(bottom_col)
        .into_any_element()
}
