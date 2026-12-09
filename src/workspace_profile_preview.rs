//! Read-only review of a saved profile. The existing chooser opens sessions;
//! this view cannot launch, probe, look up credentials, or change placement.
use super::*;
use crate::profile_preview_model::{
    ConnectionPlan, EntryTransport, Placement, PlacementView, PlanDetails, PreviewError,
    PreviewOrigin, ResolvedSplit, SerialDevice, project,
};

pub(super) struct PickerPreview {
    generation: u64,
    origin: PreviewOrigin,
    plan: Result<ConnectionPlan, PreviewError>,
    saw_enter: bool,
    visible_row_viewport: Option<Size<Pixels>>,
}

// The explicit review can afford route traversal on demand. Keep passive
// selection from repeatedly resolving long chains in large configurations.
const PASSIVE_PROFILE_LIMIT: usize = 256;
const PASSIVE_GROUP_LIMIT: usize = 512;

pub(super) struct PickerInlinePlan {
    config_generation: u64,
    row: usize,
    data: Result<InlineSummary, PreviewError>,
}

// The passive panel has no endpoint, raw option, path, user name, profile ID,
// or credential field. The original explicit F2 review retains its full plan.
#[derive(Debug, Eq, PartialEq)]
enum InlineSummary {
    Local(bool),
    Serial(u32),
    Telnet,
    Ssh {
        entry: &'static str,
        jumps: usize,
        verify_host_keys: bool,
        agent_forwarding: bool,
        forwards: usize,
        ignored_proxies: usize,
    },
}

impl From<&PlanDetails> for InlineSummary {
    fn from(details: &PlanDetails) -> Self {
        match details {
            PlanDetails::Local { configured_program } => Self::Local(*configured_program),
            PlanDetails::Serial { baudrate, .. } => Self::Serial(*baudrate),
            PlanDetails::Telnet { .. } => Self::Telnet,
            PlanDetails::Ssh {
                hops, entry, verify_host_keys, agent_forwarding_configured,
                target_port_forward_count, ignored_proxy_count,
            } => Self::Ssh {
                entry: match entry {
                    EntryTransport::Direct => "Direct",
                    EntryTransport::Socks5 { .. } => "SOCKS5",
                    EntryTransport::HttpConnect { .. } => "HTTP CONNECT",
                    EntryTransport::ProxyCommandHidden => "Proxy command (hidden) · runs only on connection",
                },
                jumps: hops.len().saturating_sub(1),
                verify_host_keys: *verify_host_keys,
                agent_forwarding: *agent_forwarding_configured,
                forwards: *target_port_forward_count,
                ignored_proxies: *ignored_proxy_count,
            },
        }
    }
}

impl Workspace {
    fn saved_picker_placement(&self) -> Result<Placement, PreviewError> {
        match self.picker_destination {
            PickerDestination::NewTab => Ok(Placement::NewTab),
            PickerDestination::SplitRight => {
                let tab = self.tabs.active().ok_or(PreviewError::TargetPaneClosed)?;
                let pane_id = self.picker_target().ok_or(PreviewError::TargetPaneClosed)?;
                Ok(Placement::SplitRight { tab_id: tab.id, pane_id })
            }
        }
    }

    fn passive_picker_has_budget(&self) -> bool {
        self.config.profiles.len() <= PASSIVE_PROFILE_LIMIT && self.config.groups.len() <= PASSIVE_GROUP_LIMIT
    }

    pub(super) fn sync_inline_picker_plan(&mut self, wide: bool) {
        if !wide || !self.passive_picker_has_budget() || self.picker_preview.is_some()
            || self.picker_config_generation != self.config_generation
        {
            return;
        }
        let Some(picker) = self.profile_picker.as_ref() else { return };
        let Some(row) = picker.selected_row() else {
            self.picker_inline_plan = None;
            return;
        };
        if self.picker_inline_plan.as_ref().is_some_and(|entry|
            entry.row == row && entry.config_generation == self.config_generation)
        {
            return;
        }
        self.picker_inline_plan = Some(PickerInlinePlan {
            config_generation: self.config_generation,
            row,
            data: picker.profile(row).ok_or(PreviewError::DuplicateProfile)
                .and_then(|profile| project(&self.config, profile))
                .map(|plan| InlineSummary::from(&plan.details)),
        });
    }

