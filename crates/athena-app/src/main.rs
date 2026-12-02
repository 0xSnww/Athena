mod ascii_bg;
mod state;
mod theme;
mod views;
mod widgets;

use ascii_bg::ascii_background_layer;
use gpui_kit::{
    AppContext, Bounds, Context, InteractiveElement, IntoElement, KeyBinding, ParentElement,
    Render, StatefulInteractiveElement, Styled, TitlebarOptions, Window,
    WindowBackgroundAppearance, WindowBounds, WindowOptions, div, point, px, size,
};
use state::{AthenaWorkspace, CenterView};
use theme::AthenaTheme;
use widgets::{square_icon_btn, status_badge};

gpui_kit::actions!(
    athena,
    [
        Quit,
        ToggleTerminal,
        ToggleBuddy,
        ToggleSidebar,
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

        let proj_name = self
            .active_project()
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "workspace".into());
        let active_title = self
            .active_thread()
            .map(|t| t.title.clone())
            .unwrap_or_else(|| "Athena".into());
        let center_label = match self.center_view {
            CenterView::Chat => format!("{active_title} · {proj_name}"),
            CenterView::Diff => format!("Changes · {proj_name}"),
            CenterView::Worktrees => format!("Worktrees · {proj_name}"),
            CenterView::Browser => "Browser Preview".into(),
            CenterView::Devices => "Device Emulators".into(),
            CenterView::Swarm => "Agent Swarm".into(),
            CenterView::Environments => "Machines & Tailscale".into(),
            CenterView::Automations => "Automations & Workflows".into(),
            CenterView::Settings => "Settings".into(),
        };

        let active_runs = self.running_thread_count();
        let sidebar_open = self.sidebar_expanded;

        // Frameless main-canvas header (Zeron × Grok Build × Shipspace):
        // when the sidebar is expanded, traffic lights live in the sidebar header so this bar starts cleanly at left;
        // when collapsed, we pad past the traffic lights on the left.
        let canvas_header = div()
            .h(px(44.0))
            .w_full()
            .pl(px(if sidebar_open { 16.0 } else { 84.0 }))
            .pr(px(14.0))
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .children((!sidebar_open).then(|| {
                        square_icon_btn("hdr-expand-sb", "◧", false, 26.0).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.sidebar_expanded = true;
                                cx.notify();
                            },
                        ))
                    }))
                    .child(
                        div()
                            .w(px(18.0))
                            .h(px(18.0))
                            .rounded_full()
                            .bg(AthenaTheme::card_hover())
                            .border_1()
                            .border_color(AthenaTheme::border_specular())
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(10.0))
                            .text_color(AthenaTheme::text_primary())
                            .child("✦"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(AthenaTheme::text_primary())
                            .child(center_label),
                    )
                    .children((active_runs > 0).then(|| {
                        status_badge(format!("{active_runs} active"), AthenaTheme::status_amber())
                    }))
                    .children(banner.map(|b| {
                        let short: String = b.chars().take(44).collect();
                        status_badge(short, AthenaTheme::status_emerald())
                    })),
            )
            .child(views::rail::render_rail(self, window, cx));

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

        let sidebar = views::sidebar::render_sidebar(self, window, cx);
        let buddy = if show_buddy {
            Some(views::buddy::render_buddy(self, window, cx))
        } else {
            None
        };
        let term_drawer = if show_terminal {
            Some(views::terminal_drawer::render_terminal_drawer(
                self, window, cx,
            ))
        } else {
            None
        };
        let palette_overlay = if show_palette {
            Some(views::command_palette::render_command_palette(
                self, window, cx,
            ))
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
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
                this.sidebar_expanded = !this.sidebar_expanded;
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
            .child(
                div()
                    .relative()
                    .size_full()
                    .flex()
                    .child(sidebar)
                    .child(
                        // Main obsidian canvas with halftone stippled flanks behind header, chat & floating cards
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            .child(ascii_background_layer(ascii_preset, self.has_active_work()))
                            .child(
                                div()
                                    .relative()
                                    .size_full()
                                    .flex()
                                    .flex_col()
                                    .child(canvas_header)
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_h_0()
                                            .flex()
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .h_full()
                                                    .flex()
                                                    .flex_col()
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_h_0()
                                                            .flex()
                                                            .child(center_panel),
                                                    )
                                                    .children(term_drawer),
                                            )
                                            .children(buddy),
                                    ),
                            ),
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
            theme::install_component_theme(cx);
            cx.on_action(|_: &Quit, cx| cx.quit());
            cx.bind_keys([
                KeyBinding::new("cmd-q", Quit, None),
                KeyBinding::new("cmd-j", ToggleTerminal, None),
                KeyBinding::new("cmd-b", ToggleBuddy, None),
                KeyBinding::new("cmd-\\", ToggleSidebar, None),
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
                    title: Some("Athena".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(16.0), px(15.0))),
                }),
                ..Default::default()
            };

            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| AthenaWorkspace::new(window, cx))
            })
            .expect("failed to open Athena ADE window");
        });
}
