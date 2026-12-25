//! 工具栏的局部超采样与预乘透明度合成。缓存只含控件像素，始终与截图输出隔离。
use super::*;

const SS: i32 = 4;
// 控件使用固定调色板，保留此 RGB 值标识外轮廓以外的子像素。
const OUTSIDE: u32 = 0x010203;
const PAD: i32 = 21;

/// 顶向下 32 位 DIB 始终选入自己的 DC。
struct Dib {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    width: usize,
    len: usize,
}
impl Dib {
    fn new(w: i32, h: i32) -> Option<Self> {
        if w <= 0 || h <= 0 {
            return None;
        }
        let len = (w as usize).checked_mul(h as usize)?;
        if len > u32::MAX as usize / 4 {
            return None;
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            if dc.is_null() {
                return None;
            }
            let mut bits = null_mut();
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            let mut dib = Self {
                dc,
                bitmap,
                old: null_mut(),
                bits: bits.cast(),
                width: w as usize,
                len,
            };
            if bitmap.is_null() || bits.is_null() {
                return None;
            }
            dib.old = SelectObject(dc, bitmap);
            if dib.old.is_null() || SetBkMode(dc, TRANSPARENT as i32) == 0 {
                return None;
            }
            Some(dib)
        }
    }
    /// CPU 和 GDI 分段独占位图。取得切片前先完成当前线程所有批量绘图。
    fn pixels(&mut self) -> Option<&mut [u32]> {
        unsafe {
            if GdiFlush() == 0 {
                return None;
            }
            // 仅在 DIB 创建成功后可达，len 由同一位图的实际尺寸计算。
            Some(std::slice::from_raw_parts_mut(self.bits, self.len))
        }
    }
}
impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            if !self.old.is_null() {
                SelectObject(self.dc, self.old);
            }
            DeleteDC(self.dc);
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap);
            }
        }
    }
}

/// 每层只保留最近的显示状态。位置不在键中，同 DPI 拖动无需重新栅格化。
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Key {
    pub dpi: i32,
    pub size: Pt,
    pub content: Content,
    pub hover: Option<Action>,
}
struct Sprite {
    key: Key,
    image: Dib,
}
#[derive(Default)]
pub(super) struct Cache([Option<Sprite>; 4]);

impl Cache {
    /// dc 仅在本次绘制期间有效，按当前脏块裁剪，源和目标像素一一对应。
    pub(super) unsafe fn draw(&mut self, dc: HDC, tile: Area, area: Area, key: Key) {
        let (slot, radius) = match key.content {
            Content::Bar { .. } => (0, 10),
            Content::Panel(..) => (1, 8),
            Content::Menu(..) => (2, 9),
            Content::Notice(_) => (3, 5),
        };
        let pad = if slot == 3 { 0 } else { scale(key.dpi, PAD) };
        let origin = (area.l - pad, area.t - pad);
        let frame = Area::at(origin.0, origin.1, area.w() + 2 * pad, area.h() + 2 * pad);
        let part = tile.intersect(frame);
        if !part.valid() {
            return;
        }
        let entry = &mut self.0[slot];
        if entry.as_ref().is_none_or(|s| s.key != key) {
            *entry = render(key, pad, radius).map(|image| Sprite { key, image });
        }
        if let Some(sprite) = entry {
            if AlphaBlend(
                dc,
                part.l,
                part.t,
                part.w(),
                part.h(),
                sprite.image.dc,
                part.l - origin.0,
                part.t - origin.1,
                part.w(),
                part.h(),
                BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                },
            ) != 0
            {
                // 按钮图形先完成 AlphaBlend，操作文字再直接落到最终窗口 DC。
                let _ = vector::draw_action_labels(dc, key, (area.l, area.t), tile);
                return;
            }
        }
        // 低资源或目标 DC 不支持透明合成时，沿用同一套矢量路径直接绘制。
        if tile.intersect(area).valid() {
            let _ = vector::draw(dc, key, (area.l, area.t), 1, radius);
        }
    }
}

