//! Schedule one reveal from the actual side tab-strip layout, not from window size.

use std::{cell::Cell, rc::Rc};

use super::*;

#[derive(Clone, Copy, PartialEq)]
struct SideTabMeasurement {
    side: TabsLocation,
    active: Option<(u64, usize)>,
    count: usize,
    height: Pixels,
    window_height: Pixels,
}

#[derive(Clone, Copy, Default)]
struct SideTabRevealState {
    measurement: Option<SideTabMeasurement>,
    epoch: u64,
}

#[derive(Clone, Default)]
pub(super) struct SideTabReveal(Rc<Cell<SideTabRevealState>>);

impl SideTabReveal {
    pub(super) fn clear(&self) {
        self.record(None);
    }

    fn record(&self, measurement: Option<SideTabMeasurement>) -> Option<u64> {
        let state = self.0.get();
        if state.measurement == measurement {
            return None;
        }
        let epoch = state.epoch.wrapping_add(1);
        self.0.set(SideTabRevealState { measurement, epoch });
        Some(epoch)
    }
}

impl Workspace {
    /// Install on the un-ID'd Div, then ID it and track side_tab_scroll.
    pub(super) fn watch_side_tab_reveal(
        &self,
        strip: Div,
        side: TabsLocation,
        cx: &mut Context<Self>,
    ) -> Div {
        let active = self.side_tab_target();
        let count = self.tabs.len();
        let scroll = self.side_tab_scroll.clone();
        let reveal = self.side_tab_reveal.clone();
        let workspace = cx.weak_entity();
        strip.on_children_prepainted(move |_, window, _| {
            // GPUI has already clamped and published this frame's tracked bounds.
            let bounds = scroll.bounds();
            let measurement = SideTabMeasurement {
                side,
                active,
                count,
                height: bounds.size.height.round(),
                window_height: window.viewport_size().height,
            };
            let Some(epoch) = reveal.record(Some(measurement)) else {
                return;
            };
            let Some((_, index)) = active else {
                return;
            };
            let Some(row) = scroll.bounds_for_item(index) else {
                return;
            };
            let initial_y = scroll.offset().y;
            if scroll.max_offset().height <= px(0.)
                || row.size.height <= px(0.)
                || row.size.height > bounds.size.height
                || (row.top() + initial_y >= bounds.top() - px(0.01)
                    && row.bottom() + initial_y <= bounds.bottom() + px(0.01))
            {
                return;
            }

            let workspace = workspace.clone();
            window.on_next_frame(move |window, cx| {
                if window.viewport_size().height != measurement.window_height {
                    // The next prepaint must measure the resized rail before revealing.
                    return;
                }
                let _ = workspace.update(cx, |this, cx| {
                    // The frame callback runs before drawing. Check the live workspace,
                    // not just the last layout. A wheel event after measurement wins.
                    if this.side_tab_reveal.0.get().epoch == epoch
                        && this.effective_tab_location() == side
                        && this.side_tab_target() == active
                        && this.tabs.len() == count
                        && this.side_tab_scroll.offset().y == initial_y
                    {
                        this.side_tab_scroll.scroll_to_item(index);
                        cx.notify();
                    }
                });
            });
            window.request_animation_frame();
        })
    }

    fn side_tab_target(&self) -> Option<(u64, usize)> {
        let index = self.tabs.active_index()?;
        self.tabs.get(index).map(|tab| (tab.id, index))
    }
}

#[cfg(test)]
mod tests {
    use super::{SideTabMeasurement, SideTabReveal};
    use gpui::px;
    use purrminal_config::TabsLocation;

    #[test]
    fn reveal_epoch_tracks_measured_height_side_and_stable_target() {
        let reveal = SideTabReveal::default();
        let mut layout = SideTabMeasurement {
            side: TabsLocation::Left,
            active: Some((12, 3)),
            count: 16,
            height: px(400.),
            window_height: px(459.),
        };
        assert_eq!(reveal.record(Some(layout)), Some(1));
        assert_eq!(reveal.record(Some(layout)), None);
        layout.height = px(360.);
        assert_eq!(reveal.record(Some(layout)), Some(2));
        layout.active = Some((12, 4));
        assert_eq!(reveal.record(Some(layout)), Some(3));
        layout.active = Some((55, 4));
        assert_eq!(reveal.record(Some(layout)), Some(4));
        layout.side = TabsLocation::Right;
        assert_eq!(reveal.record(Some(layout)), Some(5));

        layout.window_height = px(500.);
        assert_eq!(reveal.record(Some(layout)), Some(6));
        reveal.clear();
        reveal.clear();
        assert_eq!(reveal.record(Some(layout)), Some(8));
    }
}
