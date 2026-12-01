use crate::state::AthenaWorkspace;
use crate::theme::AthenaTheme;
use crate::widgets::{glass_card, glass_pill_btn, status_badge};
use athena_browser::{DeviceEmulatorManager, DevicePlatform};
use gpui_kit::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, img, px,
};

pub fn render_devices(
    ws: &AthenaWorkspace,
    _window: &mut Window,
    cx: &mut Context<AthenaWorkspace>,
) -> AnyElement {
    let header = glass_card()
        .p(px(12.0))
        .flex()
        .items_center()
        .justify_between()
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_sm()
                        .text_color(AthenaTheme::text_primary())
                        .child("Device Emulation (iOS Simulator & Android ADB)"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(AthenaTheme::text_muted())
                        .child("Boot simulators, open local dev URLs, or capture live screenshots"),
                ),
        )
        .child(
            glass_pill_btn(
                "refresh-devices-btn",
                "↻ Scan Devices",
                true,
                Some(AthenaTheme::accent_cyan()),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.scan_devices_async(cx);
            })),
        );

    let mut list = div()
        .id("devices-scroll-list")
        .flex_1()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(8.0));

    for (idx, dev) in ws.devices.iter().enumerate() {
        let udid = dev.id.clone();
        let udid_url = dev.id.clone();
        let udid_dark = dev.id.clone();
        let udid_stream = dev.id.clone();
        let udid_shot = dev.id.clone();
        let is_streaming = ws
            .sim_stream
            .as_ref()
            .is_some_and(|s| s.udid() == dev.id && s.is_running());
        let booted = dev.state.eq_ignore_ascii_case("Booted");
        let platform_tag = match dev.platform {
            DevicePlatform::Ios => "iOS",
            DevicePlatform::Android => "Android",
        };
        list = list.child(
            glass_card()
                .p(px(11.0))
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(3.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(AthenaTheme::text_primary())
                                        .child(dev.name.clone()),
                                )
                                .child(status_badge(platform_tag, AthenaTheme::accent_indigo()))
                                .child(status_badge(
                                    dev.state.clone(),
                                    if booted {
                                        AthenaTheme::status_emerald()
                                    } else {
                                        AthenaTheme::text_muted()
                                    },
                                )),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(AthenaTheme::text_muted())
                                .child(format!("{} · {}", dev.runtime, dev.id)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            glass_pill_btn(
                                ("boot-dev", idx),
                                if booted { "Open Sim" } else { "Boot" },
                                booted,
                                Some(AthenaTheme::accent_cyan()),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.boot_or_open_device(&udid, cx);
                            })),
                        )
                        .child(
                            glass_pill_btn(("url-dev", idx), "Open URL", false, None).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    let url = this.browser_state.url.clone();
                                    let _ =
                                        DeviceEmulatorManager::open_url_in_simulator(&udid_url, &url);
                                    this.status_banner = Some(format!("Opened {url} in simulator"));
                                    cx.notify();
                                }),
                            ),
                        )
                        .child(
                            glass_pill_btn(("dark-dev", idx), "Dark UI", false, None).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.toggle_device_appearance(&udid_dark, true, cx);
                                }),
                            ),
                        )
                        .child(
                            glass_pill_btn(
                                ("stream-dev", idx),
                                if is_streaming { "■ Stop Live" } else { "▶ Live" },
                                is_streaming,
                                Some(if is_streaming {
                                    AthenaTheme::status_rose()
                                } else {
                                    AthenaTheme::status_emerald()
                                }),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_device_live_stream(&udid_stream, cx);
                            })),
                        )
                        .child(
                            glass_pill_btn(
                                ("shot-dev", idx),
                                "Screenshot",
                                false,
                                Some(AthenaTheme::accent_indigo()),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.capture_device_screenshot(&udid_shot, cx);
                            })),
                        ),
                ),
        );
    }

    let preview_pane = glass_card()
        .w(px(260.0))
        .h_full()
        .p(px(12.0))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(8.0))
        .child(status_badge("SIMULATOR PREVIEW", AthenaTheme::accent_indigo()))
        .child(if let Some(shot_path) = &ws.sim_screenshot_path {
            div()
                .flex_1()
                .w_full()
                .rounded(px(14.0))
                .border_2()
                .border_color(AthenaTheme::border_specular())
                .overflow_hidden()
                .child(img(shot_path.clone()).size_full())
                .into_any_element()
        } else {
            div()
                .flex_1()
                .w_full()
                .rounded(px(14.0))
                .border_1()
                .border_color(AthenaTheme::border_hairline())
                .bg(AthenaTheme::shell_bg())
                .flex()
                .items_center()
                .justify_center()
                .p(px(12.0))
                .text_xs()
                .text_color(AthenaTheme::text_muted())
                .child("Boot a simulator and click Screenshot to preview its screen live.")
                .into_any_element()
        });

    div()
        .flex_1()
        .h_full()
        .p(px(12.0))
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(header)
        .child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .gap(px(10.0))
                .child(list)
                .child(preview_pane),
        )
        .into_any_element()
}
