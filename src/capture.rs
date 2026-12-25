//! 仅在截图会话期间持有桌面原图，剪贴板接收独立的裁剪结果。
use super::*;
use selection::Area;
use std::mem::size_of;

/// 一台显示器的顶向下 32 位位图及其设备上下文。
pub(crate) struct Surface {
    /// 相对于虚拟桌面左上角的物理像素范围。
    pub area: Area,
    /// 只在本会话中使用的源设备上下文。
    pub dc: HDC,
    /// 本对象拥有的截图位图。
    bitmap: HBITMAP,
    /// 释放位图前必须恢复的系统对象。
    old: HGDIOBJ,
    /// DIB 首行的地址，有效期与位图相同。
    pixels: *const u32,
}
impl Surface {
    /// 只读取冻结时已完成 GDI 同步的真实像素，间隙没有采样值。
    pub(crate) fn pixel(&self, x: i32, y: i32) -> Option<u32> {
        let a = self.area;
        if !a.has(x, y) {
            return None;
        }
        let i = (y - a.t) as usize * a.w() as usize + (x - a.l) as usize;
        // 坐标在当前顶向下 32 位 DIB 内，借用期不超过位图寿命。
        Some(unsafe { *self.pixels.add(i) })
    }
}
impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

pub(crate) fn header(a: Area) -> BITMAPINFOHEADER {
    BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: a.w(),
        biHeight: -a.h(),
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        ..Default::default()
    }
}

unsafe fn surface(display: HDC, a: Area, x: i32, y: i32) -> Option<Surface> {
    let info = BITMAPINFO {
        bmiHeader: header(a),
        ..Default::default()
    };
    let dc = CreateCompatibleDC(display);
    if dc.is_null() {
        return None;
    }
    let mut pixels = null_mut();
    let bitmap = CreateDIBSection(display, &info, DIB_RGB_COLORS, &mut pixels, null_mut(), 0);
    if bitmap.is_null() {
        DeleteDC(dc);
        return None;
    }
    let old = SelectObject(dc, bitmap);
    let result = Surface {
        area: a,
        dc,
        bitmap,
        old,
        pixels: pixels.cast(),
    };
    if old.is_null()
        || pixels.is_null()
        || BitBlt(dc, 0, 0, a.w(), a.h(), display, x, y, SRCCOPY | CAPTUREBLT) == 0
    {
        return None;
    }
    Some(result)
}

unsafe extern "system" fn monitor(_: HMONITOR, _: HDC, rect: *mut RECT, data: LPARAM) -> i32 {
    let r = *rect;
    (*(data as *mut Vec<Area>)).push(Area {
        l: r.left,
        t: r.top,
        r: r.right,
        b: r.bottom,
    });
    1
}

/// 先完成所有屏幕采集再显示遮罩，跨屏时不会捕获工具自身。
pub(crate) unsafe fn desktop(bounds: Area) -> Option<Vec<Surface>> {
    let mut screens: Vec<Area> = Vec::new();
    if EnumDisplayMonitors(
        null_mut(),
        null(),
        Some(monitor),
        &mut screens as *mut _ as isize,
    ) == 0
        || screens.is_empty()
    {
        return None;
    }
    let display = GetDC(null_mut());
    if display.is_null() {
        return None;
    }
    let frames = screens
        .into_iter()
        .map(|a| surface(display, a.shift(-bounds.l, -bounds.t), a.l, a.t))
        .collect();
    GdiFlush();
    ReleaseDC(null_mut(), display);
    frames
}

/// 未转交给系统的可移动内存，失败路径由 Drop 回收。
struct Pending(HGLOBAL);
impl Drop for Pending {
    fn drop(&mut self) {
        unsafe {
            GlobalFree(self.0);
        }
    }
}

fn buffer_size(a: Area) -> Option<usize> {
    if !a.valid() {
        return None;
    }
    (a.w() as usize)
        .checked_mul(a.h() as usize)?
        .checked_mul(4)?
        .checked_add(size_of::<BITMAPINFOHEADER>())
        .filter(|n| *n <= u32::MAX as usize)
}

unsafe fn crop(
    frames: &[Surface],
    a: Area,
    editor: Option<&annotation::Editor>,
) -> Option<Pending> {
    prepare(frames, a, |pixels| {
        editor.is_none_or(|e| annotation::render::compose(e, frames, a, a, pixels).is_some())
    })
}

