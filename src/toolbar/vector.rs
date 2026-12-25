//! 工具栏矢量绘制。路径坐标、笔宽和文字基线均为 DIP，在提交到目标 DC 前只取整一次。
use super::*;
use raster::Key;

const INK: u32 = 0x272e33;
const GREEN: u32 = 0x06ab60;
const ACTIVE: u32 = 0xe7f8ee;
const HOVER: u32 = 0xecf0f2;
const FIELD: u32 = 0xf4f6f7;
const GRAY: u32 = 0x667078;
type Point = (f32, f32);

/// 每段坐标相对于图标中心；三次曲线保留圆形转角的切线。
enum Segment {
    Line(f32, f32),
    Curve(Point, Point, Point),
}
use Segment::*;

/// 临时选入的自有画笔或字体必须先恢复再销毁。
struct Selected {
    dc: HDC,
    old: HGDIOBJ,
    object: HGDIOBJ,
}
impl Selected {
    unsafe fn new(dc: HDC, object: HGDIOBJ) -> Option<Self> {
        if object.is_null() {
            return None;
        }
        let old = SelectObject(dc, object);
        if old.is_null() {
            DeleteObject(object);
            return None;
        }
        Some(Self { dc, old, object })
    }
}
impl Drop for Selected {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.object);
        }
    }
}

struct Canvas {
    dc: HDC,
    origin: Pt,
    unit: f32,
    action_text: bool,
}
impl Canvas {
    fn px(&self, v: f32) -> i32 {
        (v * self.unit).round() as i32
    }
    fn point(&self, x: f32, y: f32) -> POINT {
        POINT {
            x: self.origin.0 + self.px(x),
            y: self.origin.1 + self.px(y),
        }
    }
    fn rounded(&self, a: Area, r: f32, c: u32) -> Option<()> {
        let p = self.point(a.l as f32, a.t as f32);
        let q = self.point(a.r as f32, a.b as f32);
        self.box_pixels(p, q, r, c)
    }
    fn box_pixels(&self, p: POINT, q: POINT, r: f32, c: u32) -> Option<()> {
        let d = self.px(r * 2.).max(1);
        unsafe {
            (SetDCBrushColor(self.dc, color(c)) != CLR_INVALID
                && RoundRect(self.dc, p.x, p.y, q.x, q.y, d, d) != 0)
                .then_some(())
        }
    }
    fn oval(&self, (x, y): Point, w: f32, h: f32, c: u32) -> Option<()> {
        let p = self.point(x - w, y - h);
        let q = self.point(x + w, y + h);
        unsafe {
            (SetDCBrushColor(self.dc, color(c)) != CLR_INVALID
                && Ellipse(self.dc, p.x, p.y, q.x, q.y) != 0)
                .then_some(())
        }
    }
    fn dot(&self, p: Point, r: f32, c: u32) -> Option<()> {
        self.oval(p, r, r, c)
    }
    fn path(
        &self,
        (x, y): Point,
        c: u32,
        width: f32,
        start: Point,
        segments: &[Segment],
    ) -> Option<()> {
        let at = |(u, v): Point| self.point(x + u, y + v);
        unsafe {
            let _pen = Selected::new(
                self.dc,
                CreatePen(PS_SOLID, self.px(width).max(1), color(c)),
            )?;
            let p = at(start);
            if MoveToEx(self.dc, p.x, p.y, null_mut()) == 0 {
                return None;
            }
            for segment in segments {
                let ok = match *segment {
                    Line(u, v) => {
                        let p = at((u, v));
                        LineTo(self.dc, p.x, p.y)
                    }
                    Curve(a, b, end) => PolyBezierTo(self.dc, [at(a), at(b), at(end)].as_ptr(), 3),
                };
                if ok == 0 {
                    return None;
                }
            }
        }
        Some(())
    }
    fn tick(&self, p: Point, s: f32, c: u32) -> Option<()> {
        self.path(
            p,
            c,
            2.4 * s,
            (-9. * s, 0.),
            &[Line(-3. * s, 6. * s), Line(9. * s, -7. * s)],
        )
    }
    fn label(&self, (x, y): Point, value: &str, size: f32, c: u32, bold: bool) -> Option<()> {
        let p = self.point(x, y);
        let face = if value == "B" {
            "Segoe UI"
        } else {
            "Microsoft YaHei UI"
        };
        unsafe {
            // 超采样缓存用灰度抗锯齿，直接画到最终不透明画布时用 ClearType 保持字形锐度。
            let _font = Selected::new(
                self.dc,
                CreateFontW(
                    -self.px(size),
                    0,
                    0,
                    0,
                    if bold { 700 } else { 400 },
                    0,
                    0,
                    0,
                    1,
                    0,
                    0,
                    if self.action_text {
                        CLEARTYPE_QUALITY as u32
                    } else {
                        ANTIALIASED_QUALITY as u32
                    },
                    0,
                    wide(face).as_ptr(),
                ),
            )?;
            let text = wide(value);
            (SetTextColor(self.dc, color(c)) != CLR_INVALID
                && TextOutW(self.dc, p.x, p.y, text.as_ptr(), (text.len() - 1) as i32) != 0)
                .then_some(())
        }
    }

