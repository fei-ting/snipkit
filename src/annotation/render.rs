//! 预览块与 CF_DIB 共用的像素合成器。只从冻结原图取样，绝不读取遮罩或之前的涂抹结果。
use super::{
    geometry::{fp, segment},
    *,
};
use crate::capture::Surface;
use std::collections::HashMap;

/// 目标是顶向下的 BGRX 数组，tile 为数组对应的桌面区域。
struct Canvas<'a> {
    tile: Area,
    pixels: &'a mut [u32],
}
impl Canvas<'_> {
    fn index(&self, x: i32, y: i32) -> usize {
        (y - self.tile.t) as usize * self.tile.w() as usize + (x - self.tile.l) as usize
    }
    fn mix(&mut self, x: i32, y: i32, c: u32, alpha: u32) {
        let i = self.index(x, y);
        let bg = self.pixels[i];
        let channel = |shift: u32| {
            ((((bg >> shift) & 255) * (255 - alpha) + ((c >> shift) & 255) * alpha + 127) / 255)
                << shift
        };
        self.pixels[i] = if alpha == 255 {
            c
        } else {
            channel(0) | channel(8) | channel(16)
        };
    }
    fn rectangle(&mut self, r: Area, w: i32, color: u32) {
        let part = r.intersect(self.tile);
        if !part.valid() {
            return;
        }
        for y in part.t..part.b {
            let mut fill = |l: i32, b: i32| {
                let start = l.max(part.l);
                let end = b.min(part.r);
                if start < end {
                    let i = self.index(start, y);
                    self.pixels[i..i + (end - start) as usize].fill(color);
                }
            };
            if y < r.t + w || y >= r.b - w {
                fill(r.l, r.r);
            } else {
                fill(r.l, r.l + w);
                fill(r.r - w, r.r);
            }
        }
    }
    /// 同一笔的线段共用圆笔头，暂借 BGRX 未使用的 X 通道取最大覆盖率。
    fn pen(&mut self, m: &Mark) -> Option<()> {
        let cut = m.bounds().intersect(self.tile);
        if !cut.valid() {
            return Some(());
        }
        // CF_DIB 的 BI_RGB 将最高字节定义为未使用的 X，颜色合成也只读取 BGR 三通道。
        for y in cut.t..cut.b {
            for x in cut.l..cut.r {
                let i = self.index(x, y);
                self.pixels[i] &= 0x00ff_ffff;
            }
        }
        stroke(m, cut, |x, y, alpha| {
            let i = self.index(x, y);
            let previous = self.pixels[i] >> 24;
            self.pixels[i] = (self.pixels[i] & 0x00ff_ffff) | (previous.max(alpha) << 24);
        });
        for y in cut.t..cut.b {
            for x in cut.l..cut.r {
                let i = self.index(x, y);
                let alpha = self.pixels[i] >> 24;
                if alpha != 0 {
                    self.mix(x, y, m.style.color, alpha);
                }
            }
        }
        Some(())
    }
    /// 按 8 × 8 子像素中心计覆盖率。水平区间一次换算，避免相切处残留极淡的额外像素。
    fn shape(&mut self, m: &Mark) -> Option<()> {
        let cut = m.bounds().intersect(self.tile);
        if !cut.valid() {
            return Some(());
        }
        let poly = m.arrow();
        let a = m.bounds();
        let (rx, ry) = (a.w() as f64 / 2., a.h() as f64 / 2.);
        let (cx, cy) = (a.l as f64 + rx, a.t as f64 + ry);
        let mut row = vec![0f64; cut.w() as usize];
        for y in cut.t..cut.b {
            row.fill(0.);
            for k in 0..8 {
                let sy = y as f64 + (k as f64 + 0.5) / 8.;
                let mut span = |l: f64, h: f64| {
                    let (l, h) = ((l * 8.).round() / 8., (h * 8.).round() / 8.);
                    for x in cut.l.max(l.floor() as i32)..cut.r.min(h.ceil() as i32) {
                        row[(x - cut.l) as usize] += h.min(x as f64 + 1.) - l.max(x as f64);
                    }
                };
                if m.tool == Oval {
                    let dy = (sy - cy).abs();
                    let outer = rx * (1. - (dy / ry).powi(2)).max(0.).sqrt();
                    let inner = inset(rx, ry, dy, m.style.size as f64).min(outer);
                    span(cx - outer, cx - inner);
                    span(cx + inner, cx + outer);
                } else {
                    let mut xs = [0.; 7];
                    let mut count = 0;
                    for i in 0..7 {
                        let (p, q) = (poly[i], poly[(i + 1) % 7]);
                        if (p.1 > sy) != (q.1 > sy) {
                            xs[count] = p.0 + (sy - p.1) * (q.0 - p.0) / (q.1 - p.1);
                            count += 1;
                        }
                    }
                    xs[..count].sort_unstable_by(f64::total_cmp);
                    for pair in xs[..count].as_chunks::<2>().0 {
                        span(pair[0], pair[1]);
                    }
                }
            }
            for (i, &amount) in row.iter().enumerate() {
                if amount > 0. {
                    self.mix(
                        cut.l + i as i32,
                        y,
                        m.style.color,
                        (amount * 255. / 8.).round().min(255.) as u32,
                    );
                }
            }
        }
        Some(())
    }
}