    pub(super) fn render_inline_picker_plan(&self, picker: &ProfilePicker) -> Div {
        let content = if self.picker_config_generation != self.config_generation {
            warning(self.tr("Profiles changed. Close and reopen the list."))
        } else if let Some(row) = picker.selected_row() {
            let placement = self.saved_picker_placement().and_then(|placement|
                self.preview_placement(&PreviewOrigin::new(
                    self.config_generation, self.picker_generation, row, placement,
                ))
            );
            match placement {
                Err(error) => warning(self.tr(error.message())),
                Ok(_) if !self.passive_picker_has_budget() => div()
                    .text_color(rgb(vector::DIM()))
                    .child(self.tr("Large configuration. Use F2 to review this profile.")),
                Ok(placement) => match self.picker_inline_plan.as_ref()
                    .filter(|entry| entry.row == row && entry.config_generation == self.config_generation)
                    .map(|entry| &entry.data)
                {
                    Some(Ok(summary)) => render_inline_summary(summary, placement, self.locale()),
                    Some(Err(error)) => warning(self.tr(error.message())),
                    None => div(),
                },
            }
        } else {
            div().text_color(rgb(vector::DIM())).child(self.tr("No matching profiles"))
        };
        div().flex_1().min_w_0().min_h_0().max_h(px(420.)).flex().flex_col()
            .gap_2().rounded_md().border_1().border_color(rgb(vector::LINE())).p_3()
            .child(div().flex_shrink_0().text_lg().child(self.tr("Connection plan")))
            .child(div().flex_shrink_0().text_xs().text_color(rgb(vector::ACCENT()))
                .child(self.tr("Offline preview · Viewing does not connect")))
            .child(div().id(("picker-inline-plan", picker.selected_row().unwrap_or(usize::MAX)))
                .w_full().flex_1().min_h_0().overflow_y_scroll().child(content))
    }

    pub(super) fn preview_picker_row(
        &mut self,
        generation: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.picker_preview.is_some() || generation != self.picker_generation
            || self.picker_config_generation != self.config_generation
        {
            return;
        }
        let Some(picker) = self.profile_picker.as_ref().filter(|p| !p.composition.active()) else { return };
        let Some(row) = picker.selected_row() else { return };
        let Some(profile) = picker.profile(row) else { return };
        let Ok(placement) = self.saved_picker_placement() else { return };
        let viewport = window.viewport_size();
        let visible_row_viewport = (self.picker_viewport == Some(viewport)
            && self.picker_row_visible(picker.selected_position())).then_some(viewport);
        // Distinguish two openings of the same row so an old Back click
        // cannot dismiss a freshly opened review.
        self.picker_generation = self.picker_generation.wrapping_add(1);
        self.picker_preview = Some(PickerPreview {
            generation: self.picker_generation,
            origin: PreviewOrigin::new(self.config_generation, self.picker_generation, row, placement),
            plan: project(&self.config, profile),
            saw_enter: false,
            visible_row_viewport,
        });
        self.preview_scroll = ScrollHandle::new();
        self.matcher.reset();
        self.focus_active(window, cx);
    }

    fn back_to_profiles(&mut self, from_escape: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(review) = self.picker_preview.take() else { return };
        self.picker_back_escape_guard |= from_escape;
        self.picker_back_enter_guard |= review.saw_enter;
        if review.generation == self.picker_generation
            && self.picker_config_generation == self.config_generation
            && review.visible_row_viewport.is_some_and(|before| before != window.viewport_size())
        {
            // The list wasn't laid out during preview. Let the existing
            // one-shot reveal use its new clip after it is visible again.
            self.picker_rearm_scroll_generation = Some(self.picker_generation);
        }
        self.matcher.reset();
        self.focus_active(window, cx);
    }

    pub(super) fn on_preview_key(
        &mut self, ev: &KeyDownEvent, key: &str, window: &mut Window, cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let m = ev.keystroke.modifiers;
        if key == "enter" && let Some(review) = &mut self.picker_preview {
            review.saw_enter = true;
        }
        // Same-key repeats are inert in this review. Stock X11 may report
        // fake releases, so a returning picker cannot trust key-up alone.
        if m.alt || m.control || m.platform || m.shift { return; }
        if key == "escape" && !ev.is_held {
            self.overlay_transition_keys.insert(key.to_owned());
            self.back_to_profiles(true, window, cx);
            return;
        }
        let mut offset = self.preview_scroll.offset();
        let lowest = px(0.) - self.preview_scroll.max_offset().height;
        let page = (self.preview_scroll.bounds().size.height - px(24.)).max(px(24.));
        offset.y = match key {
            "pageup" => (offset.y + page).clamp(lowest, px(0.)),
            "pagedown" => (offset.y - page).clamp(lowest, px(0.)),
            "home" => px(0.),
            "end" => lowest,
            _ => return,
        };
        self.preview_scroll.set_offset(offset);
        cx.notify();
    }

