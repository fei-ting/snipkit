//! 选区在虚拟桌面的物理像素中计算，负坐标代表左侧或上方的副屏。

/// 左、上边界包含在选区内，右、下边界不包含。
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct Area {
    /// 左边界，单位为物理像素。
    pub l: i32,
    /// 上边界，单位为物理像素。
    pub t: i32,
    /// 右边界，允许等于屏幕末端。
    pub r: i32,
    /// 下边界，允许等于屏幕末端。
    pub b: i32,
}
impl Area {
    pub(crate) fn at(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self {
            l: x,
            t: y,
            r: x + w,
            b: y + h,
        }
    }
    pub(crate) fn w(self) -> i32 {
        self.r - self.l
    }
    pub(crate) fn h(self) -> i32 {
        self.b - self.t
    }
    pub(crate) fn valid(self) -> bool {
        self.w() > 0 && self.h() > 0
    }
    pub(crate) fn has(self, x: i32, y: i32) -> bool {
        (self.l..self.r).contains(&x) && (self.t..self.b).contains(&y)
    }
    pub(crate) fn intersect(self, o: Self) -> Self {
        Self {
            l: self.l.max(o.l),
            t: self.t.max(o.t),
            r: self.r.min(o.r),
            b: self.b.min(o.b),
        }
    }
    pub(crate) fn shift(self, x: i32, y: i32) -> Self {
        Self::at(self.l + x, self.t + y, self.w(), self.h())
    }
    pub(crate) fn handles(self) -> [(i32, i32, i32, i32); 8] {
        let (x, y) = (self.l + self.w() / 2, self.t + self.h() / 2);
        [
            (self.l, self.t, -1, -1),
            (self.r, self.t, 1, -1),
            (self.l, self.b, -1, 1),
            (self.r, self.b, 1, 1),
            (x, self.t, 0, -1),
            (x, self.b, 0, 1),
            (self.l, y, -1, 0),
            (self.r, y, 1, 0),
        ]
    }
    pub(crate) fn hit(self, x: i32, y: i32, radius: i32) -> Mode {
        if self.valid() {
            for (cx, cy, dx, dy) in self.handles() {
                if ((dx != 0 && dy != 0) || (self.w() > radius * 3 && self.h() > radius * 3))
                    && (cx - x).abs() <= radius
                    && (cy - y).abs() <= radius
                {
                    return Mode::Edge(dx, dy);
                }
            }
            if self.h() > radius * 3 && (self.t..self.b).contains(&y) {
                if (self.l - x).abs() <= radius {
                    return Mode::Edge(-1, 0);
                }
                if (self.r - x).abs() <= radius {
                    return Mode::Edge(1, 0);
                }
            }
            if self.w() > radius * 3 && (self.l..self.r).contains(&x) {
                if (self.t - y).abs() <= radius {
                    return Mode::Edge(0, -1);
                }
                if (self.b - y).abs() <= radius {
                    return Mode::Edge(0, 1);
                }
            }
            if self.has(x, y) {
                return Mode::Move;
            }
        }
        Mode::New
    }
}

/// 边的方向分量为负一、零或一，零代表该轴固定。
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Mode {
    New,
    Move,
    Edge(i32, i32),
}

/// 拖动期间保留起点，防止触及边界再回移时位置漂移。
#[derive(Clone, Copy)]
pub(crate) struct Drag {
    /// 鼠标按下时的选区。
    pub original: Area,
    /// 按下位置及其命中类型。
    pub start: (i32, i32, Mode),
}
impl Drag {
    pub(crate) fn update(self, x: i32, y: i32, bounds: Area) -> Area {
        let (sx, sy, mode) = self.start;
        let (x, y) = (x.clamp(bounds.l, bounds.r), y.clamp(bounds.t, bounds.b));
        let mut a = self.original;
        match mode {
            Mode::New => Area {
                l: x.min(sx),
                t: y.min(sy),
                r: x.max(sx),
                b: y.max(sy),
            },
            Mode::Move => Area::at(
                (a.l + x - sx).clamp(bounds.l, bounds.r - a.w()),
                (a.t + y - sy).clamp(bounds.t, bounds.b - a.h()),
                a.w(),
                a.h(),
            ),
            Mode::Edge(dx, dy) => {
                if dx < 0 {
                    a.l = (a.l + x - sx).clamp(bounds.l, a.r - 1)
                }
                if dx > 0 {
                    a.r = (a.r + x - sx).clamp(a.l + 1, bounds.r)
                }
                if dy < 0 {
                    a.t = (a.t + y - sy).clamp(bounds.t, a.b - 1)
                }
                if dy > 0 {
                    a.b = (a.b + y - sy).clamp(a.t + 1, bounds.b)
                }
                a
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resize_anywhere_on_edge() {
        let a = Area::at(80, 90, 160, 240);
        assert_eq!(a.hit(82, 128, 8), Mode::Edge(-1, 0));
        assert_eq!(a.hit(222, 333, 8), Mode::Edge(0, 1));
        assert_eq!(a.hit(200, 210, 8), Mode::Move);
    }
    #[test]
    fn reverse_across_screens() {
        let d = Drag {
            original: Area::default(),
            start: (30, 90, Mode::New),
        };
        assert_eq!(
            d.update(-90, -20, Area::at(-100, -10, 200, 110)),
            Area::at(-90, -10, 120, 100)
        );
    }
    #[test]
    fn moving_preserves_size() {
        let a = Area::at(0, 10, 30, 40);
        let d = Drag {
            original: a,
            start: (12, 30, Mode::Move),
        };
        assert_eq!(
            d.update(-90, 110, Area::at(-50, 0, 150, 100)),
            Area::at(-50, 60, 30, 40)
        );
    }
    #[test]
    fn all_handles_stay_valid() {
        let a = Area::at(30, 30, 60, 60);
        for (x, y, i, j) in a.handles() {
            assert_eq!(a.hit(x, y, 8), Mode::Edge(i, j));
            let d = Drag {
                original: a,
                start: (x, y, Mode::Edge(i, j)),
            };
            let u = d.update(x - i * 90, y - j * 90, Area::at(0, 0, 120, 120));
            assert!(u.valid());
            assert_eq!(u.w(), if i == 0 { 60 } else { 1 });
        }
    }
}