    fn button(&self, action: Action, r: Area, on: bool, hover: bool, enabled: bool) -> Option<()> {
        let c = if !enabled {
            0xbec5c8
        } else if on {
            GREEN
        } else {
            INK
        };
        let bg = if action == Copy {
            if hover {
                0x008f52
            } else {
                GREEN
            }
        } else if on {
            ACTIVE
        } else if enabled && hover {
            HOVER
        } else {
            WHITE
        };
        if bg != WHITE {
            self.rounded(r, 6., bg)?;
        }
        let (x, y) = ((r.l + r.r) as f32 / 2., (r.t + r.b) as f32 / 2.);
        let p = (x, y);
        let line = |w, start, parts: &[Segment]| self.path(p, c, w, start, parts);
        match action {
            Grip => {
                for dx in [-3., 3.] {
                    for dy in [-6., 0., 6.] {
                        self.dot((x + dx, y + dy), 1.55, 0x9ba4a7)?;
                    }
                }
            }
            Pick(Tool::Rectangle) => {
                self.rounded(Area::at(x as i32 - 11, y as i32 - 9, 22, 18), 2.6, c)?;
                self.rounded(Area::at(x as i32 - 9, y as i32 - 7, 18, 14), 0.6, bg)?;
            }
            Pick(Oval) => {
                self.oval(p, 11.6, 9.4, c)?;
                self.oval(p, 9.6, 7.4, bg)?;
            }
            Pick(Arrow) => {
                line(2.2, (-9., 9.), &[Line(8., -8.), Line(-4., -8.)])?;
                line(2.2, (8., -8.), &[Line(8., 4.)])?;
            }
            Pick(Pen) => {
                line(
                    1.8,
                    (-9., 9.),
                    &[
                        Line(-8., 4.),
                        Line(5., -9.),
                        Curve((6.33, -10.33), (7.67, -10.33), (9., -9.)),
                        Curve((10.33, -7.67), (10.33, -6.33), (9., -5.)),
                        Line(-4., 8.),
                        Line(-9., 9.),
                    ],
                )?;
                line(1.8, (2., -6.), &[Line(6., -2.)])?;
                line(1.8, (-8., 4.), &[Line(-4., 8.)])?;
            }
            Pick(Text) => {
                line(
                    2.1,
                    (-9., -6.),
                    &[Line(-9., -9.), Line(9., -9.), Line(9., -6.)],
                )?;
                line(2.1, (0., -9.), &[Line(0., 9.)])?;
                line(2.1, (-4., 9.), &[Line(4., 9.)])?;
            }
            Pick(Mosaic) => {
                for i in 0..9 {
                    let (a, b) = (x + (i % 3 * 7 - 10) as f32, y + (i / 3 * 7 - 10) as f32);
                    self.box_pixels(
                        self.point(a, b),
                        self.point(a + 5.55, b + 5.55),
                        0.6,
                        if i % 2 == 0 { c } else { 0xa4adb2 },
                    )?;
                }
            }
            Undo => {
                line(2., (-4., -10.), &[Line(-10., -4.), Line(-4., 2.)])?;
                line(
                    2.,
                    (-9., -4.),
                    &[
                        Line(2., -4.),
                        Curve((5.59, -4.), (8.5, -1.09), (8.5, 2.5)),
                        Curve((8.5, 6.09), (5.59, 9.), (2., 9.)),
                        Line(-5., 9.),
                    ],
                )?;
            }
            Clear => {
                line(1.8, (-10., -6.), &[Line(10., -6.)])?;
                line(
                    1.8,
                    (-4., -6.),
                    &[Line(-4., -9.), Line(4., -9.), Line(4., -6.)],
                )?;
                line(
                    1.8,
                    (-8., -6.),
                    &[
                        Line(-7., 8.),
                        Curve((-7., 9.33), (-6.33, 10.), (-5., 10.)),
                        Line(5., 10.),
                        Curve((6.33, 10.), (7., 9.33), (7., 8.)),
                        Line(8., -6.),
                    ],
                )?;
                for dx in [-2.7, 2.7] {
                    line(1.8, (dx, -2.), &[Line(dx, 6.)])?;
                }
            }
            Cancel => {
                line(1.7, (-24., -6.), &[Line(-12., 6.)])?;
                line(1.7, (-24., 6.), &[Line(-12., -6.)])?;
                if self.action_text {
                    self.label((x + 14., y + 5.5), "取消", 15., INK, false)?;
                }
            }
            Copy => {
                self.tick((x - 18., y), 0.74, WHITE)?;
                if self.action_text {
                    self.label((x + 10., y + 5.5), "复制", 15., WHITE, true)?;
                }
            }
            _ => {}
        }
        Some(())
    }

