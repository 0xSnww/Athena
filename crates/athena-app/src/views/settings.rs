use crate::state::AthenaWorkspace;
use crate::theme::AthenaTheme;
use crate::widgets::{glass_card, glass_pill_btn, status_badge};
use athena_agents::SecretStore;
use athena_core::{AsciiPreset, ProviderKind};
use gpui_kit::component::input::Input;
use gpui_kit::{
    AnyElement, Context, IntoElement, ParentElement, StatefulInteractiveElement, Styled, Window, div,
    px,
};

pub fn render_settings(
    ws: &AthenaWorkspace,
    _window: &mut Window,
    cx: &mut Context<AthenaWorkspace>,
) -> AnyElement {
    let presets = [
        AsciiPreset::Topography,
        AsciiPreset::Circuit,
        AsciiPreset::Starfield,
        AsciiPreset::Matrix,
        AsciiPreset::Off,
    ];
    let mut preset_row = div().flex().flex_wrap().gap(px(6.0));
    for (i, p) in presets.iter().enumerate() {
        let target = *p;
        preset_row = preset_row.child(
            glass_pill_btn(("set-ascii", i), p.label(), ws.ascii_preset == target, None).on_click(
                cx.listener(move |this, _, _, cx| {
                    this.set_ascii_preset(target, cx);
                }),
            ),
        );
    }

    let anth_set = SecretStore::get_api_key(ProviderKind::AnthropicApi).is_some();
    let oai_set = SecretStore::get_api_key(ProviderKind::OpenAiApi).is_some();
    let gem_set = SecretStore::get_api_key(ProviderKind::GeminiApi).is_some();

    let appearance_card = glass_card()
        .p(px(14.0))
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(
            div()
                .text_sm()
                .text_color(AthenaTheme::text_primary())
                .child("Appearance & Runtime Defaults"),
        )
        .child(
            div()
                .text_xs()
                .text_color(AthenaTheme::text_muted())
                .child("Animated ASCII Background Preset (persisted in SQLite):"),
        )
        .child(preset_row)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    glass_pill_btn(
                        "set-live-cli",
                        if ws.use_live_cli {
                            "Agent Mode: Live CLI & Direct API"
                        } else {
                            "Agent Mode: Fast Local Preview"
                        },
                        ws.use_live_cli,
                        Some(AthenaTheme::accent_cyan()),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_live_cli(cx);
                    })),
                )
                .child(
                    glass_pill_btn(
                        "clear-demo-btn",
                        "Clear Demo Seed Data",
                        false,
                        Some(AthenaTheme::status_rose()),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.clear_demo_workspace(cx);
                    })),
                ),
        );

    let keychain_card = glass_card()
        .p(px(14.0))
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_sm()
                        .text_color(AthenaTheme::text_primary())
                        .child("Direct API Keys (macOS Keychain)"),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(6.0))
                        .child(status_badge(
                            if anth_set { "Anthropic ✓" } else { "Anthropic —" },
                            if anth_set { AthenaTheme::status_emerald() } else { AthenaTheme::text_muted() },
                        ))
                        .child(status_badge(
                            if oai_set { "OpenAI ✓" } else { "OpenAI —" },
                            if oai_set { AthenaTheme::status_emerald() } else { AthenaTheme::text_muted() },
                        ))
                        .child(status_badge(
                            if gem_set { "Gemini ✓" } else { "Gemini —" },
                            if gem_set { AthenaTheme::status_emerald() } else { AthenaTheme::text_muted() },
                        )),
                ),
        )
        .child(
            div()
                .px(px(8.0))
                .rounded(px(8.0))
                .bg(AthenaTheme::shell_bg())
                .border_1()
                .border_color(AthenaTheme::border_hairline())
                .child(
                    Input::new(&ws.api_anthropic_input)
                        .appearance(false)
                        .bordered(false),
                ),
        )
        .child(
            div()
                .px(px(8.0))
                .rounded(px(8.0))
                .bg(AthenaTheme::shell_bg())
                .border_1()
                .border_color(AthenaTheme::border_hairline())
                .child(
                    Input::new(&ws.api_openai_input)
                        .appearance(false)
                        .bordered(false),
                ),
        )
        .child(
            div()
                .px(px(8.0))
                .rounded(px(8.0))
                .bg(AthenaTheme::shell_bg())
                .border_1()
                .border_color(AthenaTheme::border_hairline())
                .child(
                    Input::new(&ws.api_gemini_input)
                        .appearance(false)
                        .bordered(false),
                ),
        )
        .child(
            glass_pill_btn(
                "save-keys-btn",
                "Save Keys to Keychain",
                true,
                Some(AthenaTheme::accent_cyan()),
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.save_api_keys(window, cx);
            })),
        );

    let daemon_mcp_url = ws
        .embedded_daemon
        .as_ref()
        .map(|d| d.mcp_url())
        .unwrap_or_else(|| "Embedded daemon offline".into());

    let daemon_card = glass_card()
        .p(px(14.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_sm()
                        .text_color(AthenaTheme::text_primary())
                        .child("Athena Daemon & Built-In MCP Server"),
                )
                .child(status_badge(
                    if ws.remote_daemon_url.is_some() {
                        "Remote Daemon Active"
                    } else if ws.embedded_daemon.is_some() {
                        "Local Daemon Live · 23 MCP Tools"
                    } else {
                        "Offline"
                    },
                    AthenaTheme::status_emerald(),
                )),
        )
        .child(
            div()
                .font_family("Menlo")
                .text_xs()
                .text_color(AthenaTheme::accent_cyan())
                .child(format!("Auto-injected MCP Endpoint: {daemon_mcp_url}")),
        )
        .children(ws.remote_daemon_url.as_ref().map(|url| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(AthenaTheme::status_emerald())
                        .child(format!("Connected Remote Daemon: {url}")),
                )
                .child(
                    glass_pill_btn(
                        "disc-remote-daemon",
                        "Disconnect",
                        false,
                        Some(AthenaTheme::status_rose()),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.disconnect_remote_daemon(cx);
                    })),
                )
        }))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .flex_1()
                        .px(px(8.0))
                        .rounded(px(8.0))
                        .bg(AthenaTheme::shell_bg())
                        .border_1()
                        .border_color(AthenaTheme::border_hairline())
                        .child(
                            Input::new(&ws.remote_daemon_url_input)
                                .appearance(false)
                                .bordered(false),
                        ),
                )
                .child(
                    div()
                        .w(px(180.0))
                        .px(px(8.0))
                        .rounded(px(8.0))
                        .bg(AthenaTheme::shell_bg())
                        .border_1()
                        .border_color(AthenaTheme::border_hairline())
                        .child(
                            Input::new(&ws.remote_daemon_token_input)
                                .appearance(false)
                                .bordered(false),
                        ),
                )
                .child(
                    glass_pill_btn(
                        "conn-remote-daemon",
                        "⇄ Connect Remote",
                        true,
                        Some(AthenaTheme::accent_indigo()),
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.connect_remote_daemon(window, cx);
                    })),
                ),
        );

    let bundle_card = glass_card()
        .p(px(14.0))
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            div()
                .text_sm()
                .text_color(AthenaTheme::text_primary())
                .child("macOS App Packaging & Release Verification"),
        )
        .child(
            div()
                .font_family("Menlo")
                .text_xs()
                .text_color(AthenaTheme::text_secondary())
                .child("./scripts/release_check.sh && ./scripts/bundle_macos.sh  ->  dist/Athena.app"),
        );

    div()
        .flex_1()
        .h_full()
        .p(px(12.0))
        .flex()
        .flex_col()
        .gap(px(12.0))
        .child(appearance_card)
        .child(daemon_card)
        .child(keychain_card)
        .child(bundle_card)
        .into_any_element()
}