/// 只有全部像素准备完成的内存块可以交给剪贴板。
unsafe fn prepare(
    frames: &[Surface],
    a: Area,
    compose: impl FnOnce(&mut [u32]) -> bool,
) -> Option<Pending> {
    if !frames.iter().any(|s| a.intersect(s.area).valid()) {
        return None;
    }
    // 显示器排列产生的空洞没有源像素，初始化为黑色。
    let block = Pending(GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, buffer_size(a)?));
    if block.0.is_null() {
        return None;
    }
    let base = GlobalLock(block.0).cast::<BITMAPINFOHEADER>();
    if base.is_null() {
        return None;
    }
    base.write(header(a));
    let dst = base.add(1).cast::<u32>();
    // 分配大小已由 buffer_size 检查。锁定期间独占头部之后的像素区。
    let pixels = std::slice::from_raw_parts_mut(dst, a.w() as usize * a.h() as usize);
    read_region(frames, a, pixels);
    let ready = compose(pixels);
    GlobalUnlock(block.0);
    ready.then_some(block)
}

/// 从各屏冻结图填充目标块，间隙由调用方预先置黑。
pub(crate) fn read_region(frames: &[Surface], a: Area, pixels: &mut [u32]) {
    if !a.valid() || pixels.len() != a.w() as usize * a.h() as usize {
        return;
    }
    for frame in frames {
        let src = frame.area;
        let cut = a.intersect(src);
        if !cut.valid() {
            continue;
        }
        for y in cut.t..cut.b {
            let i = (y - src.t) as usize * src.w() as usize + (cut.l - src.l) as usize;
            let j = (y - a.t) as usize * a.w() as usize + (cut.l - a.l) as usize;
            // 每一行的交集均在源 DIB 和已检查的独立输出切片内。
            unsafe {
                std::ptr::copy_nonoverlapping(
                    frame.pixels.add(i),
                    pixels.as_mut_ptr().add(j),
                    cut.w() as usize,
                );
            }
        }
    }
}

/// 确认时一次性移交 CF_DIB，重试时保留原选区。
pub(crate) unsafe fn copy(
    owner: HWND,
    frames: &[Surface],
    a: Area,
    editor: Option<&annotation::Editor>,
) -> Result<(), &'static str> {
    const CF_DIB: u32 = 8;
    publish(
        crop(frames, a, editor),
        || OpenClipboard(owner) != 0,
        || EmptyClipboard() != 0,
        |h| !SetClipboardData(CF_DIB, h).is_null(),
        || {
            CloseClipboard();
        },
    )
}

