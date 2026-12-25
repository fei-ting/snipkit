//! 标注的几何、命中与手势限制。控制点尺寸由界面按中心所在显示器换算。
use super::*;
pub(super) type F = (f64, f64);
pub(super) fn fp(p: Pt) -> F {
    (p.0 as f64, p.1 as f64)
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
/// 按下时固定对边，拖回原位后仍使用原始尺寸。字号增大后允许保留已经更小的框。
fn resized(mut a: Area, id: usize, delta: Pt, r: Area, minimum: Pt) -> Area {
    let w = minimum.0.clamp(1, a.w());
    let h = minimum.1.clamp(1, a.h());
    if matches!(id, 0 | 3 | 7) {
        a.l = (a.l + delta.0).clamp(r.l, a.r - w);
    }
    if matches!(id, 1 | 2 | 5) {
        a.r = (a.r + delta.0).clamp(a.l + w, r.r);
    }
    if matches!(id, 0 | 1 | 4) {
        a.t = (a.t + delta.1).clamp(r.t, a.b - h);
    }
    if matches!(id, 2 | 3 | 6) {
        a.b = (a.b + delta.1).clamp(a.t + h, r.b);
    }
    a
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
    pub(super) fn extend(&mut self, prev: Pt, p: Pt, r: Area) -> Area {
        if p == prev {
            return Area::default();
        }
        let Some((start, end)) = clipped(prev, p, r) else {
            return Area::default();
        };
        let offset = |q: Pt| (q.0 - self.a.0, q.1 - self.a.1);
        let (start, end) = (offset(start), offset(end));
        let new_path = !r.has(prev.0, prev.1);
        let old_len = {
            let paths = Rc::make_mut(&mut self.paths);
            if new_path {
                paths.push(vec![start]);
            }
            let Some(path) = paths.last_mut() else {
                return Area::default();
            };
            let old_len = path.len();
            if path.last() == Some(&end) && !new_path {
                return Area::default();
            }
            if path.last() != Some(&end) {
                path.push(end);
            }
            old_len
        };

        if self.tool != Mosaic {
            return Area::default();
        }
        let Some(mosaic) = self.mosaic.as_mut() else {
            return Area::default();
        };
        let mosaic = Rc::make_mut(mosaic);
        if new_path {
            mosaic.push(start, end);
        } else {
            // 单点路径原先缓存了圆点，开始延伸后改为相邻点间的线段。
            if old_len == 1 {
                mosaic.pop_last();
            }
            mosaic.push(start, end);
        }

        let left = start.0.min(end.0);
        let right = start.0.max(end.0);
        let top = start.1.min(end.1);
        let bottom = start.1.max(end.1);
        let pad = self.style.size / 2 + 1;
        Area::at(
            self.a.0 + left - pad,
            self.a.1 + top - pad,
            right - left + 2 * pad,
            bottom - top + 2 * pad,
        )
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
    /// 返回几何约束范围，笔迹以中心线为准，文字以完整文本框为准。
    fn limits(&self) -> Area {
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
            _ => span(self.a, self.b),
        }
    }
    /// 对象实际外接框，包含笔触半径以及可能被选区裁掉的箭翼。
    pub(crate) fn bounds(&self) -> Area {
        let a = self.limits();
        let pad = match self.tool {
            Pen | Mosaic => self.style.size / 2,
            Arrow => self.style.size * 2,
            _ => 0,
        };
        Area::at(a.l - pad, a.t - pad, a.w() + pad * 2, a.h() + pad * 2)
    }
    /// 合成可见性使用的快速边界。缓存范围只会扩大，可能比可见笔迹略宽。
    pub(crate) fn render_bounds(&self) -> Area {
        if self.tool != Mosaic {
            return self.bounds();
        }
        let a = self
            .mosaic
            .as_ref()
            .and_then(|mosaic| mosaic.bounds)
            .unwrap_or_default();
        let pad = self.style.size / 2;
        Area::at(
            self.a.0 + a.l - pad,
            self.a.1 + a.t - pad,
            a.w() + pad * 2,
            a.h() + pad * 2,
        )
    }
    #[cfg(test)]
    pub(super) fn mosaic_segments_intersecting(&self, tile: Area) -> usize {
        self.mosaic.as_ref().map_or(0, |mosaic| {
            mosaic.segments_intersecting(self.a, self.style.size, tile)
        })
    }
    /// 箭尾中心和尖端必须落在有效像素上，框的外沿则允许贴到右、下排除边界。
    fn coordinate_max(&self, r: Area) -> Pt {
        if self.tool == Arrow {
            (r.r - 1, r.b - 1)
        } else {
            (r.r, r.b)
        }
    }
    /// 将新建或拖动的图形端点限制在非空选区内。
    pub(super) fn clamp_endpoint(&self, p: Pt, r: Area) -> Pt {
        let (right, bottom) = self.coordinate_max(r);
        (p.0.clamp(r.l, right), p.1.clamp(r.t, bottom))
    }
    pub(super) fn translate(&mut self, delta: Pt, r: Area) {
        let a = self.limits();
        let (right, bottom) = self.coordinate_max(r);
        let dx = delta.0.clamp(r.l - a.l, right - a.r);
        let dy = delta.1.clamp(r.t - a.t, bottom - a.b);
        self.a = (self.a.0 + dx, self.a.1 + dy);
        self.b = (self.b.0 + dx, self.b.1 + dy);
    }
    /// 角点、边中点分别从左上和上方开始顺时针排列，等距时顺序即优先级。
    pub(crate) fn handles(&self) -> Vec<Pt> {
        match self.tool {
            Arrow => vec![self.a, self.b],
            Rectangle | Oval | Text => {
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
            let mut end = self.clamp_endpoint((start.0 + delta.0, start.1 + delta.1), r);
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
                end = self.clamp_endpoint((anchor.0 + x, anchor.1 + y), r);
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
            let a = resized(span(old.a, old.b), id, delta, r, (20, 20));
            if a == span(old.a, old.b) {
                self.a = old.a;
                self.b = old.b;
            } else {
                self.a = (a.l, a.t);
                self.b = (a.r, a.b);
            }
        }
    }
    pub(super) fn resize_text(&mut self, t: &TextDrag, id: usize, delta: Pt, r: Area) {
        let a = resized(t.frame, id, delta, r, t.minimum);
        self.a = (a.l, a.t);
        self.b = (a.r, a.b);
        // 仅根据手动改动判定定高，先前预览产生的自动增高不影响本次判定。
        self.auto_grow_to = if a.h() == t.frame.h() {
            t.auto_grow_to
        } else {
            None
        };
        if a.w() != t.frame.w() {
            self.grow_text();
        }
    }
    /// 控制点优先，文本框的虚线间隙也可拖动。调用方先检查选区范围。
    pub(crate) fn control_at(&self, p: Pt, side: impl Fn(Pt) -> i32) -> Option<Control> {
        if let Some((id, _)) = self
            .handles()
            .into_iter()
            .enumerate()
            .filter(|&(_, q)| {
                let n = side(q);
                Area::at(q.0 - n / 2, q.1 - n / 2, n, n).has(p.0, p.1)
            })
            .min_by_key(|&(_, q)| (p.0 - q.0).pow(2) + (p.1 - q.1).pow(2))
        {
            return Some(Control::Handle(id));
        }
        if self.tool == Text {
            let a = self.bounds();
            let pad = (side(p) / 4).max(1);
            let x = (p.0 - a.l).min(a.r - 1 - p.0);
            let y = (p.1 - a.t).min(a.b - 1 - p.1);
            if (-pad..pad).contains(&x.min(y)) {
                return Some(Control::Border);
            }
        }
        None
    }
    fn contains(&self, p: Pt) -> bool {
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
            Pen => {
                let mut hit = false;
                self.segments(|a, b| hit |= segment(pt, a, b) <= half + 3.);
                hit
            }
            Mosaic => {
                // 屏幕指针落在整数像素坐标上，预览覆盖则按像素中心采样。
                let pixel_center = (pt.0 + 0.5, pt.1 + 0.5);
                let mut hit = false;
                self.segments(|a, b| hit |= segment(pixel_center, a, b) <= half);
                hit
            }
            Text => text::hit(self, p),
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
            if let Some(control) = self.items[i].control_at(p, side) {
                return Some((i, control.handle()));
            }
        }
        for mosaic in [false, true] {
            if let Some(i) = self
                .items
                .iter()
                .rposition(|m| (m.tool == Mosaic) == mosaic && m.contains(p))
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