fn render(key: Key, pad: i32, radius: i32) -> Option<Dib> {
    let (w, h) = key.size;
    let mut high = Dib::new(w.checked_mul(SS)?, h.checked_mul(SS)?)?;
    high.pixels()?.fill(OUTSIDE);
    // 位图完全属于本次绘制，未持有跨 GDI 调用的像素切片。
    unsafe {
        vector::draw(high.dc, key, (0, 0), SS, radius)?;
    }
    let mut image = Dib::new(w + pad * 2, h + pad * 2)?;
    let stride = high.width;
    let dst_stride = image.width;
    let src = high.pixels()?;
    let dst = image.pixels()?;
    let unit = 96. / key.dpi as f32;
    for y in -pad..h + pad {
        for x in -pad..w + pad {
            let pixel = if (0..w).contains(&x) && (0..h).contains(&y) {
                let i = (y as usize * stride + x as usize) * SS as usize;
                downsample(&src[i..], stride)
            } else {
                0
            };
            let out = if pad == 0 || pixel >> 24 == 255 {
                pixel
            } else {
                let dx = (x.min(w - 1 - x) as f32 + 0.5) * unit;
                let top = (y as f32 + 0.5) * unit;
                let bottom = (h as f32 - y as f32 - 0.5) * unit;
                let distance = |dy: f32| {
                    let r = radius as f32;
                    let u = r - dx;
                    let v = r - (top - dy).min(bottom + dy);
                    if u > 0. && v > 0. {
                        (u * u + v * v).sqrt() - r
                    } else {
                        u.max(v) - r
                    }
                };
                // 用圆角轮廓的有符号距离采样两层柔边，避免为高斯模糊分配大尺寸中间图。
                let broad = 0.22 * falloff(distance(3.) / 6.);
                let close = 0.10 * falloff(distance(1.) / 1.4);
                let free = (255 - (pixel >> 24)) as f32;
                let tinted = broad * (1. - close) * free;
                let alpha = (tinted + close * free).round() as u32;
                let channel = |v: f32| (v * tinted / 255.).round() as u32;
                pixel + (alpha << 24) + (channel(15.) << 16) + (channel(34.) << 8) + channel(38.)
            };
            dst[(y + pad) as usize * dst_stride + (x + pad) as usize] = out;
        }
    }
    Some(image)
}

// 近似标准正态分布的右尾，三倍标准差以外透明度低于一个色阶。
fn falloff(x: f32) -> f32 {
    if x >= 3. {
        return 0.;
    }
    let t = (x * 0.5).clamp(-1., 1.);
    0.5 - t * (0.75 - 0.25 * t * t)
}

/// 每个输出像素独立平均 4 × 4 个样本。透明样本按零累加，RGB 已乘覆盖率。
fn downsample(src: &[u32], stride: usize) -> u32 {
    let (mut rb, mut g, mut n) = (0u32, 0u32, 0u32);
    for y in 0..SS as usize {
        for &pixel in &src[y * stride..y * stride + SS as usize] {
            if pixel & 0xffffff != OUTSIDE {
                rb += pixel & 0xff00ff;
                g += pixel & 0xff00;
                n += 1;
            }
        }
    }
    (((255 * n + 8) / 16) << 24)
        | (((rb + 0x080008) / 16) & 0xff00ff)
        | (((g + 0x800) / 16) & 0xff00)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_produces_premultiplied_channels() {
        let mut samples = [OUTSIDE; 16];
        assert_eq!(downsample(&samples, 4), 0);
        samples[..8].fill(0xffffff);
        assert_eq!(downsample(&samples, 4), 0x80808080);
        samples[8..].fill(0xff3b30);
        assert_eq!(downsample(&samples, 4), 0xffff9d98);
    }

    fn key(dpi: i32) -> Key {
        Key {
            dpi,
            size: (scale(dpi, 544), scale(dpi, 52)),
            content: Content::Bar {
                active: None,
                undo: true,
                clear: true,
            },
            hover: None,
        }
    }

    #[test]
    fn antialiased_icons_and_shadow_at_each_dpi() {
        for dpi in [96, 120, 144, 192] {
            let k = key(dpi);
            let s = |v| scale(dpi, v);
            let pad = s(PAD);
            let mut dib = render(k, pad, 10).unwrap();
            let stride = dib.width;
            let data = dib.pixels().unwrap();
            let pixel = |x: i32, y: i32| data[(y + pad) as usize * stride + (x + pad) as usize];
            // 椭圆边缘必须有介于描边和底色之间的覆盖率，内部保持纯白。
            assert_eq!(pixel(s(98), s(26)), 0xffffffff);
            assert!((s(16)..s(37)).any(|y| (s(86)..s(111)).any(|x| {
                let p = pixel(x, y);
                p >> 24 == 255 && (0x35..0xf0).contains(&(p & 255))
            })));
            let alpha = |y| pixel(s(98), s(y)) >> 24;
            assert!(alpha(53) > alpha(59) && alpha(59) > 0);
            assert!(alpha(54) > alpha(-2));
            assert_eq!(alpha(71), 0);
            for &p in data.iter() {
                for shift in [0, 8, 16] {
                    assert!((p >> shift) & 255 <= p >> 24);
                }
            }
        }
    }

    #[test]
    fn tiles_and_translation_reuse_pixels_without_seams() {
        let mut t = Toolbar {
            position: Some((50, 60)),
            ..Default::default()
        };
        let mut e = Editor::default();
        e.active = Some(Pen);
        t.toggle(Color, &e);
        let screen = Area::at(0, 0, 1280, 800);
        let mut dst = Dib::new(640, 300).unwrap();
        let mut paint = |t: &Toolbar, split: bool| {
            let layout = Layout::new(screen, 96, Area::at(0, 0, 200, 20), t, &e);
            let (x, y) = t.position.unwrap();
            let clip = Area::at(x - 50, y - 60, 640, 300);
            dst.pixels().unwrap().fill(0x4580ae);
            unsafe {
                assert_ne!(SetWindowOrgEx(dst.dc, clip.l, clip.t, null_mut()), 0);
                if split {
                    for (l, r) in [(0, 175), (175, 210), (210, 640)] {
                        layout.draw(
                            dst.dc,
                            t,
                            &e,
                            None,
                            Area::at(clip.l + l, clip.t, r - l, 300),
                        );
                    }
                } else {
                    layout.draw(dst.dc, t, &e, None, clip);
                }
            }
            dst.pixels().unwrap().to_vec()
        };
        let original = paint(&t, false);
        let handle = |i: usize| t.cache.borrow().0[i].as_ref().unwrap().image.bitmap;
        let ids = [handle(0), handle(1), handle(2)];
        assert!(original.iter().any(|v| v & 0xffffff == 0x06ab60));
        t.position = Some((360, 75));
        let shifted = paint(&t, true);
        assert!(original == shifted);
        assert_eq!(ids, [handle(0), handle(1), handle(2)]);
        t.menu = Some((Color, 1));
        let changed = paint(&t, false);
        assert!(original != changed);
        assert_eq!(ids[..2], [handle(0), handle(1)]);
        assert_ne!(ids[2], handle(2));
    }
}

