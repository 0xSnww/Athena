use crate::state::AthenaWorkspace;
use crate::theme::AthenaTheme;
use crate::widgets::{glass_card, glass_meter_bar, glass_pill_btn, status_badge};
use athena_env::LoadBalancePolicy;
use gpui_kit::component::input::Input;
use gpui_kit::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px,
};

pub fn render_environments(
    ws: &AthenaWorkspace,
    _window: &mut Window,
    cx: &mut Context<AthenaWorkspace>,
) -> AnyElement {
    let policies = [
        LoadBalancePolicy::LeastLoaded,
        LoadBalancePolicy::LowestLatency,
        LoadBalancePolicy::PinnedProject,
        LoadBalancePolicy::CapabilityMatch,
    ];
    let mut policy_row = div().flex().items_center().gap(px(6.0));
    for (i, p) in policies.iter().enumerate() {
        let target = *p;
        policy_row = policy_row.child(
            glass_pill_btn(("lb-pol", i), p.label(), ws.lb_policy == target, None).on_click(
                cx.listener(move |this, _, _, cx| {
                    this.lb_policy = target;
                    this.recompute_routing();
                    cx.notify();
                }),
            ),
        );
    }

    let header = glass_card()
        .p(px(12.0))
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
                        .child("Linked Environments · Tailscale · SSH · Live Telemetry"),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            glass_pill_btn(
                                "probe-health-btn",
                                "⚡ Probe Health",
                                false,
                                Some(AthenaTheme::status_emerald()),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.probe_all_environment_health(cx);
                            })),
                        )
                        .child(
                            glass_pill_btn(
                                "remote-exec-btn",
                                "▶ Remote Check",
                                false,
                                Some(AthenaTheme::accent_indigo()),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.run_remote_build_on_selected_env("uname -a && uptime", cx);
                            })),
                        )
                        .child(
                            glass_pill_btn(
                                "scan-ts-ssh",
                                "⇄ Scan Tailscale & SSH",
                                true,
                                Some(AthenaTheme::accent_cyan()),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.discover_tailscale_and_ssh(cx);
                            })),
                        ),
                ),
        )
        .child(policy_row)
        .children(ws.last_routing.as_ref().map(|r| {
            div()
                .text_xs()
                .text_color(AthenaTheme::status_emerald())
                .child(format!("Next Task Route: {}", r.rationale))
        }));

    let mut env_list = div()
        .id("envs-scroll-list")
        .flex_1()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(8.0));

    for env in &ws.environments {
        let color = if env.health.online {
            AthenaTheme::status_emerald()
        } else {
            AthenaTheme::status_rose()
        };
        env_list = env_list.child(
            glass_card()
                .p(px(11.0))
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
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(AthenaTheme::text_primary())
                                        .child(env.name.clone()),
                                )
                                .child(status_badge(
                                    env.kind.label(),
                                    AthenaTheme::accent_indigo(),
                                ))
                                .child(status_badge(
                                    if env.health.online { "Online" } else { "Offline" },
                                    color,
                                )),
                        )
                        .child(
                            div()
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(AthenaTheme::text_muted())
                                .child(format!(
                                    "{}@{}:{} · {}ms · {} agents",
                                    env.user,
                                    env.host,
                                    env.port,
                                    env.health.latency_ms,
                                    env.health.active_agents
                                )),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(14.0))
                        .child(
                            div().flex_1().child(glass_meter_bar(
                                "CPU",
                                env.health.cpu_pct,
                                format!("{:.0}%", env.health.cpu_pct),
                                AthenaTheme::accent_cyan(),
                            )),
                        )
                        .child(
                            div().flex_1().child(glass_meter_bar(
                                "Memory",
                                env.health.mem_pct,
                                format!("{:.0}%", env.health.mem_pct),
                                AthenaTheme::accent_indigo(),
                            )),
                        ),
                ),
        );
    }

    let quick_ssh = glass_card()
        .p(px(10.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(
            div()
                .text_xs()
                .text_color(AthenaTheme::text_secondary())
                .child("Easy SSH:"),
        )
        .child(
            div()
                .flex_1()
                .px(px(6.0))
                .rounded(px(8.0))
                .bg(AthenaTheme::shell_bg())
                .border_1()
                .border_color(AthenaTheme::border_hairline())
                .child(
                    Input::new(&ws.ssh_alias_input)
                        .appearance(false)
                        .bordered(false),
                ),
        )
        .child(
            div()
                .flex_1()
                .px(px(6.0))
                .rounded(px(8.0))
                .bg(AthenaTheme::shell_bg())
                .border_1()
                .border_color(AthenaTheme::border_hairline())
                .child(
                    Input::new(&ws.ssh_host_input)
                        .appearance(false)
                        .bordered(false),
                ),
        )
        .child(
            div()
                .w(px(110.0))
                .px(px(6.0))
                .rounded(px(8.0))
                .bg(AthenaTheme::shell_bg())
                .border_1()
                .border_color(AthenaTheme::border_hairline())
                .child(
                    Input::new(&ws.ssh_user_input)
                        .appearance(false)
                        .bordered(false),
                ),
        )
        .child(
            glass_pill_btn(
                "add-ssh-btn",
                "+ Link Host",
                true,
                Some(AthenaTheme::accent_cyan()),
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.add_ssh_host(window, cx);
            })),
        );

    div()
        .flex_1()
        .h_full()
        .p(px(12.0))
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(header)
        .child(env_list)
        .child(quick_ssh)
        .into_any_element()
}