    fn preview_placement(&self, origin: &PreviewOrigin) -> Result<PlacementView, PreviewError> {
        let split = match origin.placement() {
            Placement::NewTab => None,
            Placement::SplitRight { tab_id, pane_id } => self.tabs.active().and_then(|tab| {
                if tab.id != tab_id || !self.has_active_pane(pane_id) {
                    return None;
                }
                let index = tab.panes.leaves().into_iter().position(|id| id == pane_id)?;
                Some(ResolvedSplit {
                    tab_id,
                    pane_id,
                    tab_number: self.tabs.active_index()? + 1,
                    pane_number: index + 1,
                    tab_label: tab.name.as_deref(),
                    would_restore_zoom: tab.maximized,
                })
            }),
        };
        origin.revalidate(
            self.config_generation,
            self.picker_generation,
            self.profile_picker.as_ref().and_then(ProfilePicker::selected_row),
            split,
        )
    }

    pub(super) fn render_profile_preview(
        &self, preview: &PickerPreview, available: Size<Pixels>, cx: &mut Context<Self>,
    ) -> Div {
        let generation = preview.generation;
        // On a very short window the fixed chrome can leave the plan with
        // no scroll aperture, particularly underneath a wrapping warning.
        let compact = available.height < px(340.);
        let content = match self.preview_placement(&preview.origin) {
            Ok(placement) => match &preview.plan {
                Ok(plan) => render_plan(plan, placement, self.locale()),
                Err(error) => warning(self.tr(error.message())),
            },
            Err(error) => warning(self.tr(error.message())),
        };
        div().track_focus(&self.preview_focus).size_full().p_4().flex().justify_center().items_start()
            .when(compact, |d| d.p_2())
            .child(div().w_full().max_w(px(620.)).max_h_full().overflow_hidden().flex().flex_col()
                .rounded_lg().border_1().border_color(rgb(vector::LINE())).bg(rgb(vector::BAR()))
                .child(div().flex().flex_wrap().items_center().gap_2().px_4().py_3().flex_shrink_0()
                    .when(compact, |d| d.flex_nowrap().px_2().py_1())
                    .border_b_1().border_color(rgb(vector::LINE()))
                    .child(div().flex_1().min_w_0().text_xl()
                        .when(compact, |d| d.text_sm().truncate()).child(self.tr("Connection plan")))
                    .child(div().id("profile-preview-back").px_3().py_1().rounded_md().cursor_pointer()
                        .when(compact, |d| d.flex_shrink_0().px_2().text_xs())
                        .bg(rgb(vector::ACTIVE())).hover(|d| d.bg(rgb(vector::TAG_ACTIVE())))
                        .child(self.tr(if compact { "Esc Back" } else { "Back to profiles" }))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            if this.picker_preview.as_ref().is_some_and(|review| review.generation == generation) {
                                this.back_to_profiles(false, window, cx);
                            }
                        }))))
                .child(div().flex_shrink_0().px_4().py_2().text_sm().text_color(rgb(vector::ACCENT()))
                    .when(compact, |d| d.px_2().py_1().text_xs())
                    .child(self.tr(if compact {
                        "Offline preview · No connection"
                    } else {
                        "Offline preview · Viewing does not connect"
                    })))
                .child(div().id("profile-preview-details").w_full().flex_1().min_h_0().overflow_y_scroll()
                    .track_scroll(&self.preview_scroll).px_4().pb_3()
                    .when(compact, |d| d.px_2().pb_2()).child(content))
                .when(!compact, |d| d.child(div().flex_shrink_0().px_4().py_2().border_t_1().border_color(rgb(vector::LINE()))
                    .text_xs().text_color(rgb(vector::DIM())).child(self.tr("Esc Back     PgUp / PgDn Scroll")))))
    }
}

fn warning(message: impl Into<SharedString>) -> Div {
    div().px_3().py_2().rounded_md().bg(rgb(crate::design::components::Tone::Warning.wash(crate::design::tk().c.chrome))).text_color(rgb(crate::design::tk().c.warning))
        .child(message.into())
}