    fn size(&self, tool: Tool, r: Area, size: i32) -> Option<()> {
        let (x, y) = (r.l as f32, (r.t + r.b) as f32 / 2.);
        if tool == Text {
            self.label((x + 20., y + 5.), &size.to_string(), 14., INK, false)
        } else {
            if tool == Mosaic {
                self.dot((x + 22., y), size as f32 / 5.6, INK)?;
            } else {
                self.path((x + 22., y), INK, size as f32, (-9., 0.), &[Line(9., 0.)])?;
            }
            self.label((x + 64., y + 5.), &format!("{size} px"), 14., INK, false)
        }
    }
    fn panel(
        &self,
        tool: Tool,
        style: Style,
        open: Option<Action>,
        hover: Option<Action>,
    ) -> Option<()> {
        if tool == Text {
            self.label((85., 27.), "宋体", 14., INK, false)?;
        }
        for action in [Color, Size, Bold] {
            let Some(a) = field(tool, action) else {
                continue;
            };
            let active = open == Some(action) || action == Bold && style.bold;
            let bg = if active {
                ACTIVE
            } else if hover == Some(action) {
                HOVER
            } else if action == Bold {
                WHITE
            } else {
                FIELD
            };
            self.rounded(a, 5., bg)?;
            match action {
                Color => self.swatch((a.l as f32 + 15., 22.), 8., style.color)?,
                Size => self.size(tool, a, style.size)?,
                Bold => {
                    self.label(
                        (204., 28.),
                        "B",
                        18.,
                        if active { GREEN } else { INK },
                        true,
                    )?;
                    continue;
                }
                _ => continue,
            }
            let h = if active { -2. } else { 2. };
            self.path(
                (a.r as f32 - 12., 22.),
                if active { GREEN } else { GRAY },
                1.6,
                (-4., -h),
                &[Line(0., h), Line(4., -h)],
            )?;
        }
        Some(())
    }
    fn swatch(&self, p: Point, r: f32, c: u32) -> Option<()> {
        if c == WHITE {
            self.dot(p, r + 0.5, 0xcdd3d5)?;
            self.dot(p, r - 0.5, WHITE)
        } else {
            self.dot(p, r, c)
        }
    }
    fn menu(&self, tool: Tool, style: Style, kind: Action, index: usize) -> Option<()> {
        if kind == Color {
            for (i, &c) in COLORS.iter().enumerate() {
                let a = option_area(true, i);
                let p = ((a.l + a.r) as f32 / 2., (a.t + a.b) as f32 / 2.);
                if index == i {
                    self.dot(p, 13.75, if c == WHITE { GRAY } else { c })?;
                    self.dot(p, 12.25, WHITE)?;
                }
                self.swatch(p, 10., c)?;
                if style.color == c {
                    self.tick(
                        p,
                        0.55,
                        if c == WHITE || c == 0xffcc00 {
                            INK
                        } else {
                            WHITE
                        },
                    )?;
                }
            }
        } else {
            for (i, &size) in tool.sizes().iter().enumerate() {
                let a = option_area(false, i);
                if index == i {
                    self.rounded(
                        Area {
                            t: a.t + 1,
                            b: a.b - 1,
                            ..a
                        },
                        5.,
                        ACTIVE,
                    )?;
                }
                self.size(tool, a, size)?;
                if size == style.size {
                    self.tick((107., a.t as f32 + 16.), 0.61, GREEN)?;
                }
            }
        }
        Some(())
    }
}

