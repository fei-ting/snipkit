//! 标注的几何、命中与手势限制。控制点尺寸由界面按中心所在显示器换算。
use super::*;
pub(super) type F = (f64, f64);
pub(super) fn fp(p: Pt) -> F {
    (p.0 as f64, p.1 as f64)
}
pub(super) fn clamp(p: Pt, r: Area) -> Pt {
    (p.0.clamp(r.l, r.r), p.1.clamp(r.t, r.b))
}
fn span(a: Pt, b: Pt) -> Area {
    Area {
        l: a.0.min(b.0),
        r: a.0.max(b.0),
        t: a.1.min(b.1),
        b: a.1.max(b.1),
    }
}
fn dist(a: Pt, b: Pt) -> f64 {
    ((a.0 - b.0) as f64).hypot((a.1 - b.1) as f64)
}
pub(super) fn segment(p: F, a: F, b: F) -> f64 {
    let (x, y) = (b.0 - a.0, b.1 - a.1);
    let (u, v) = (p.0 - a.0, p.1 - a.1);
    let t = ((u * x + v * y) / (x * x + y * y).max(1e-12)).clamp(0., 1.);
    let (dx, dy) = (u - t * x, v - t * y);
    (dx * dx + dy * dy).sqrt()
}

/// 用椭圆法线方程二分求最近点。长轴上的点需单独处理两个等距解。
fn ellipse_distance(mut x: f64, mut y: f64, mut a: f64, mut b: f64) -> f64 {
    if a < b {
        std::mem::swap(&mut x, &mut y);
        std::mem::swap(&mut a, &mut b);
    }
    if y == 0. {
        if a == b || a * x >= a * a - b * b {
            return (a - x).abs();
        }
        let c = a * x / (a * a - b * b);
        return (x - a * c).hypot(b * (1. - c * c).sqrt());
    }
    let mut lo = -b * b;
    let mut hi = a * x + b * y;
    for _ in 0..52 {
        let t = (lo + hi) * 0.5;
        if (a * x / (a * a + t)).powi(2) + (b * y / (b * b + t)).powi(2) > 1. {
            lo = t;
        } else {
            hi = t;
        }
    }
    (x - a * a * x / (a * a + hi)).hypot(y - b * b * y / (b * b + hi))
}

