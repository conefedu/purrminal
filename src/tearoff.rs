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

impl Rect {
    pub fn area(&self) -> f32 {
        self.w.max(0.) * self.h.max(0.)
    }

    fn overlap(&self, o: &Rect) -> f32 {
        let w = (self.x + self.w).min(o.x + o.w) - self.x.max(o.x);
        let h = (self.y + self.h).min(o.y + o.h) - self.y.max(o.y);
        w.max(0.) * h.max(0.)
    }

    fn center_distance2(&self, o: &Rect) -> f32 {
        let (ax, ay) = (self.x + self.w / 2., self.y + self.h / 2.);
        let (bx, by) = (o.x + o.w / 2., o.y + o.h / 2.);
        (ax - bx).powi(2) + (ay - by).powi(2)
    }
}

/// Smallest window we will restore or place.
pub const MIN_W: f32 = 360.;
pub const MIN_H: f32 = 220.;

/// Put `win` fully on one display. It goes to the display it overlaps most
/// (or the nearest one if it overlaps none, e.g. a monitor that was unplugged),
/// shrinks to fit that display, then slides inside it. With no display
/// information the window is returned unchanged.
pub fn fit_on_screen(win: Rect, displays: &[Rect]) -> Rect {
    let Some(d) = displays
        .iter()
        .filter(|d| d.area() > 0.)
        .max_by(|a, b| {
            let (oa, ob) = (win.overlap(a), win.overlap(b));
            oa.partial_cmp(&ob)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.center_distance2(&win).partial_cmp(&a.center_distance2(&win)).unwrap_or(std::cmp::Ordering::Equal))
        })
    else {
        return win;
    };
    let w = win.w.clamp(MIN_W.min(d.w), d.w);
    let h = win.h.clamp(MIN_H.min(d.h), d.h);
    Rect { x: win.x.clamp(d.x, d.x + d.w - w), y: win.y.clamp(d.y, d.y + d.h - h), w, h }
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

    const SCREEN: Rect = Rect { x: 0., y: 0., w: 1920., h: 1080. };
    const SECOND: Rect = Rect { x: 1920., y: 0., w: 1280., h: 1024. };

    #[test]
    fn a_window_that_fits_is_left_alone() {
        let w = Rect { x: 100., y: 80., w: 900., h: 600. };
        assert_eq!(fit_on_screen(w, &[SCREEN]), w);
    }

    #[test]
    fn a_window_hanging_off_an_edge_slides_back_in() {
        let w = Rect { x: 1700., y: 900., w: 900., h: 600. };
        let f = fit_on_screen(w, &[SCREEN]);
        assert_eq!((f.x, f.y, f.w, f.h), (1020., 480., 900., 600.));
        let f = fit_on_screen(Rect { x: -300., y: -50., ..w }, &[SCREEN]);
        assert_eq!((f.x, f.y), (0., 0.));
    }

    #[test]
    fn an_oversized_window_shrinks_to_the_display() {
        let f = fit_on_screen(Rect { x: 0., y: 0., w: 4000., h: 3000. }, &[SCREEN]);
        assert_eq!((f.w, f.h), (1920., 1080.));
    }

    #[test]
    fn the_display_with_most_overlap_wins() {
        let w = Rect { x: 1800., y: 100., w: 800., h: 500. }; // mostly on SECOND
        let f = fit_on_screen(w, &[SCREEN, SECOND]);
        assert!(f.x >= 1920. && f.x + f.w <= 3200., "{f:?}");
    }

    #[test]
    fn a_window_from_an_unplugged_monitor_lands_on_the_nearest_display() {
        let w = Rect { x: 5000., y: 200., w: 800., h: 500. };
        let f = fit_on_screen(w, &[SCREEN, SECOND]);
        assert_eq!((f.x, f.y), (2400., 200.));
    }

    #[test]
    fn tiny_saved_sizes_grow_to_the_minimum_and_no_displays_is_a_no_op() {
        let f = fit_on_screen(Rect { x: 10., y: 10., w: 50., h: 50. }, &[SCREEN]);
        assert_eq!((f.w, f.h), (MIN_W, MIN_H));
        let w = Rect { x: -9., y: 9., w: 50., h: 50. };
        assert_eq!(fit_on_screen(w, &[]), w);
    }
}