fn section(title: &'static str, rows: impl IntoIterator<Item = String>) -> Div {
    div().w_full().flex().flex_col().gap_1().px_3().py_2().rounded_md().bg(rgb(vector::SHELL()))
        .child(div().text_xs().text_color(rgb(vector::DIM())).child(title))
        .children(rows.into_iter().map(|row| div().w_full().min_w_0().whitespace_normal()
            .text_color(rgb(vector::TEXT())).child(row)))
}

fn render_inline_summary(summary: &InlineSummary, placement: PlacementView, locale: Locale) -> Div {
    use InlineSummary::*;
    let (kind, route, safety) = match summary {
        Local(configured) => (
            locale.text("Local"),
            vec![locale.text(if *configured { "Configured local program" } else { "System login shell" }).into()],
            vec![],
        ),
        Serial(rate) => (
            locale.text("Serial"),
            vec![locale.picker_baud(*rate), locale.text("Local serial port · device not checked").into()],
            vec![],
        ),
        Telnet => (
            "Telnet",
            vec![locale.text("Direct").into()],
            vec![locale.text("Not encrypted").into()],
        ),
        Ssh { entry, jumps, verify_host_keys, agent_forwarding, forwards, ignored_proxies } => {
            let mut route = vec![locale.text(entry).into()];
            if *jumps > 0 { route.push(locale.picker_jump_count(*jumps)); }
            if *ignored_proxies > 0 { route.push(locale.text("Later SSH hops ignore saved proxy settings").into()); }
            let mut safety = vec![locale.text(if *verify_host_keys {
                "Host-key verification required at connection"
            } else {
                "Host-key verification disabled in saved settings"
            }).into(), locale.text("Reachability and host trust were not tested").into()];
            if *agent_forwarding { safety.push(locale.text("Agent forwarding configured").into()); }
            if *forwards > 0 { safety.push(locale.picker_forward_count(*forwards)); }
            ("SSH", route, safety)
        }
    };

    let opens_in = match placement {
        PlacementView::NewTab => vec![locale.text("New tab").into()],
        PlacementView::SplitRight { tab_number, pane_number, would_restore_zoom, .. } => {
            let mut rows = vec![locale.picker_split_location(tab_number, pane_number)];
            if would_restore_zoom {
                rows.push(locale.text("Opening later would restore the full split view").into());
            }
            rows
        }
    };

    div().w(px(412.)).max_w_full().flex().flex_col().gap_2().min_w_0()
        .child(div().w_full().flex().gap_2()
            .child(div().flex_1().min_w_0().child(section(locale.text("Target"), [kind.into()])))
            .child(div().flex_1().min_w_0().child(section(locale.text("Opens in"), opens_in))))
        .child(section(locale.text("Route"), route))
        .when(!safety.is_empty(), |d| d.child(section(locale.text("Safety"), safety)))
}

