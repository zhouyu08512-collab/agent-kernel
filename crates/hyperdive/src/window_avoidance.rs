//! Geometry only. Never inspect a covering window's contents or send it input.
use serde::Deserialize;
use studio_seams::{DesktopLogicalPt as Point, LogicalRect as Rect};

#[derive(Debug, Clone, Deserialize)]
pub struct WindowLayout {
    pub window: Rect,
    pub work: Rect,
    pub blockers: Vec<Rect>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct TitleDrag {
    pub start: Point,
    pub end: Point,
}

fn overlap(a: Rect, b: Rect) -> f64 {
    (a.right().min(b.right()) - a.x.max(b.x)).max(0.0)
        * (a.bottom().min(b.bottom()) - a.y.max(b.y)).max(0.0)
}

impl WindowLayout {
    pub(crate) fn plan(&self, point: Point, title: f64) -> Option<TitleDrag> {
        let w = self.window;
        let s = self.work;
        if w.validate().is_err()
            || s.validate().is_err()
            || self.blockers.len() > 96
            || self.blockers.iter().any(|b| b.validate().is_err())
            || !w.contains_point(point)
            || !(20.0..=48.0).contains(&title)
            || w.width < 320.0
            || w.height <= title
            || w.width > s.width
            || w.height > s.height
            || !self.blockers.iter().any(|r| r.contains_point(point))
        {
            return None;
        }
        let mut positions = vec![
            (s.x + 4., w.y),
            (s.right() - w.width - 4., w.y),
            (w.x, s.y + 4.),
            (w.x, s.bottom() - w.height - 4.),
        ];
        for r in &self.blockers {
            positions.extend([
                (r.x - w.width - 8., w.y),
                (r.right() + 8., w.y),
                (w.x, r.y - w.height - 8.),
                (w.x, r.bottom() + 8.),
            ]);
        }
        // Prefer clearing the whole window. On a narrow display, preserve a safe
        // area around the blocked target without moving any edge off screen.
        let cost = |view: Rect| self.blockers.iter().map(|b| overlap(view, *b)).sum::<f64>();
        let old = cost(w);
        let mut best = None;
        let mut score = (f64::INFINITY, f64::INFINITY);
        for (x, y) in positions {
            let dest = Rect {
                x: x.round(),
                y: y.round(),
                ..w
            };
            let dx = dest.x - w.x;
            let dy = dest.y - w.y;
            let len = dx.hypot(dy);
            if len < 8.
                || dest.x < s.x
                || dest.y < s.y
                || dest.right() > s.right()
                || dest.bottom() > s.bottom()
            {
                continue;
            }
            let safe = Rect {
                x: point.x + dx - 24.,
                y: point.y + dy - 24.,
                width: 48.,
                height: 48.,
            };
            if self.blockers.iter().any(|r| overlap(safe, *r) > 0.) {
                continue;
            }
            let area = cost(dest);
            if area > old || (area, len) >= score {
                continue;
            }
            let mut grips = [0.18, 0.32, 0.5, 0.68, 0.82];
            if dx < 0. {
                grips.reverse()
            }
            for f in grips {
                let start = Point {
                    x: w.x + (w.width * f).round(),
                    y: w.y + (title / 2.).floor(),
                };
                if start.x < w.x + 105. || start.x > w.right() - 40. {
                    continue;
                }
                let end = Point {
                    x: start.x + dx,
                    y: start.y + dy,
                };
                let corridor = Rect {
                    x: start.x.min(end.x) - 4.,
                    y: start.y.min(end.y) - 4.,
                    width: dx.abs() + 8.,
                    height: dy.abs() + 8.,
                };
                if !s.contains_point(start)
                    || !s.contains_point(end)
                    || self.blockers.iter().any(|r| overlap(corridor, *r) > 0.)
                {
                    continue;
                }
                score = (area, len);
                best = Some(TitleDrag { start, end });
                break;
            }
        }
        best
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> WindowLayout {
        WindowLayout {
            window: Rect {
                x: 730.,
                y: 186.,
                width: 1100.,
                height: 788.,
            },
            work: Rect {
                x: 0.,
                y: 24.,
                width: 2560.,
                height: 1350.,
            },
            blockers: vec![Rect {
                x: 1075.,
                y: 226.,
                width: 410.,
                height: 417.,
            }],
        }
    }
    #[test]
    fn title_drag_clears_partial_cover_within_display() {
        let s = sample();
        let p = Point { x: 1234., y: 337. };
        let d = s.plan(p, 28.).unwrap();
        let new = Rect {
            x: s.window.x + d.end.x - d.start.x,
            y: s.window.y + d.end.y - d.start.y,
            ..s.window
        };
        assert!(
            d.start.y > s.window.y && d.start.y < s.window.y + 28. && d.start.x > s.window.x + 100.
        );
        assert_eq!(overlap(new, s.work), new.width * new.height);
        assert!(overlap(new, s.blockers[0]) < overlap(s.window, s.blockers[0]));
        assert!(!s.blockers[0].contains_point(Point {
            x: p.x + d.end.x - d.start.x,
            y: p.y + d.end.y - d.start.y
        }));
    }
    #[test]
    fn title_drag_fails_closed_on_missing_space_or_covered_title() {
        let mut s = sample();
        let p = Point { x: 1234., y: 337. };
        assert!(s.plan(p, 0.).is_none());
        assert!(s.plan(Point { x: 731., y: 260. }, 28.).is_none());
        s.blockers.push(Rect {
            height: 30.,
            ..s.window
        });
        assert!(s.plan(p, 28.).is_none());
        let mut s = sample();
        s.work = s.window;
        assert!(s.plan(p, 28.).is_none());
    }
    #[test]
    fn title_drag_respects_secondary_screen_and_destination_obstacles() {
        let mut s = sample();
        s.window.x -= 2560.;
        s.work.x -= 2560.;
        s.blockers[0].x -= 2560.;
        s.blockers.push(Rect {
            x: -2540.,
            y: 220.,
            width: 900.,
            height: 700.,
        });
        let d = s.plan(Point { x: -1290., y: 390. }, 28.).unwrap();
        assert!(d.end.x > d.start.x && d.end.x < 0.);
    }
    #[test]
    fn title_drag_requires_matching_point_and_visible_title() {
        let mut layout = sample();
        let p = Point { x: 1175., y: 380. };
        layout.blockers.clear();
        assert!(layout.plan(p, 28.).is_none());
        layout.blockers.push(layout.work);
        assert!(layout.plan(p, 28.).is_none());
    }
}