/// 仅保存穿过选区的线段，出界和再次进入之间断笔。
fn clipped(a: Pt, b: Pt, r: Area) -> Option<(Pt, Pt)> {
    let mut lo = 0f64;
    let mut hi = 1f64;
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    for (v, d, l, h) in [(a.0, dx, r.l, r.r), (a.1, dy, r.t, r.b)] {
        if d == 0 {
            if v < l || v >= h {
                return None;
            }
            continue;
        }
        let (s, t) = ((l - v) as f64 / d as f64, (h - v) as f64 / d as f64);
        lo = lo.max(s.min(t));
        hi = hi.min(s.max(t));
    }
    let point = |t: f64| {
        (
            a.0 + (t * dx as f64).round() as i32,
            a.1 + (t * dy as f64).round() as i32,
        )
    };
    (lo <= hi).then(|| (point(lo), point(hi)))
}
impl Mark {
    pub(super) fn valid(&self) -> bool {
        match self.tool {
            Rectangle | Oval => {
                (self.a.0 - self.b.0).abs() >= 20 && (self.a.1 - self.b.1).abs() >= 20
            }
            Arrow => dist(self.a, self.b) >= 24.,
            _ => true,
        }
    }
    pub(super) fn extend(&mut self, prev: Pt, p: Pt, r: Area) {
        if p == prev {
            return;
        }
        let Some((start, end)) = clipped(prev, p, r) else {
            return;
        };
        let offset = |q: Pt| (q.0 - self.a.0, q.1 - self.a.1);
        let paths = Rc::make_mut(&mut self.paths);
        if !r.has(prev.0, prev.1) {
            paths.push(vec![offset(start)]);
        }
        if let Some(path) = paths.last_mut() {
            if path.last() != Some(&offset(end)) {
                path.push(offset(end));
            }
        }
    }
    /// 画笔在采样点两侧轻度切角。命中、预览和输出复用同一中心线。
    pub(super) fn segments(&self, mut visit: impl FnMut(F, F)) {
        let point = |p: Pt| fp((self.a.0 + p.0, self.a.1 + p.1));
        for path in self.paths.iter() {
            let (Some(&first), Some(&last)) = (path.first(), path.last()) else {
                continue;
            };
            let mut from = point(first);
            for triple in path.windows(3) {
                let q = point(triple[1]);
                for neighbor in [triple[0], triple[2]] {
                    let p = point(neighbor);
                    let f = if self.tool == Pen {
                        (2. / dist(neighbor, triple[1]).max(1.)).min(0.2)
                    } else {
                        0.
                    };
                    let to = (q.0 + (p.0 - q.0) * f, q.1 + (p.1 - q.1) * f);
                    if from != to {
                        visit(from, to);
                    }
                    from = to;
                }
            }
            visit(from, point(last));
        }
    }
    /// 箭尾两侧、渐宽箭杆、三角形共用一组轮廓顶点。
    pub(super) fn arrow(&self) -> [F; 7] {
        let (x, y) = fp(self.a);
        let tip = fp(self.b);
        let l = dist(self.a, self.b).max(1.);
        let w = self.style.size as f64;
        let (u, v) = ((tip.0 - x) / l, (tip.1 - y) / l);
        let n = l - (w * 3.).min(l / 2.);
        let at = |d: f64, k: f64| (x + u * d - v * w * k, y + v * d + u * w * k);
        [
            at(0., 0.25),
            at(n, 0.5),
            at(n, 1.25),
            tip,
            at(n, -1.25),
            at(n, -0.5),
            at(0., -0.25),
        ]
    }
    /// 返回几何约束范围，笔迹以中心线为准，文字以排版起点和最小可用空间为准。
    fn limits(&self, r: Area) -> Area {
        match self.tool {
            Pen | Mosaic => {
                let mut a = span(self.a, self.a);
                self.segments(|from, to| {
                    for p in [from, to] {
                        a.l = a.l.min(p.0.floor() as i32);
                        a.r = a.r.max(p.0.ceil() as i32);
                        a.t = a.t.min(p.1.floor() as i32);
                        a.b = a.b.max(p.1.ceil() as i32);
                    }
                });
                a
            }
            Text => {
                let (w, h) = text::metrics(self.style).unwrap_or((1, 1));
                Area::at(self.a.0, self.a.1, w.min(r.w()), h.min(r.h()))
            }
            _ => span(self.a, self.b),
        }
    }
    /// 对象实际外接框，包含笔触半径以及可能被选区裁掉的箭翼。
    pub(crate) fn bounds(&self, r: Area) -> Area {
        if self.tool == Text {
            return text::layout(self, r, None).map_or(r, |l| l.bounds);
        }
        let a = self.limits(r);
        let pad = match self.tool {
            Pen | Mosaic => self.style.size / 2,
            Arrow => self.style.size * 2,
            _ => 0,
        };
        Area::at(a.l - pad, a.t - pad, a.w() + pad * 2, a.h() + pad * 2)
    }
    pub(super) fn translate(&mut self, delta: Pt, r: Area) {
        let a = self.limits(r);
        let dx = delta.0.clamp(r.l - a.l, r.r - a.r);
        let dy = delta.1.clamp(r.t - a.t, r.b - a.b);
        self.a = (self.a.0 + dx, self.a.1 + dy);
        self.b = (self.b.0 + dx, self.b.1 + dy);
    }
    /// 角点、边中点分别从左上和上方开始顺时针排列，等距时顺序即优先级。
    pub(crate) fn handles(&self) -> Vec<Pt> {
        match self.tool {
            Arrow => vec![self.a, self.b],
            Rectangle | Oval => {
                let h = span(self.a, self.b).handles();
                [0, 1, 3, 2, 4, 7, 5, 6].map(|i| (h[i].0, h[i].1)).to_vec()
            }
            _ => vec![],
        }
    }
    pub(super) fn resize(&mut self, old: &Mark, id: usize, delta: Pt, r: Area) {
        if self.tool == Arrow {
            let (start, anchor) = if id == 0 {
                (old.a, old.b)
            } else {
                (old.b, old.a)
            };
            let mut end = clamp((start.0 + delta.0, start.1 + delta.1), r);
            if dist(anchor, end) < 24. {
                let dir = if end == anchor { start } else { end };
                let k = 24. / dist(anchor, dir);
                let step = |v: i32| (v as f64 * k).round() as i32;
                let (mut x, mut y) = (step(dir.0 - anchor.0), step(dir.1 - anchor.1));
                if x * x + y * y < 576 {
                    if x.abs() >= y.abs() {
                        x += x.signum();
                    } else {
                        y += y.signum();
                    }
                }
                end = clamp((anchor.0 + x, anchor.1 + y), r);
                if dist(anchor, end) < 24. {
                    return;
                }
            }
            if id == 0 {
                self.a = end;
            } else {
                self.b = end;
            }
        } else {
            let mut a = span(old.a, old.b);
            if matches!(id, 0 | 3 | 7) {
                a.l = (a.l + delta.0).clamp(r.l, a.r - 20);
            }
            if matches!(id, 1 | 2 | 5) {
                a.r = (a.r + delta.0).clamp(a.l + 20, r.r);
            }
            if matches!(id, 0 | 1 | 4) {
                a.t = (a.t + delta.1).clamp(r.t, a.b - 20);
            }
            if matches!(id, 2 | 3 | 6) {
                a.b = (a.b + delta.1).clamp(a.t + 20, r.b);
            }
            if a == span(old.a, old.b) {
                self.a = old.a;
                self.b = old.b;
            } else {
                self.a = (a.l, a.t);
                self.b = (a.r, a.b);
            }
        }
    }
    fn contains(&self, p: Pt, r: Area) -> bool {
        let pt = fp(p);
        let half = self.style.size as f64 / 2.;
        match self.tool {
            Rectangle | Oval => {
                let a = span(self.a, self.b);
                let (w, h) = (a.w() as f64 / 2., a.h() as f64 / 2.);
                let (x, y) = ((pt.0 - a.l as f64 - w).abs(), (pt.1 - a.t as f64 - h).abs());
                if x * x + y * y <= 1. {
                    return false;
                }
                let d = if self.tool == Oval {
                    // 内描边的中心线沿外轮廓法线内移，并非等比例缩小的椭圆。
                    let outer = ellipse_distance(x, y, w, h);
                    if (x / w).powi(2) + (y / h).powi(2) > 1. {
                        outer + half
                    } else {
                        (outer - half).abs()
                    }
                } else {
                    let (u, v) = (x - w + half, y - h + half);
                    if u > 0. && v > 0. {
                        u.hypot(v)
                    } else {
                        u.max(v).abs()
                    }
                };
                d <= half + 3. + 1e-8
            }
            Arrow => {
                let poly = self.arrow();
                let mut inside = false;
                for i in 0..7 {
                    let (a, b) = (poly[i], poly[(i + 1) % 7]);
                    if segment(pt, a, b) <= 3. {
                        return true;
                    }
                    if (a.1 > pt.1) != (b.1 > pt.1)
                        && pt.0 < a.0 + (b.0 - a.0) * (pt.1 - a.1) / (b.1 - a.1)
                    {
                        inside = !inside;
                    }
                }
                inside
            }
            Pen | Mosaic => {
                let mut hit = false;
                self.segments(|a, b| {
                    hit |= segment(pt, a, b) <= half + if self.tool == Pen { 3. } else { 0. }
                });
                hit
            }
            Text => self.bounds(r).has(p.0, p.1),
        }
    }
}
impl Editor {
    /// 点击与悬停使用相同命中顺序，普通对象始终位于马赛克之上。
    pub(crate) fn hit(
        &self,
        p: Pt,
        r: Area,
        side: impl Fn(Pt) -> i32,
    ) -> Option<(usize, Option<usize>)> {
        if self.active.is_some() || !r.has(p.0, p.1) {
            return None;
        }
        if let Some(i) = self.selected {
            if let Some((id, _)) = self.items[i]
                .handles()
                .into_iter()
                .enumerate()
                .filter(|&(_, q)| {
                    let n = side(q);
                    Area::at(q.0 - n / 2, q.1 - n / 2, n, n).has(p.0, p.1)
                })
                .min_by_key(|&(_, q)| (p.0 - q.0).pow(2) + (p.1 - q.1).pow(2))
            {
                return Some((i, Some(id)));
            }
        }
        for mosaic in [false, true] {
            if let Some(i) = self
                .items
                .iter()
                .rposition(|m| (m.tool == Mosaic) == mosaic && m.contains(p, r))
            {
                return Some((i, None));
            }
        }
        None
    }
    pub(crate) fn tool_at(&self, i: usize) -> Tool {
        self.items[i].tool
    }
}
