use crate::state::AthenaWorkspace;
use crate::theme::AthenaTheme;
use crate::widgets::{glass_card, glass_pill_btn, square_icon_btn, square_lucide_btn, status_badge};
use athena_browser::DevicePreset;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, canvas, div, px,
};

pub fn render_browser(
    ws: &AthenaWorkspace,
    window: &mut Window,
    cx: &mut Context<AthenaWorkspace>,
) -> AnyElement {
    ws.sync_webview_bounds(window);

    let presets = [
        DevicePreset::Desktop1440,
        DevicePreset::IPhone18Pro,
        DevicePreset::IPadPro13,
        DevicePreset::Pixel9Pro,
    ];
    let mut preset_row = div().flex().items_center().gap(px(4.0));
    for (i, p) in presets.iter().enumerate() {
        let target = *p;
        let active = ws.browser_state.selected_device == target;
        preset_row = preset_row.child(
            glass_pill_btn(("dev-preset", i), p.label(), active, None).on_click(cx.listener(
                move |this, _, window, cx| {
                    this.browser_state.selected_device = target;
                    this.sync_webview_bounds(window);
                    cx.notify();
                },
            )),
        );
    }

    let toolbar = glass_card()
        .p(px(10.0))
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(
            square_lucide_btn("wv-back", IconName::ArrowLeft, false, 28.0).on_click(cx.listener(
                |this, _, _, cx| {
                    if let Some(wv) = &this.webview {
                        let _ = wv.go_back();
                    }
                    cx.notify();
                },
            )),
        )
        .child(
            square_lucide_btn("wv-fwd", IconName::ArrowRight, false, 28.0).on_click(cx.listener(
                |this, _, _, cx| {
                    if let Some(wv) = &this.webview {
                        let _ = wv.go_forward();
                    }
                    cx.notify();
                },
            )),
        )
        .child(
            square_lucide_btn("wv-reload", IconName::RotateCw, false, 28.0).on_click(cx.listener(
                |this, _, _, cx| {
                    if let Some(wv) = &this.webview {
                        let _ = wv.reload();
                    }
                    cx.notify();
                },
            )),
        )
        .child(
            div()
                .flex_1()
                .px(px(8.0))
                .py(px(2.0))
                .rounded(px(8.0))
                .bg(AthenaTheme::shell_bg())
                .border_1()
                .border_color(AthenaTheme::border_hairline())
                .child(
                    Input::new(&ws.browser_url_input)
                        .appearance(false)
                        .bordered(false),
                ),
        )
        .child(
            glass_pill_btn("wv-go", "Go", true, Some(AthenaTheme::accent_cyan())).on_click(
                cx.listener(|this, _, _, cx| {
                    this.navigate_browser(cx);
                }),
            ),
        )
        .child(preset_row)
        .child(
            glass_pill_btn(
                "wv-console-btn",
                format!("Console ({})", ws.browser_state.console_logs.len()),
                ws.browser_state.show_console,
                None,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.browser_state.show_console = !this.browser_state.show_console;
                this.sync_webview_bounds(window);
                cx.notify();
            })),
        )
        .child(
            glass_pill_btn("wv-devtools-btn", "DevTools", false, None).on_click(cx.listener(
                |this, _, _, _cx| {
                    if let Some(wv) = &this.webview {
                        wv.open_devtools();
                    }
                },
            )),
        )
        .child(
            glass_pill_btn(
                "design-mode-btn",
                if ws.browser_state.design_mode_enabled {
                    "◎ Design: ON"
                } else {
                    "◎ Design: OFF"
                },
                ws.browser_state.design_mode_enabled,
                Some(AthenaTheme::accent_indigo()),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.toggle_design_mode(cx);
            })),
        );

    // Multi-tab bar + Take Control toggle
    let mut tabs_bar = glass_card()
        .p(px(6.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(6.0));
    let mut tab_pills = div().flex().items_center().gap(px(4.0));
    let tab_count = ws.browser_state.tabs.len();
    for (idx, tab) in ws.browser_state.tabs.iter().enumerate() {
        let tid_sel = tab.id.clone();
        let tid_close = tab.id.clone();
        let active = tab.id == ws.browser_state.active_tab_id;
        tab_pills = tab_pills
            .child(
                glass_pill_btn(
                    ("br-tab", idx),
                    tab.title.clone(),
                    active,
                    Some(AthenaTheme::accent_cyan()),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.select_browser_tab(&tid_sel, window, cx);
                })),
            )
            .children((tab_count > 1).then(|| {
                square_icon_btn(("br-close", idx), "×", false, 18.0).on_click(cx.listener(
                    move |this, _, window, cx| {
                        this.close_browser_tab(&tid_close, window, cx);
                    },
                ))
            }));
    }
    tab_pills = tab_pills.child(
        square_icon_btn("br-new-tab", "+", false, 22.0).on_click(cx.listener(
            |this, _, window, cx| {
                this.open_new_browser_tab(window, cx);
            },
        )),
    );
    tabs_bar = tabs_bar.child(tab_pills).child(
        glass_pill_btn(
            "br-take-ctrl",
            if ws.browser_state.user_override_control {
                "✋ User Control"
            } else {
                "◉ Agent Ready"
            },
            ws.browser_state.user_override_control,
            Some(AthenaTheme::status_amber()),
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.browser_state.toggle_take_control();
            cx.notify();
        })),
    );

    let (pw, ph) = ws.browser_state.selected_device.dimensions();
    let entity_for_bounds = cx.entity().clone();
    let bounds_measurer = canvas(
        move |bounds, _window, cx| {
            let x: f32 = bounds.origin.x.into();
            let y: f32 = bounds.origin.y.into();
            let w: f32 = bounds.size.width.into();
            let h: f32 = bounds.size.height.into();
            entity_for_bounds.update(cx, |this, _cx| {
                this.browser_state
                    .update_measured_viewport(x as f64, y as f64, w as f64, h as f64);
            });
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0();

    let viewport_placeholder = glass_card()
        .relative()
        .flex_1()
        .h_full()
        .p(px(14.0))
        .flex()
        .flex_col()
        .justify_between()
        .child(bounds_measurer)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(status_badge(
                    format!(
                        "{} ({pw}×{ph}) · {}",
                        ws.browser_state.selected_device.label(),
                        ws.browser_state.url
                    ),
                    AthenaTheme::accent_cyan(),
                ))
                .child(status_badge(
                    if ws.webview.is_some() {
                        "WKWebView Active"
                    } else {
                        "GPUI Preview Host"
                    },
                    AthenaTheme::status_emerald(),
                )),
        )
        .child(
            div()
                .text_xs()
                .text_color(AthenaTheme::text_muted())
                .child(
                    ws.webview_error
                        .clone()
                        .unwrap_or_else(|| "Native WKWebView mounted here. With Design Mode ON, click any element in the page to inspect attributes & framework components.".to_string()),
                ),
        );

    let console_drawer = if ws.browser_state.show_console {
        let log_lines: String = ws
            .browser_state
            .console_logs
            .iter()
            .rev()
            .take(6)
            .map(|(lvl, msg)| format!("[{lvl}] {msg}"))
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join("\n");
        Some(
            glass_card()
                .h(px(120.0))
                .p(px(8.0))
                .font_family("Menlo")
                .text_xs()
                .text_color(AthenaTheme::text_secondary())
                .child(log_lines),
        )
    } else {
        None
    };

    // Right-hand Design Mode Clickable Attributes & Multi-Annotation Batch Inspector
    let mut inspector = glass_card()
        .w(px(296.0))
        .h_full()
        .p(px(12.0))
        .flex()
        .flex_col()
        .gap(px(9.0))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_xs()
                        .text_color(AthenaTheme::text_primary())
                        .child("DESIGN MODE · ATTRIBUTES"),
                )
                .child(status_badge(
                    format!("Batch: {}", ws.browser_state.pending_annotations.len()),
                    AthenaTheme::accent_indigo(),
                )),
        );

    if let Some(elem) = &ws.browser_state.selected_element {
        inspector = inspector.child(
            div()
                .p(px(8.0))
                .rounded(px(8.0))
                .bg(AthenaTheme::shell_bg())
                .border_1()
                .border_color(AthenaTheme::border_hairline())
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(AthenaTheme::accent_cyan())
                        .child(elem.selector.clone()),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_xs()
                        .child(
                            div()
                                .text_color(AthenaTheme::text_muted())
                                .child(format!("<{}> · {}", elem.tag, elem.box_model)),
                        )
                        .children(
                            elem.component_name
                                .as_ref()
                                .map(|c| status_badge(format!("<{c} />"), AthenaTheme::accent_indigo())),
                        ),
                ),
        );

        let mut attrs_col = div()
            .id("design-attrs-list")
            .flex_1()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(6.0));
        for (i, attr) in elem.attributes.iter().enumerate() {
            let selected = ws.browser_state.selected_attribute_idx == Some(i);
            attrs_col = attrs_col.child(
                div()
                    .id(("attr-chip", i))
                    .p(px(8.0))
                    .rounded(px(8.0))
                    .cursor_pointer()
                    .bg(if selected {
                        AthenaTheme::accent_indigo().opacity(0.20)
                    } else {
                        AthenaTheme::glass_button_bg()
                    })
                    .border_1()
                    .border_color(if selected {
                        AthenaTheme::accent_indigo().opacity(0.65)
                    } else {
                        AthenaTheme::border_hairline()
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.browser_state.selected_attribute_idx = Some(i);
                        cx.notify();
                    }))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_xs()
                            .child(
                                div()
                                    .font_family("Menlo")
                                    .text_color(AthenaTheme::accent_cyan())
                                    .child(attr.name.clone()),
                            )
                            .child(
                                div()
                                    .text_color(AthenaTheme::text_muted())
                                    .child(attr.category.clone()),
                            ),
                    )
                    .child(
                        div()
                            .font_family("Menlo")
                            .text_xs()
                            .text_color(AthenaTheme::text_secondary())
                            .child(attr.value.clone()),
                    ),
            );
        }
        inspector = inspector.child(attrs_col);
    }

    let pending_count = ws.browser_state.pending_annotations.len();
    inspector = inspector
        .child(
            div()
                .px(px(8.0))
                .py(px(3.0))
                .rounded(px(8.0))
                .bg(AthenaTheme::shell_bg())
                .border_1()
                .border_color(AthenaTheme::border_hairline())
                .child(
                    Input::new(&ws.annotation_input)
                        .appearance(false)
                        .bordered(false),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    glass_pill_btn("stage-ann-btn", "+ Stage", false, None)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.stage_design_annotation(window, cx);
                        })),
                )
                .child(
                    glass_pill_btn(
                        "send-ann-btn",
                        if pending_count > 0 {
                            format!("Send All ({pending_count}) ↵")
                        } else {
                            "Send to Chat ↵".into()
                        },
                        true,
                        Some(AthenaTheme::accent_indigo()),
                    )
                    .flex_1()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.send_design_annotation_to_chat(window, cx);
                    })),
                ),
        );

    div()
        .flex_1()
        .h_full()
        .p(px(12.0))
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(tabs_bar)
        .child(toolbar)
        .child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .gap(px(10.0))
                .child(
                    div()
                        .flex_1()
                        .h_full()
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(viewport_placeholder)
                        .children(console_drawer),
                )
                .child(inspector),
        )
        .into_any_element()
}