/// 调用方提供有效目标 DC，origin 为控件左上角的逻辑坐标，factor 为每轴采样倍率。
pub(super) unsafe fn draw(dc: HDC, key: Key, origin: Pt, factor: i32, radius: i32) -> Option<()> {
    let saved = SaveDC(dc);
    if saved == 0 {
        return None;
    }
    let result = (|| {
        if SelectObject(dc, GetStockObject(NULL_PEN)).is_null()
            || SelectObject(dc, GetStockObject(DC_BRUSH)).is_null()
            || SetTextAlign(dc, TA_BASELINE | TA_CENTER) == GDI_ERROR as u32
            || SetBkMode(dc, TRANSPARENT as i32) == 0
        {
            return None;
        }
        let canvas = Canvas {
            dc,
            origin,
            unit: key.dpi as f32 * factor as f32 / 96.,
            action_text: factor == 1,
        };
        let (w, h) = key.size;
        let bg = if matches!(key.content, Content::Notice(_)) {
            0x1c2327
        } else {
            WHITE
        };
        canvas.box_pixels(
            POINT {
                x: origin.0,
                y: origin.1,
            },
            POINT {
                x: origin.0 + w * factor,
                y: origin.1 + h * factor,
            },
            radius as f32,
            bg,
        )?;
        match key.content {
            Content::Bar {
                active,
                undo,
                clear,
            } => {
                for x in [32, 293, 391] {
                    let left = canvas.px(x as f32) - canvas.px(1.) / 2;
                    let r = Area::at(
                        origin.0 + left,
                        origin.1 + canvas.px(14.),
                        canvas.px(1.).max(1),
                        canvas.px(24.),
                    );
                    if SetDCBrushColor(dc, color(0xdce1e3)) == CLR_INVALID
                        || FillRect(dc, &rect(r), GetStockObject(DC_BRUSH)) == 0
                    {
                        return None;
                    }
                }
                let mut ok = Some(());
                bar_buttons(|action, r| {
                    let enabled = match action {
                        Undo => undo,
                        Clear => clear,
                        _ => true,
                    };
                    let on = matches!(action, Pick(t) if active == Some(t));
                    ok = ok.and_then(|_| {
                        canvas.button(action, r, on, key.hover == Some(action), enabled)
                    });
                });
                ok
            }
            Content::Panel(tool, style, menu) => canvas.panel(tool, style, menu, key.hover),
            Content::Menu(tool, style, kind, i) => canvas.menu(tool, style, kind, i),
            Content::Notice(msg) => canvas.label(
                (w as f32 * 48. / key.dpi as f32, 21.),
                msg,
                13.,
                WHITE,
                false,
            ),
        }
    })();
    if RestoreDC(dc, saved) == 0 {
        return None;
    }
    result
}

/// 在按钮背景完成超采样合成后，以目标像素尺寸绘制操作文字。
pub(super) unsafe fn draw_action_labels(dc: HDC, key: Key, origin: Pt, clip: Area) -> Option<()> {
    if !matches!(key.content, Content::Bar { .. }) {
        return Some(());
    }
    let saved = SaveDC(dc);
    if saved == 0 {
        return None;
    }
    let result = (|| {
        if IntersectClipRect(dc, clip.l, clip.t, clip.r, clip.b) == ERROR as i32
            || SetTextAlign(dc, TA_BASELINE | TA_CENTER) == GDI_ERROR as u32
            || SetBkMode(dc, TRANSPARENT as i32) == 0
        {
            return None;
        }
        let canvas = Canvas {
            dc,
            origin,
            unit: key.dpi as f32 / 96.,
            action_text: true,
        };
        let mut ok = Some(());
        bar_buttons(|action, r| {
            if !matches!(action, Cancel | Copy) {
                return;
            }
            let (x, y) = ((r.l + r.r) as f32 / 2., (r.t + r.b) as f32 / 2.);
            ok = ok.and_then(|_| match action {
                Cancel => canvas.label((x + 14., y + 5.5), "取消", 15., INK, false),
                Copy => canvas.label((x + 10., y + 5.5), "复制", 15., WHITE, true),
                _ => Some(()),
            });
        });
        ok
    })();
    let restored = RestoreDC(dc, saved) != 0;
    result.filter(|_| restored)
}