fn render_plan(plan: &ConnectionPlan, placement: PlacementView, locale: crate::i18n::Locale) -> Div {
    let mut target = Vec::new();
    let mut route = Vec::new();
    let mut safety = Vec::new();
    match &plan.details {
        PlanDetails::Local { configured_program } => {
            target.push(if *configured_program { locale.text("Configured local program") } else { locale.text("System login shell") }.into());
            route.push(locale.text("Local process").into());
        }
        PlanDetails::Serial { device, baudrate } => {
            let device = match device {
                SerialDevice::StandardName(name) => name,
                SerialDevice::PathHidden => locale.text("Configured device (path hidden)"),
            };
            target.push(format!("{device} · {}", locale.picker_baud(*baudrate)));
            route.push(locale.text("Local serial port · device not checked").into());
        }
        PlanDetails::Telnet { endpoint, input_mode, output_mode } => {
            target.push(endpoint.clone());
            route.push(locale.text("Direct").into());
            match input_mode {
                purrminal_config::TelnetInputMode::Readline => route.push(locale.text("Edit locally · Enter sends the line").into()),
                purrminal_config::TelnetInputMode::ReadlineHex => route.push(locale.text("Hex pairs · Enter sends bytes, no added newline").into()),
                _ => {}
            }
            if *output_mode == purrminal_config::TelnetOutputMode::Hex {
                route.push(locale.text("Show received data as hex").into());
            }
            safety.push(locale.text("Not encrypted").into());
        }
        PlanDetails::Ssh {
            hops, entry, verify_host_keys, agent_forwarding_configured,
            target_port_forward_count, ignored_proxy_count,
        } => {
            if let Some(hop) = hops.last() {
                target.push(hop.endpoint.clone());
            }
            let entry_line: String = match entry {
                EntryTransport::Direct => locale.text("Direct").into(),
                EntryTransport::Socks5 { endpoint } => format!("SOCKS5 · {endpoint}"),
                EntryTransport::HttpConnect { endpoint } => format!("HTTP CONNECT · {endpoint}"),
                EntryTransport::ProxyCommandHidden => locale.text("Proxy command (hidden) · runs only on connection").into(),
            };
            if hops.len() == 1 {
                route.push(entry_line);
            } else {
                route.push(locale.picker_entry(&entry_line));
                for (i, hop) in hops.iter().enumerate() {
                    let role = if i + 1 == hops.len() { locale.text("Target") } else { locale.text("Jump") };
                    route.push(format!("{:02} {role} · {} · {}", i + 1, hop.name, hop.endpoint));
                }
                if *ignored_proxy_count > 0 {
                    route.push(locale.picker_ignored_proxy_count(*ignored_proxy_count));
                }
            }
            safety.push(if *verify_host_keys {
                locale.text("Host-key verification required at connection")
            } else {
                locale.text("Host-key verification disabled in saved settings")
            }.into());
            safety.push(locale.text("Reachability and host trust were not tested").into());
            if *agent_forwarding_configured {
                safety.push(locale.text("Agent forwarding configured").into());
            }
            if *target_port_forward_count > 0 {
                safety.push(locale.picker_forward_count(*target_port_forward_count));
            }
        }
    }
    let opens_in = match placement {
        PlacementView::NewTab => vec![locale.text("New tab").into()],
        PlacementView::SplitRight { tab_number, pane_number, tab_label, would_restore_zoom } => {
            let mut rows = vec![locale.picker_split_location(tab_number, pane_number)];
            if let Some(label) = tab_label {
                rows.push(label);
            }
            if would_restore_zoom {
                rows.push(locale.text("Opening later would restore the full split view").into());
            }
            rows
        }
    };
    let identity = plan.group.as_ref().map_or_else(
        || plan.profile_id.clone(), |group| format!("{} · {group}", plan.profile_id),
    );
    div().w_full().flex().flex_col().gap_2().min_w_0()
        .child(div().flex().items_center().gap_2()
            .child(div().text_lg().truncate().min_w_0().flex_1().child(plan.name.clone()))
            .child(div().flex_shrink_0().px_2().py_1().rounded_md().text_xs()
                .bg(rgb(vector::TAG_ACTIVE())).text_color(rgb(vector::ACCENT())).child(locale.text(plan.details.type_label()))))
        .child(div().text_xs().truncate().text_color(rgb(vector::DIM())).child(identity))
        .child(section(locale.text("Target"), target))
        .child(section(locale.text("Route"), route))
        .child(section(locale.text("Opens in"), opens_in))
        .when(!safety.is_empty(), |d| d.child(section(locale.text("Safety"), safety)))
}

#[cfg(test)]
mod inline_tests {
    use super::{EntryTransport, InlineSummary, PlanDetails, SerialDevice};

    #[test]
    fn browse_summary_does_not_keep_endpoint_or_serial_path_fields() {
        let details = PlanDetails::Ssh {
            hops: vec![
                crate::profile_preview_model::SshHop {
                    name: "SYNTHETIC-JUMP-NAME".into(), endpoint: "jump.example.test:22".into(),
                },
                crate::profile_preview_model::SshHop {
                    name: "SYNTHETIC-TARGET-NAME".into(), endpoint: "target.example.test:22".into(),
                },
            ],
            entry: EntryTransport::Socks5 { endpoint: "proxy.example.test:1080".into() },
            verify_host_keys: true,
            agent_forwarding_configured: false,
            target_port_forward_count: 3,
            ignored_proxy_count: 1,
        };
        let summary = InlineSummary::from(&details);
        assert_eq!(summary, InlineSummary::Ssh {
            entry: "SOCKS5", jumps: 1, verify_host_keys: true,
            agent_forwarding: false, forwards: 3, ignored_proxies: 1,
        });
        assert!(!format!("{summary:?}").contains("example.test"));
        assert_eq!(InlineSummary::from(&PlanDetails::Serial {
            device: SerialDevice::StandardName("ttyS1".into()), baudrate: 9600,
        }), InlineSummary::Serial(9600));
    }
}
