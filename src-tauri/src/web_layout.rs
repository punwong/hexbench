//! Both window rectangles and monitor edges are in physical desktop pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn from_edges((left, top, right, bottom): (i32, i32, i32, i32)) -> Self {
        Self {
            x: left,
            y: top,
            w: right - left,
            h: bottom - top,
        }
    }

    pub fn center(self) -> (i32, i32) {
        (self.x + self.w / 2, self.y + self.h / 2)
    }

    fn right(self) -> i32 {
        self.x + self.w
    }
    fn bottom(self) -> i32 {
        self.y + self.h
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Dock {
    Left,
    Right,
    Follow,
    Remembered,
}

/// Reserve only the space needed. Keep the panel where it is if the pair
/// already fits. Prefer narrowing the web window to covering the file list.
pub(super) fn arrange(
    area: Rect,
    panel: Option<Rect>,
    mut web: Rect,
    dock: Dock,
    gap: i32,
) -> (Option<Rect>, Rect) {
    web.w = web.w.clamp(1, area.w);
    web.h = web.h.clamp(1, area.h);
    web.y = match (dock, panel) {
        (Dock::Follow, Some(p)) => p.y,
        (Dock::Remembered, _) => web.y,
        _ => area.y + (area.h - web.h) / 2,
    }
    .clamp(area.y, area.bottom() - web.h);
    web.x = match dock {
        Dock::Left => area.x,
        Dock::Remembered => web.x.clamp(area.x, area.right() - web.w),
        _ => area.right() - web.w,
    };
    let Some(mut p) = panel else {
        return (None, web);
    };
    if dock == Dock::Remembered
        && (p.bottom() <= web.y
            || web.bottom() <= p.y
            || p.right() + gap <= web.x
            || web.right() + gap <= p.x)
    {
        return (Some(p), web);
    }

    let room = area.w - p.w - gap;
    if room < 1 {
        // No horizontal split possible on a display below the panel minimum.
        return (Some(p), web);
    }
    web.w = web.w.min(room);
    let left = dock == Dock::Left || (dock == Dock::Remembered && web.center().0 < area.center().0);
    if left {
        web.x = web.x.min(area.right() - p.w - gap - web.w);
        p.x = p.x.max(web.right() + gap);
    } else {
        web.x = web.x.clamp(area.x + p.w + gap, area.right() - web.w);
        p.x = p.x.min(web.x - gap - p.w);
        if dock == Dock::Follow {
            web.x = p.right() + gap;
        }
    }
    (Some(p), web)
}

#[cfg(test)]
mod tests {
    use super::*;
    const SCREEN: Rect = Rect {
        x: 0,
        y: 0,
        w: 1920,
        h: 1032,
    };
    const PANEL: Rect = Rect {
        x: 384,
        y: 231,
        w: 1152,
        h: 619,
    };
    const WEB: Rect = Rect {
        x: 1459,
        y: 0,
        w: 477,
        h: 886,
    };

    #[test]
    fn right_dock_includes_non_client_frame_and_clears_panel() {
        for dock in [Dock::Right, Dock::Remembered, Dock::Follow] {
            let (p, w) = arrange(SCREEN, Some(PANEL), WEB, dock, 8);
            assert_eq!(w.right(), 1920);
            assert_eq!(p.unwrap().right() + 8, w.x);
            assert!(w.bottom() <= SCREEN.bottom());
        }
    }

    #[test]
    fn left_monitor_has_negative_origin_and_positive_width() {
        let area = Rect::from_edges((-1920, -120, 0, 912));
        let p = Rect { x: -1536, ..PANEL };
        let (p, w) = arrange(area, Some(p), WEB, Dock::Left, 12);
        assert_eq!(w.x, -1920);
        assert_eq!(w.y, -47);
        assert_eq!(p.unwrap().x, w.right() + 12);
    }

    #[test]
    fn preserve_manual_position_or_fit_an_oversized_pair() {
        let small = Rect {
            x: 8,
            w: 280,
            ..WEB
        };
        assert_eq!(
            arrange(SCREEN, Some(PANEL), small, Dock::Remembered, 8),
            (Some(PANEL), small)
        );
        let wide = Rect {
            w: 1600,
            h: 1500,
            ..WEB
        };
        let (p, w) = arrange(SCREEN, Some(PANEL), wide, Dock::Right, 8);
        assert_eq!(p.unwrap().x, 0);
        assert_eq!(w.w, 760);
        assert_eq!(w.bottom(), SCREEN.bottom());
        assert_eq!(w.right(), SCREEN.right());
    }
}