/// 在椭圆上沿单位法线向内偏移 w，按扫描线反解参数，极扁椭圆的自交部分截在中轴。
fn inset(a: f64, b: f64, y: f64, w: f64) -> f64 {
    if y >= b - w || a <= w {
        return 0.;
    }
    let (mut lo, mut hi) = (0., 1.);
    let mut x = 0.;
    for _ in 0..20 {
        let sin: f64 = (lo + hi) * 0.5;
        let cos = (1. - sin * sin).sqrt();
        let (u, v) = (b * cos, a * sin);
        let scale = w / (u * u + v * v).sqrt();
        x = a * cos - scale * u;
        if b * sin - scale * v < y {
            lo = sin;
        } else {
            hi = sin;
        }
    }
    x.max(0.)
}

/// 访问圆笔头扫过的像素中心，快速斜划只扫描线段附近的窄带。
fn stroke_segment(
    tool: Tool,
    size: i32,
    tile: Area,
    a: (f64, f64),
    b: (f64, f64),
    visit: &mut impl FnMut(i32, i32, u32),
) {
    let radius = size as f64 / 2.;
    let pad = radius + 0.5;
    let top = tile.t.max((a.1.min(b.1) - pad).floor() as i32);
    let bottom = tile.b.min((a.1.max(b.1) + pad).ceil() as i32);
    for y in top..bottom {
        let py = y as f64 + 0.5;
        let x_at = |sy: f64| a.0 + ((sy - a.1) / (b.1 - a.1)).clamp(0., 1.) * (b.0 - a.0);
        let (s, t) = if a.1 == b.1 {
            (a.0, b.0)
        } else {
            (x_at(py - pad), x_at(py + pad))
        };
        let left = tile.l.max((s.min(t) - pad).floor() as i32);
        let right = tile.r.min((s.max(t) + pad).ceil() as i32);
        for x in left..right {
            let d = segment((x as f64 + 0.5, py), a, b);
            if tool == Mosaic {
                if d <= radius {
                    visit(x, y, 255);
                }
            } else if d < pad {
                visit(x, y, ((pad - d).min(1.) * 255.).round() as u32);
            }
        }
    }
}

fn stroke(m: &Mark, tile: Area, mut visit: impl FnMut(i32, i32, u32)) {
    let radius = m.style.size as f64 / 2.;
    if m.tool == Mosaic {
        let Some(mosaic) = &m.mosaic else {
            return;
        };
        let pad = radius.ceil() as i32 + 1;
        for chunk in &mosaic.chunks {
            let Some(bounds) = chunk.bounds else {
                continue;
            };
            if !Area::at(
                m.a.0 + bounds.l - pad,
                m.a.1 + bounds.t - pad,
                bounds.w() + pad * 2,
                bounds.h() + pad * 2,
            )
            .intersect(tile)
            .valid()
            {
                continue;
            }
            for &(from, to) in &chunk.segments {
                stroke_segment(
                    Mosaic,
                    m.style.size,
                    tile,
                    fp((m.a.0 + from.0, m.a.1 + from.1)),
                    fp((m.a.0 + to.0, m.a.1 + to.1)),
                    &mut visit,
                );
            }
        }
    } else {
        m.segments(|a, b| {
            stroke_segment(Pen, m.style.size, tile, a, b, &mut visit);
        });
    }
}

