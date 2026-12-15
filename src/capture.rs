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
impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

fn header(a: Area) -> BITMAPINFOHEADER {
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

unsafe fn crop(frames: &[Surface], a: Area) -> Option<Pending> {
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
    for frame in frames {
        let src = frame.area;
        let cut = a.intersect(src);
        if !cut.valid() {
            continue;
        }
        for y in cut.t..cut.b {
            let i = (y - src.t) as usize * src.w() as usize + (cut.l - src.l) as usize;
            let j = (y - a.t) as usize * a.w() as usize + (cut.l - a.l) as usize;
            std::ptr::copy_nonoverlapping(frame.pixels.add(i), dst.add(j), cut.w() as usize);
        }
    }
    GlobalUnlock(block.0);
    Some(block)
}

/// 确认时一次性移交 CF_DIB，重试时保留原选区。
pub(crate) unsafe fn copy(owner: HWND, frames: &[Surface], a: Area) -> Result<(), &'static str> {
    const CF_DIB: u32 = 8;
    let data = crop(frames, a).ok_or("无法创建图片，请调整选区后重试")?;
    let mut opened = false;
    for i in 0..=6 {
        if OpenClipboard(owner) != 0 {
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
    let result = if EmptyClipboard() == 0 {
        Err("无法访问剪贴板，请重试")
    } else if SetClipboardData(CF_DIB, data.0).is_null() {
        Err("写入失败，原内容可能已丢失，请重试")
    } else {
        std::mem::forget(data);
        Ok(())
    };
    CloseClipboard();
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
                assert!(crop(&frames, Area::at(2, 0, 1, 2)).is_none());
                let a = Area::at(1, 0, 3, 2);
                if clipboard {
                    copy(hwnd, &frames, a).unwrap();
                } else {
                    let data = crop(&frames, a).unwrap();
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