/// 系统调用由调用方提供，便于在不访问交互桌面剪贴板的情况下验证故障和所有权转交。
fn publish(
    data: Option<Pending>,
    mut open: impl FnMut() -> bool,
    empty: impl FnOnce() -> bool,
    write: impl FnOnce(HGLOBAL) -> bool,
    close: impl FnOnce(),
) -> Result<(), &'static str> {
    let data = data.ok_or("无法创建或合成图片，请重试")?;
    let mut opened = false;
    for i in 0..=6 {
        if open() {
            opened = true;
            break;
        }
        if i != 6 {
            std::thread::sleep(std::time::Duration::from_millis(35))
        }
    }
    if !opened {
        return Err("剪贴板正忙，请重试");
    }
    let result = if !empty() {
        Err("无法访问剪贴板，请重试")
    } else if !write(data.0) {
        Err("写入失败，原内容可能已丢失，请重试")
    } else {
        std::mem::forget(data);
        Ok(())
    };
    close();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::StationsAndDesktops::*;

    /// 用两个合成显示器验证实际 GDI 像素、拼接空隙和资源回收。
    #[test]
    fn synthetic_desktop() {
        verify_pixels(false)
    }

    /// 只在独立进程中新建非交互窗口站，确保测试绝不改写用户剪贴板。
    #[test]
    #[ignore = "依赖 Windows 创建私有窗口站的权限，单独运行"]
    fn isolated_clipboard() {
        verify_pixels(true)
    }
    fn verify_pixels(clipboard: bool) {
        const CHILD: &str = "SNIPKIT_CLIPBOARD_TEST_PID";
        if std::env::var(CHILD).is_err() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    if clipboard {
                        "capture::tests::isolated_clipboard"
                    } else {
                        "capture::tests::synthetic_desktop"
                    },
                    "--include-ignored",
                    "--nocapture",
                ])
                .env(CHILD, std::process::id().to_string())
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        unsafe {
            if clipboard {
                let name = wide(&format!("SnipKitTest{}", std::process::id()));
                let station = CreateWindowStationW(name.as_ptr(), 0, 0x00000006, null());
                assert!(
                    !station.is_null(),
                    "窗口站创建失败 {:?}",
                    std::io::Error::last_os_error()
                );
                assert_ne!(SetProcessWindowStation(station), 0);
                let desktop = CreateDesktopW(name.as_ptr(), null(), null(), 0, 0x02000000, null());
                assert!(!desktop.is_null());
                assert_ne!(SetThreadDesktop(desktop), 0);
            }
            let hwnd = CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                null(),
                WS_POPUP,
                0,
                0,
                40,
                40,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            );
            assert!(!hwnd.is_null());
            let dc = CreateCompatibleDC(null_mut());
            let bmp = CreateBitmap(4, 2, 1, 32, null());
            let old = SelectObject(dc, bmp);
            assert!(!old.is_null());
            for y in 0..2 {
                for x in 0..4 {
                    SetPixel(dc, x, y, (x + 4 * y + 1) as u32);
                }
            }
            let mut baseline = 0;
            for i in 0..=1000 {
                let frames = [
                    surface(dc, Area::at(0, 0, 2, 2), 0, 0).unwrap(),
                    surface(dc, Area::at(3, 0, 2, 2), 2, 0).unwrap(),
                ];
                GdiFlush();
                assert!(crop(&frames, Area::at(2, 0, 1, 2), None).is_none());
                let a = Area::at(1, 0, 3, 2);
                if clipboard {
                    copy(hwnd, &frames, a, None).unwrap();
                } else {
                    let data = crop(&frames, a, None).unwrap();
                    check_data(data.0);
                }
                drop(frames);
                if i == 0 {
                    baseline = GetGuiResources(GetCurrentProcess(), 0);
                }
            }
            assert_eq!(baseline, GetGuiResources(GetCurrentProcess(), 0));
            if clipboard {
                assert_ne!(OpenClipboard(hwnd), 0);
                check_data(GetClipboardData(8));
                CloseClipboard();
            }
            SelectObject(dc, old);
            DeleteObject(bmp);
            DeleteDC(dc);
            DestroyWindow(hwnd);
        }
    }
    unsafe fn check_data(data: HGLOBAL) {
        let ptr = GlobalLock(data).cast::<BITMAPINFOHEADER>();
        assert!(!ptr.is_null());
        assert_eq!(((*ptr).biWidth, (*ptr).biHeight), (3, -2));
        let pixels = std::slice::from_raw_parts(ptr.add(1).cast::<u32>(), 6);
        assert_eq!(
            pixels.iter().map(|p| (p >> 16) & 255).collect::<Vec<_>>(),
            [2, 0, 3, 6, 0, 7]
        );
        GlobalUnlock(data);
    }
    #[test]
    fn dib_size() {
        assert_eq!(buffer_size(Area::at(0, 0, 1920, 1080)), Some(8294440));
        assert_eq!(buffer_size(Area::default()), None);
        assert_eq!(buffer_size(Area::at(0, 0, 80000, 80000)), None);
    }
}