#[cfg(test)]
pub(super) fn mosaic_stroke_matches_path(m: &Mark, tile: Area) -> bool {
    let Some(length) = (tile.w() as usize).checked_mul(tile.h() as usize) else {
        return false;
    };
    let mut cached = vec![false; length];
    stroke(m, tile, |x, y, _| {
        cached[(y - tile.t) as usize * tile.w() as usize + (x - tile.l) as usize] = true;
    });
    let mut reference = vec![false; length];
    m.segments(|a, b| {
        let mut mark = |x: i32, y: i32, _| {
            reference[(y - tile.t) as usize * tile.w() as usize + (x - tile.l) as usize] = true;
        };
        stroke_segment(Mosaic, m.style.size, tile, a, b, &mut mark);
    });
    cached == reference
}

#[cfg(test)]
pub(super) fn mosaic_pixel_covered(m: &Mark, p: Pt) -> bool {
    let mut covered = false;
    stroke(m, Area::at(p.0, p.1, 1, 1), |_, _, _| covered = true);
    covered
}

/// 检查涂抹足迹是否至少覆盖一个真实屏幕像素。
pub(crate) fn covered(m: &Mark, r: Area, frames: &[Surface]) -> bool {
    frames.iter().any(|f| {
        let mut hit = false;
        stroke(m, r.intersect(f.area), |_, _, _| hit = true);
        hit
    })
}
fn mean(block: Area, frames: &[Surface]) -> Option<u32> {
    let mut sum = [0u32; 3];
    let mut n = 0;
    for y in block.t..block.b {
        for x in block.l..block.r {
            if let Some(c) = frames.iter().find_map(|f| f.pixel(x, y)) {
                for (i, s) in sum.iter_mut().enumerate() {
                    *s += (c >> (8 * i)) & 255;
                }
                n += 1;
            }
        }
    }
    if n == 0 {
        return None;
    }
    let [b, g, r] = sum.map(|s| (s + n / 2) / n);
    Some((r << 16) | (g << 8) | b)
}

/// 调用方先填入裁剪后的冻结像素。任一对象失败时返回 None，调用方必须丢弃整个输出。
pub(crate) fn compose(
    editor: &Editor,
    frames: &[Surface],
    area: Area,
    tile: Area,
    pixels: &mut [u32],
) -> Option<()> {
    if !tile.valid()
        || tile.intersect(area) != tile
        || pixels.len() != (tile.w() as usize).checked_mul(tile.h() as usize)?
    {
        return None;
    }
    let mut target = Canvas { tile, pixels };
    let mut blocks = HashMap::new();
    for m in editor.visible().filter(|m| m.tool == Mosaic) {
        stroke(m, tile, |x, y, _| {
            if !frames.iter().any(|f| f.area.has(x, y)) {
                return;
            }
            let key = (x & !15, y & !15);
            let c = blocks
                .entry(key)
                .or_insert_with(|| mean(Area::at(key.0, key.1, 16, 16).intersect(area), frames));
            if let Some(color) = *c {
                let i = target.index(x, y);
                target.pixels[i] = color;
            }
        });
    }
    for m in editor.visible() {
        let color = m.style.color;
        match m.tool {
            Rectangle => target.rectangle(m.bounds(), m.style.size, color),
            Oval | Arrow => target.shape(m)?,
            Pen => target.pen(m)?,
            Text => text::paint(m, area, tile, |x, y, a| target.mix(x, y, color, a))?,
            Mosaic => {}
        }
    }
    Some(())
}
