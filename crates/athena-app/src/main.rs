mod ascii_bg;
mod state;
mod theme;
mod views;
mod widgets;

use ascii_bg::ascii_background_layer;
use gpui_kit::{
    AppContext, Bounds, Context, InteractiveElement, IntoElement, KeyBinding, ParentElement,
    Render, Styled, TitlebarOptions, Window, WindowBackgroundAppearance, WindowBounds,
    WindowOptions, div, point, px, size,
};
use state::{AthenaWorkspace, CenterView};
use theme::AthenaTheme;
use widgets::status_badge;

gpui_kit::actions!(
    athena,
    [
        Quit,
        ToggleTerminal,
        ToggleBuddy,
        ToggleCommandPalette,
        CancelTurn,
        NewChat,
        ViewChat,
        ViewDiff,
        ViewWorktrees,
        ViewBrowser,
        ViewDevices,
        ViewSwarm,
        ViewEnvironments,
        ViewAutomations,
        ViewSettings,
    ]
);

impl Render for AthenaWorkspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ascii_preset = self.ascii_preset;
        let show_buddy = self.show_buddy;
        let show_terminal = self.show_terminal_drawer;
        let show_palette = self.command_palette_open;
        let banner = self.status_banner.clone();

        let titlebar = div()
            .h(px(38.0))
            .w_full()
            .pl(px(82.0))
            .pr(px(14.0))
            .border_b_1()
            .border_color(AthenaTheme::border_hairline())
            .bg(AthenaTheme::rail_bg())
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_xs()
                            .text_color(AthenaTheme::text_primary())
                            .child("ATHENA ADE"),
                    )
                    .child(status_badge(
                        format!("ASCII: {}", ascii_preset.label()),
                        AthenaTheme::accent_cyan(),
                    ))
                    .children(banner.map(|b| status_badge(b, AthenaTheme::status_emerald()))),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(AthenaTheme::text_muted())
                    .child("⌘K Palette · ⌘1-8 Views · ⌘J PTY · ⌘B Buddy · ⌘N Chat"),
            );

        let center_panel = match self.center_view {
            CenterView::Chat => views::chat::render_chat(self, window, cx),
            CenterView::Diff => views::diff::render_diff(self, window, cx),
            CenterView::Worktrees => {
                views::worktrees::render_worktrees(self, window, cx).into_any_element()
            }
            CenterView::Browser => views::browser::render_browser(self, window, cx),
            CenterView::Devices => views::devices::render_devices(self, window, cx),
            CenterView::Swarm => views::swarm::render_swarm(self, window, cx),
            CenterView::Environments => views::environments::render_environments(self, window, cx),
            CenterView::Automations => views::automations::render_automations(self, window, cx),
            CenterView::Settings => views::settings::render_settings(self, window, cx),
        };

        let rail = views::rail::render_rail(self, window, cx);
        let sidebar = views::sidebar::render_sidebar(self, window, cx);
        let buddy = if show_buddy {
            Some(views::buddy::render_buddy(self, window, cx))
        } else {
            None
        };
        let term_drawer = if show_terminal {
            Some(views::terminal_drawer::render_terminal_drawer(self, window, cx))
        } else {
            None
        };
        let palette_overlay = if show_palette {
            Some(views::command_palette::render_command_palette(self, window, cx))
        } else {
            None
        };

        div()
            .relative()
            .size_full()
            .bg(AthenaTheme::shell_bg())
            .text_color(AthenaTheme::text_primary())
            .on_action(cx.listener(|this, _: &ToggleTerminal, _, cx| {
                this.show_terminal_drawer = !this.show_terminal_drawer;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleBuddy, _, cx| {
                this.show_buddy = !this.show_buddy;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleCommandPalette, _, cx| {
                this.command_palette_open = !this.command_palette_open;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &CancelTurn, _, cx| {
                if this.command_palette_open {
                    this.command_palette_open = false;
                    cx.notify();
                } else {
                    this.cancel_active_turn(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &NewChat, _, cx| {
                this.create_new_chat(cx);
            }))
            .on_action(cx.listener(|this, _: &ViewChat, window, cx| {
                this.set_center_view(CenterView::Chat, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ViewDiff, window, cx| {
                this.set_center_view(CenterView::Diff, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ViewWorktrees, window, cx| {
                this.set_center_view(CenterView::Worktrees, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ViewBrowser, window, cx| {
                this.set_center_view(CenterView::Browser, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ViewDevices, window, cx| {
                this.set_center_view(CenterView::Devices, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ViewSwarm, window, cx| {
                this.set_center_view(CenterView::Swarm, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ViewEnvironments, window, cx| {
                this.set_center_view(CenterView::Environments, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ViewAutomations, window, cx| {
                this.set_center_view(CenterView::Automations, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ViewSettings, window, cx| {
                this.set_center_view(CenterView::Settings, window, cx);
            }))
            .child(ascii_background_layer(ascii_preset, self.has_active_work()))
            .child(
                div()
                    .relative()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(titlebar)
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .child(rail)
                            .child(sidebar)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .flex()
                                    .flex_col()
                                    .child(div().flex_1().min_h_0().flex().child(center_panel))
                                    .children(term_drawer),
                            )
                            .children(buddy),
                    ),
            )
            .children(palette_overlay)
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.on_action(|_: &Quit, cx| cx.quit());
            cx.bind_keys([
                KeyBinding::new("cmd-q", Quit, None),
                KeyBinding::new("cmd-j", ToggleTerminal, None),
                KeyBinding::new("cmd-b", ToggleBuddy, None),
                KeyBinding::new("cmd-k", ToggleCommandPalette, None),
                KeyBinding::new("escape", CancelTurn, None),
                KeyBinding::new("cmd-n", NewChat, None),
                KeyBinding::new("cmd-1", ViewChat, None),
                KeyBinding::new("cmd-2", ViewDiff, None),
                KeyBinding::new("cmd-3", ViewWorktrees, None),
                KeyBinding::new("cmd-4", ViewBrowser, None),
                KeyBinding::new("cmd-5", ViewDevices, None),
                KeyBinding::new("cmd-6", ViewSwarm, None),
                KeyBinding::new("cmd-7", ViewEnvironments, None),
                KeyBinding::new("cmd-8", ViewAutomations, None),
                KeyBinding::new("cmd-,", ViewSettings, None),
            ]);

            let bounds = Bounds::centered(None, size(px(1440.0), px(900.0)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_background: WindowBackgroundAppearance::Blurred,
                titlebar: Some(TitlebarOptions {
                    title: Some("Athena ADE".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(14.0), px(12.0))),
                }),
                ..Default::default()
            };

            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| AthenaWorkspace::new(window, cx))
            })
            .expect("failed to open Athena ADE window");
        });
}