#[cfg(test)]
mod annotated_tests {
    use super::*;
    use annotation::{render, Editor, Property, Pt, Tool};
    /// 只用内存位图构建合成屏幕，绝不读取桌面。
    fn screen(a: Area, paint: impl Fn(i32, i32) -> u32) -> Surface {
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            let bitmap = CreateBitmap(a.w(), a.h(), 1, 32, null());
            let old = SelectObject(dc, bitmap);
            assert!(!old.is_null());
            let frame = surface(dc, a, 0, 0).unwrap();
            GdiFlush();
            SelectObject(dc, old);
            DeleteObject(bitmap);
            DeleteDC(dc);
            let pixels = std::slice::from_raw_parts_mut(
                frame.pixels.cast_mut(),
                a.w() as usize * a.h() as usize,
            );
            for y in a.t..a.b {
                for x in a.l..a.r {
                    pixels[((y - a.t) * a.w() + x - a.l) as usize] = paint(x, y);
                }
            }
            frame
        }
    }
    fn draw(e: &mut Editor, t: Tool, r: Area, a: Pt, b: Pt, size: i32) {
        e.selected = None;
        e.active = Some(t);
        e.change(Property::Size(size));
        e.begin(a, (4, 4));
        e.track(b, r);
        e.finish(|_| true);
    }
    fn pixels(frames: &[Surface], r: Area, e: &Editor) -> Vec<u32> {
        unsafe {
            let data = crop(frames, r, Some(e)).unwrap();
            let base = GlobalLock(data.0).cast::<BITMAPINFOHEADER>();
            assert!(!base.is_null());
            assert_eq!(((*base).biWidth, (*base).biHeight), (r.w(), -r.h()));
            let v = std::slice::from_raw_parts(
                base.add(1).cast::<u32>(),
                r.w() as usize * r.h() as usize,
            )
            .to_vec();
            GlobalUnlock(data.0);
            v
        }
    }
    #[test]
    fn pen_sampling_density_does_not_change_preview_or_dib() {
        let r = Area::at(10, 20, 96, 96);
        let frames = [screen(r, |_, _| 0xffffff)];
        let tile = Area::at(40, 50, 32, 32);
        for &size in Tool::Pen.sizes() {
            // 同一条斜线，分别只采集两端和逐像素采集。
            let mut sparse = Editor::default();
            draw(&mut sparse, Tool::Pen, r, (22, 32), (94, 104), size);
            let expected = pixels(&frames, r, &sparse);
            let mut dense = Editor::default();
            dense.active = Some(Tool::Pen);
            dense.change(Property::Size(size));
            dense.begin((22, 32), (4, 4));
            for i in 1..=72 {
                dense.track((22 + i, 32 + i), r);
            }
            let mut preview = vec![0; 32 * 32];
            read_region(&frames, tile, &mut preview);
            render::compose(&dense, &frames, r, tile, &mut preview).unwrap();
            dense.finish(|_| true);
            let output = pixels(&frames, r, &dense);
            let changed = output.iter().zip(&expected).filter(|(a, b)| a != b).count();
            assert_eq!(changed, 0, "{size} px 画笔的输出像素随采样密度变化");
            for y in 0..32 {
                let offset = (y + 30) * 96 + 30;
                assert_eq!(&preview[y * 32..y * 32 + 32], &output[offset..offset + 32]);
            }
        }
    }
    #[test]
    fn pen_retracing_blends_antialiased_edges_once_per_stroke() {
        let r = Area::at(0, 0, 64, 64);
        let frames = [screen(r, |_, _| 0xffffff)];
        let mut e = Editor::default();
        e.active = Some(Tool::Pen);
        e.change(Property::Size(2));
        e.change(Property::Color(0));
        e.begin((8, 8), (4, 4));
        e.track((72, 72), r);
        let edge = 31 * 64 + 32;
        let single = pixels(&frames, r, &e)[edge];
        assert!(single > 0 && single < 0xffffff);

        // 同一次按下期间出界再原路折返，仍为一笔。松开后重画才叠加颜色。
        e.track((8, 8), r);
        e.finish(|_| true);
        assert_eq!(pixels(&frames, r, &e)[edge], single);
        draw(&mut e, Tool::Pen, r, (8, 8), (56, 56), 2);
        assert!(pixels(&frames, r, &e)[edge] < single);
        e.undo();
        assert_eq!(pixels(&frames, r, &e)[edge], single);
    }
    #[test]
    fn mosaic_uses_frozen_grid_and_recomputes_partial_blocks() {
        let r = Area::at(0, 0, 32, 16);
        let frames = [screen(r, |x, _| match x {
            0..=9 => 0xff0000,
            10..=15 => 0xff,
            _ => 0xffffff,
        })];
        let mut e = Editor::default();
        draw(&mut e, Tool::Mosaic, r, (8, 8), (8, 8), 48);
        assert_eq!(pixels(&frames, r, &e)[7], 0x9f0060);
        let cut = Area::at(10, 0, 22, 16);
        let v = pixels(&frames, cut, &e);
        assert_eq!(&v[..6], &[0xff; 6]);
        assert_eq!(v[6], 0xffffff);
        assert_eq!(frames[0].pixel(8, 8), Some(0xff0000));
    }
    #[test]
    fn mosaic_cross_screen_gaps_round_half_up_and_preserve_foreground() {
        let r = Area::at(0, 0, 64, 16);
        let frames = [
            screen(Area::at(0, 0, 4, 16), |_, _| 0xffffff),
            screen(Area::at(12, 0, 4, 16), |_, _| 0),
            screen(Area::at(32, 0, 32, 16), |x, _| {
                if x % 16 < 8 {
                    0xff0000
                } else {
                    0xff
                }
            }),
        ];
        let mut e = Editor::default();
        draw(&mut e, Tool::Pen, r, (36, 8), (45, 8), 4);
        draw(&mut e, Tool::Mosaic, r, (0, 8), (63, 8), 12);
        draw(&mut e, Tool::Mosaic, r, (37, 8), (37, 8), 12);
        let v = pixels(&frames, r, &e);
        assert_eq!(v[8 * 64 + 1], 0x808080);
        assert_eq!(v[8 * 64 + 13], 0x808080);
        assert_eq!(v[8 * 64 + 22], 0);
        assert_eq!(v[8 * 64 + 36], 0xff3b30);
        assert_eq!(v[8 * 64 + 50], 0x800080);
        assert_eq!(v[50], 0xff0000);
        let mut preview = vec![0; 10 * 8];
        let tile = Area::at(45, 4, 10, 8);
        read_region(&frames, tile, &mut preview);
        render::compose(&e, &frames, r, tile, &mut preview).unwrap();
        for y in 0..8 {
            let offset = (y + 4) * 64 + 45;
            assert_eq!(&preview[y * 10..y * 10 + 10], &v[offset..offset + 10]);
        }
        e.dismiss();
        e.adjust((37, 8), 2, None);
        e.track((24, 8), r);
        e.finish(|m| render::covered(m, r, &frames));
        assert_eq!(e.current().unwrap().a, (37, 8));
    }
    #[test]
    fn move_resamples_overlapping_strokes_then_delete_restores_background() {
        let r = Area::at(0, 0, 32, 16);
        let frames = [screen(r, |x, _| {
            [0xff0000, 0xff, 0xffffff, 0][x as usize / 8]
        })];
        let mut e = Editor::default();
        draw(&mut e, Tool::Mosaic, r, (6, 8), (10, 8), 12);
        draw(&mut e, Tool::Mosaic, r, (8, 8), (8, 8), 12);
        e.dismiss();
        e.adjust((8, 8), 1, None);
        e.track((24, 8), r);
        e.finish(|m| render::covered(m, r, &frames));
        let v = pixels(&frames, r, &e);
        assert_eq!((v[264], v[280]), (0x800080, 0x808080));
        e.delete();
        assert_eq!(pixels(&frames, r, &e)[280], 0);
        e.undo();
        assert_eq!(pixels(&frames, r, &e), v);
    }
    #[test]
    fn text_box_preview_matches_dib_and_failed_publish_preserves_hidden_text() {
        let r = Area::at(10, 15, 300, 200);
        let frames = [screen(r, |x, y| 0x335000 + (x + y) as u32)];
        let mut e = Editor::default();
        let source = "第一行\n第二行\n第三行\n第四行\n第五行";
        e.start_text((45, 35), None, r);
        e.adjust_draft((245, 115), Some(2));
        e.track((155, 85), r);
        e.finish(|_| true);
        e.insert(source);
        let m = e.current().unwrap().clone();
        assert_eq!(m.bounds(), Area::at(45, 35, 110, 50));
        let mut preview = vec![0; 60000];
        read_region(&frames, r, &mut preview);
        render::compose(&e, &frames, r, r, &mut preview).unwrap();
        e.end_text(true);
        let clipped = pixels(&frames, r, &e);
        assert_eq!(preview, clipped);
        let failed = publish(
            unsafe { crop(&frames, r, Some(&e)) },
            || true,
            || true,
            |_| false,
            || {},
        );
        assert_eq!(failed, Err("写入失败，原内容可能已丢失，请重试"));
        assert_eq!(e.current(), Some(&m));
        e.adjust((100, 85), 0, Some(6));
        e.track((100, 205), r);
        e.finish(|_| true);
        let expanded = pixels(&frames, r, &e);
        let mut visible = false;
        let mut revealed = false;
        for y in r.t..r.b {
            for x in r.l..r.r {
                let i = ((y - r.t) * r.w() + x - r.l) as usize;
                let original = frames[0].pixel(x, y).unwrap();
                if m.bounds().has(x, y) {
                    assert_eq!(clipped[i], expanded[i]);
                    visible |= clipped[i] != original;
                } else {
                    assert_eq!(clipped[i], original);
                    revealed |= expanded[i] != original;
                }
            }
        }
        assert!(visible && revealed);
        assert_eq!(e.current().unwrap().content, source);
        e.undo();
        assert_eq!(e.current(), None);
        assert_eq!(pixels(&frames, r, &e), clipped);
        e.undo();
        assert!(!e.locked() && !e.can_undo());
    }

    #[test]
    fn failed_composition_and_clipboard_errors_leave_editing_intact() {
        let r = Area::at(0, 0, 64, 64);
        let frames = [screen(r, |_, _| 0xffffff)];
        let mut e = Editor::default();
        draw(&mut e, Tool::Mosaic, r, (8, 8), (8, 8), 24);
        e.start_text((20, 20), None, r);
        e.insert("测试");
        e.end_text(true);
        let before = pixels(&frames, r, &e);
        let failed = unsafe {
            prepare(&frames, r, |v| {
                render::compose(&e, &frames, r, r, v).unwrap();
                false
            })
        };
        assert_eq!(
            publish(failed, || panic!(), || panic!(), |_| panic!(), || panic!()),
            Err("无法创建或合成图片，请重试")
        );
        for editor in [None, Some(&e)] {
            let data = || unsafe { crop(&frames, r, editor) };
            let mut attempts = 0;
            assert_eq!(
                publish(
                    data(),
                    || {
                        attempts += 1;
                        false
                    },
                    || panic!(),
                    |_| panic!(),
                    || panic!()
                ),
                Err("剪贴板正忙，请重试")
            );
            assert_eq!(attempts, 7);
            let mut closed = 0;
            assert_eq!(
                publish(data(), || true, || false, |_| panic!(), || closed += 1),
                Err("无法访问剪贴板，请重试")
            );
            assert_eq!(
                publish(data(), || true, || true, |_| false, || closed += 1),
                Err("写入失败，原内容可能已丢失，请重试")
            );
            assert_eq!(closed, 2);
            // 模拟剪贴板获得所有权。成功后再由接收方检查 DIB 并释放。
            let mut received = None;
            publish(
                data(),
                || true,
                || true,
                |h| {
                    received = Some(Pending(h));
                    true
                },
                || closed += 1,
            )
            .unwrap();
            assert_eq!(closed, 3);
            let dib = received.unwrap();
            unsafe {
                let base = GlobalLock(dib.0).cast::<BITMAPINFOHEADER>();
                assert!(!base.is_null());
                let image = std::slice::from_raw_parts(base.add(1).cast::<u32>(), 64 * 64);
                if editor.is_some() {
                    assert_eq!(image, before);
                } else {
                    assert!(image.iter().all(|&c| c == 0xffffff));
                }
                GlobalUnlock(dib.0);
            }
        }
        assert_eq!(pixels(&frames, r, &e), before);
        assert!(e.selected.is_some() && e.can_undo());
        e.undo();
        assert_ne!(pixels(&frames, r, &e), before);
    }
    /// 不计入剪贴板等待；预热后只测向已有像素区合成，测试不接触交互桌面。
    #[test]
    #[ignore = "仅用于 Release 合成耗时与资源采样，单独运行"]
    fn annotated_release_sample() {
        let r = Area::at(0, 0, 1920, 1080);
        let frames = [screen(r, |x, y| (x ^ y) as u32 * 1024)];
        let mut e = Editor::default();
        for (t, a, b, w) in [
            (Tool::Rectangle, (40, 40), (900, 680), 6),
            (Tool::Oval, (80, 80), (780, 510), 6),
            (Tool::Arrow, (1250, 430), (680, 270), 8),
            (Tool::Pen, (300, 720), (1300, 720), 4),
            (Tool::Mosaic, (330, 840), (1330, 840), 24),
        ] {
            draw(&mut e, t, r, a, b, w);
        }
        e.start_text((950, 130), None, r);
        e.insert("截图标注测试\n第二行文字");
        e.end_text(true);
        let mut v = vec![0; 1920 * 1080];
        let mut times = vec![];
        let counts = || unsafe {
            let mut handles = 0;
            assert_ne!(GetProcessHandleCount(GetCurrentProcess(), &mut handles), 0);
            (GetGuiResources(GetCurrentProcess(), 0), handles)
        };
        for i in 0..55 {
            read_region(&frames, r, &mut v);
            let start = std::time::Instant::now();
            render::compose(&e, &frames, r, r, &mut v).unwrap();
            if i >= 5 {
                times.push(start.elapsed());
            }
            if i == 4 || i == 54 {
                println!("第 {} 次合成后 (GDI 对象, 句柄) = {:?}", i + 1, counts());
            }
        }
        times.sort_unstable();
        println!("1920 × 1080，六个对象，50 次合成 P95 = {:?}", times[47]);
    }
}
