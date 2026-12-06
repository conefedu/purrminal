//! Where a dragged tab lands when the pointer is released: back in its own
//! strip, on another Purrminal window, or torn off into a new window.
//! Pure geometry in screen coordinates, so it is tested without a display.

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Landing<W> {
    /// Released near the source strip: ordinary reorder (or nothing).
    Stay,
    /// Released over another window: move the tab there.
    Window(W),
    /// Released away from every window strip: new window at this screen point.
    NewWindow { x: f32, y: f32 },
}

/// How far below the tab strip the pointer must travel before a release tears
/// the tab off. Keeps a sloppy reorder from spawning windows.
pub const TEAR_DISTANCE: f32 = 56.;

/// `strip` is the source window's tab strip in screen space; `others` are the
/// other windows (topmost first). A tab is never torn off its only window
/// with nothing else in it: `alone` makes the source keep it.
pub fn landing<W: Copy>(x: f32, y: f32, source: Rect, strip: Rect, others: &[(W, Rect)], alone: bool) -> Landing<W> {
    if let Some((w, _)) = others.iter().find(|(_, r)| r.contains(x, y)) {
        return Landing::Window(*w);
    }
    let near_strip = x >= strip.x - TEAR_DISTANCE && x < strip.x + strip.w + TEAR_DISTANCE
        && y >= strip.y - TEAR_DISTANCE && y < strip.y + strip.h + TEAR_DISTANCE;
    if near_strip || (alone && source.contains(x, y)) {
        return Landing::Stay;
    }
    Landing::NewWindow { x, y }
}

/// Top-left for a torn-off window so the tab sits under the pointer.
pub fn new_window_origin(x: f32, y: f32, grab_dx: f32) -> (f32, f32) {
    ((x - grab_dx - 12.).max(0.), (y - 16.).max(0.))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: Rect = Rect { x: 100., y: 100., w: 800., h: 600. };
    const STRIP: Rect = Rect { x: 100., y: 100., w: 800., h: 32. };

    #[test]
    fn release_on_or_near_the_strip_stays() {
        assert_eq!(landing::<u8>(300., 110., SRC, STRIP, &[], false), Landing::Stay);
        assert_eq!(landing::<u8>(300., 100. + 32. + TEAR_DISTANCE - 1., SRC, STRIP, &[], false), Landing::Stay);
        assert_eq!(landing::<u8>(60., 80., SRC, STRIP, &[], false), Landing::Stay);
    }

    #[test]
    fn release_far_from_strip_tears_off_even_inside_the_window() {
        assert_eq!(landing::<u8>(400., 400., SRC, STRIP, &[], false), Landing::NewWindow { x: 400., y: 400. });
        assert_eq!(landing::<u8>(1400., 900., SRC, STRIP, &[], false), Landing::NewWindow { x: 1400., y: 900. });
    }

    #[test]
    fn another_window_under_the_pointer_wins() {
        let other = Rect { x: 1000., y: 100., w: 500., h: 400. };
        let behind = Rect { x: 900., y: 50., w: 900., h: 900. };
        assert_eq!(landing(1100., 300., SRC, STRIP, &[(7u8, other), (9u8, behind)], false), Landing::Window(7));
        assert_eq!(landing(1600., 800., SRC, STRIP, &[(7u8, other), (9u8, behind)], false), Landing::Window(9));
    }

    #[test]
    fn the_last_tab_of_a_window_stays_inside_its_own_window() {
        assert_eq!(landing::<u8>(400., 400., SRC, STRIP, &[], true), Landing::Stay);
        // ...but can still leave for another window or empty desktop.
        assert_eq!(landing::<u8>(1400., 900., SRC, STRIP, &[], true), Landing::NewWindow { x: 1400., y: 900. });
    }

    #[test]
    fn new_window_origin_keeps_the_tab_under_the_pointer_and_on_screen() {
        assert_eq!(new_window_origin(500., 400., 40.), (448., 384.));
        assert_eq!(new_window_origin(10., 5., 40.), (0., 0.));
    }
}