/// GDI 计数是进程级的，单独启动同一测试避免与其他窗口测试相互干扰。
#[test]
fn toolbar_session_releases_gdi_objects() {
    const CHILD: &str = "SNIPKIT_TOOLBAR_TEST";
    if std::env::var_os(CHILD).is_none() {
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "toolbar::raster::toolbar_session_releases_gdi_objects",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(result.success());
        return;
    }
    let mut dst = Dib::new(720, 460).unwrap();
    dst.pixels().unwrap().fill(0x394559);
    let screen = Area::at(0, 0, 1920, 1080);
    let tile = Area::at(0, 0, 720, 460);
    let count = || unsafe {
        GdiFlush();
        GetGuiResources(GetCurrentProcess(), 0)
    };
    let mut baseline = 0;
    let mut timings = vec![];
    for i in 0..if cfg!(debug_assertions) { 4 } else { 51 } {
        {
            let mut t = Toolbar {
                position: Some((48, 68)),
                ..Default::default()
            };
            let mut e = Editor::default();
            e.active = Some(Text);
            t.toggle(Size, &e);
            let l = Layout::new(screen, 96, Area::at(0, 0, 500, 10), &t, &e);
            let start = std::time::Instant::now();
            unsafe {
                l.draw(dst.dc, &t, &e, None, tile);
                GdiFlush();
            }
            if i > 0 {
                timings.push(start.elapsed());
            }
            assert!(t.cache.borrow().0[..3].iter().all(Option::is_some));
            t.menu = None;
            t.tooltip = true;
            t.hover = Some(Pick(Arrow));
            let l = Layout::new(screen, 96, screen, &t, &e);
            unsafe {
                l.draw(dst.dc, &t, &e, None, tile);
            }
            assert!(t.cache.borrow().0[3].is_some());
        }
        if i == 0 {
            baseline = count();
            assert!(baseline > 0);
        }
        assert_eq!(count(), baseline);
    }
    if timings.len() == 50 {
        timings.sort_unstable();
        println!("合成画布 1920 × 1080，100% 缩放，主栏、文字属性及字号菜单首次绘制 50 次 P95 = {:?}，每次释放后 GDI 对象数 = {}",timings[47],baseline);
    }
}
