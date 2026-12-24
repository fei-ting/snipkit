//! 用同一套宋体字度量排版、定位插入点和绘制。换行不改写对象原文。
use super::*;
use crate::*;
use windows_sys::Win32::UI::Input::Ime::*;

/// 字体及测量 DC 仅在排版期间持有，设计字号固定按 96 DPI 换算。
struct Font {
    dc: HDC,
    font: HFONT,
    old: HGDIOBJ,
}
impl Drop for Font {
    fn drop(&mut self) {
        unsafe {
            if !self.old.is_null() {
                SelectObject(self.dc, self.old);
            }
            DeleteDC(self.dc);
            DeleteObject(self.font);
        }
    }
}
impl Font {
    fn new(s: Style) -> Option<Self> {
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            if dc.is_null() {
                return None;
            }
            let font = CreateFontW(
                -(s.size * 96 + 36) / 72,
                0,
                0,
                0,
                if s.bold { 700 } else { 400 },
                0,
                0,
                0,
                1,
                0,
                0,
                ANTIALIASED_QUALITY as u32,
                0,
                wide("宋体").as_ptr(),
            );
            let mut f = Self {
                dc,
                font,
                old: null_mut(),
            };
            if font.is_null() {
                return None;
            }
            f.old = SelectObject(dc, font);
            (!f.old.is_null()).then_some(f)
        }
    }
    fn measure(&self, s: &[u16]) -> Option<Pt> {
        let mut size = SIZE::default();
        (unsafe { GetTextExtentPoint32W(self.dc, s.as_ptr(), s.len().try_into().ok()?, &mut size) }
            != 0)
            .then_some((size.cx, size.cy))
    }
}
pub(super) fn metrics(s: Style) -> Option<Pt> {
    Font::new(s)?.measure(&['汉' as u16])
}

pub(crate) struct Layout {
    pub bounds: Area,
    pub caret: Pt,
    pub height: i32,
    lines: Vec<Vec<u16>>,
    // 每行在原文的字节位置和展开制表符后的 UTF-16 偏移，供鼠标定位使用。
    starts: Vec<(usize, usize)>,
}

/// 按可用宽度对原文动态折行，仅保留与选区相交的行。caret 为 UTF-8 字节偏移。
pub(crate) fn layout(m: &Mark, r: Area, caret: Option<usize>) -> Option<Layout> {
    let font = Font::new(m.style)?;
    let (_, height) = font.measure(&['汉' as u16])?;
    let (x, mut y) = m.a;
    let width = (r.r - x).max(1);
    let mut lines = Vec::new();
    let mut starts = Vec::new();
    let mut max_width = 1;
    let mut cursor = m.a;
    let mut offset = 0;
    for line in m.content.split('\n') {
        if y >= r.b {
            break;
        }
        let mut units = Vec::new();
        let mut position = None;
        for (i, c) in line.char_indices() {
            if caret == Some(offset + i) {
                position = Some(units.len());
            }
            if c == '\t' {
                units.extend([32; 4]);
            } else {
                units.extend_from_slice(c.encode_utf16(&mut [0; 2]));
            }
        }
        if caret == Some(offset + line.len()) {
            position = Some(units.len());
        }
        offset += line.len() + 1;
        let mut start = 0;
        loop {
            let rest = &units[start..];
            let mut n = 0;
            if !rest.is_empty() {
                // 每次只测一行可能用到的前缀，避免长段落逐行扫描整个后缀。
                let count = rest.len().min(width as usize * 2 + 8).min(8192);
                let mut fit = 0;
                if unsafe {
                    GetTextExtentExPointW(
                        font.dc,
                        rest.as_ptr(),
                        count as i32,
                        width,
                        &mut fit,
                        null_mut(),
                        &mut SIZE::default(),
                    )
                } == 0
                {
                    return None;
                }
                n = (fit.max(1) as usize).min(count);
                if n < rest.len() && (0xdc00..=0xdfff).contains(&rest[n]) {
                    if n == 1 {
                        n += 1;
                    } else {
                        n -= 1;
                    }
                }
                max_width = max_width.max(font.measure(&rest[..n])?.0);
            }
            if let Some(i) = position.filter(|i| (start..=start + n).contains(i)) {
                let advance = if i == start {
                    0
                } else {
                    font.measure(&rest[..i - start])?.0
                };
                cursor = ((x + advance).min(r.r - 1), y);
            }
            starts.push((offset - line.len() - 1, start));
            lines.push(rest[..n].to_vec());
            y += height;
            start += n;
            if start == units.len() || y >= r.b {
                break;
            }
        }
    }
    Some(Layout {
        bounds: Area::at(x, m.a.1, max_width, y - m.a.1).intersect(r),
        caret: cursor,
        height,
        lines,
        starts,
    })
}

/// 将排版区内点击位置映射回原文，代理对和制表符均作为一个字符处理。
pub(crate) fn caret_at(m: &Mark, r: Area, p: Pt) -> Option<usize> {
    let layout = layout(m, r, None)?;
    if !layout.bounds.has(p.0, p.1) {
        return None;
    }
    let row = ((p.1 - m.a.1) / layout.height) as usize;
    let units = layout.lines.get(row)?;
    let &(base, start) = layout.starts.get(row)?;
    let mut fit = 0;
    if !units.is_empty() {
        let font = Font::new(m.style)?;
        if unsafe {
            GetTextExtentExPointW(
                font.dc,
                units.as_ptr(),
                units.len() as i32,
                p.0 - m.a.0,
                &mut fit,
                null_mut(),
                &mut SIZE::default(),
            )
        } == 0
        {
            return None;
        }
    }
    let mut left = start + fit as usize;
    let mut index = base;
    for c in m.content[base..].chars() {
        let width = if c == '\t' { 4 } else { c.len_utf16() };
        if c == '\n' || left < width {
            break;
        }
        left -= width;
        index += c.len_utf8();
    }
    Some(index)
}

/// 在单行高的顶向下 DIB 中生成灰度蒙版，避免 ClearType 彩边和整屏中间位图。
pub(super) fn paint(
    m: &Mark,
    r: Area,
    tile: Area,
    mut blend: impl FnMut(i32, i32, u32),
) -> Option<()> {
    let l = layout(m, r, None)?;
    let cut = l.bounds.intersect(tile);
    if !cut.valid() {
        return Some(());
    }
    let font = Font::new(m.style)?;
    let row = Area::at(0, 0, cut.w(), l.height);
    let info = BITMAPINFO {
        bmiHeader: crate::capture::header(row),
        ..Default::default()
    };
    unsafe {
        let mut ptr = null_mut();
        let bmp = CreateDIBSection(font.dc, &info, DIB_RGB_COLORS, &mut ptr, null_mut(), 0);
        if bmp.is_null() {
            return None;
        }
        let old = SelectObject(font.dc, bmp);
        let result = (|| {
            if old.is_null()
                || ptr.is_null()
                || SetTextColor(font.dc, 0xffffff) == CLR_INVALID
                || SetBkColor(font.dc, 0) == CLR_INVALID
            {
                return None;
            }
            for (i, line) in l.lines.iter().enumerate() {
                let top = m.a.1 + i as i32 * l.height;
                let part = Area::at(cut.l, top, cut.w(), l.height).intersect(cut);
                if !part.valid() || line.is_empty() {
                    continue;
                }
                if ExtTextOutW(
                    font.dc,
                    m.a.0 - cut.l,
                    0,
                    ETO_OPAQUE | ETO_CLIPPED,
                    &ui::rect(row),
                    line.as_ptr(),
                    line.len() as u32,
                    null(),
                ) == 0
                    || GdiFlush() == 0
                {
                    return None;
                }
                // 同步 GDI 后只读当前行，下一次写入前结束借用。
                let mask = std::slice::from_raw_parts(
                    ptr.cast::<u32>(),
                    row.w() as usize * row.h() as usize,
                );
                for y in part.t..part.b {
                    for x in cut.l..cut.r {
                        let a = mask[((y - top) * row.w() + x - cut.l) as usize] & 255;
                        if a != 0 {
                            blend(x, y, a);
                        }
                    }
                }
            }
            Some(())
        })();
        if !old.is_null() {
            SelectObject(font.dc, old);
        }
        DeleteObject(bmp);
        result
    }
}

/// hw 是当前遮罩窗口，候选窗和组合串跟随客户区内的实际插入点。
pub(crate) unsafe fn position_ime(hw: HWND, l: &Layout) {
    let ctx = ImmGetContext(hw);
    if ctx.is_null() {
        return;
    }
    let (x, y) = l.caret;
    ImmSetCompositionWindow(
        ctx,
        &COMPOSITIONFORM {
            dwStyle: CFS_POINT,
            ptCurrentPos: POINT { x, y },
            ..Default::default()
        },
    );
    ImmSetCandidateWindow(
        ctx,
        &CANDIDATEFORM {
            dwStyle: CFS_CANDIDATEPOS,
            ptCurrentPos: POINT { x, y: y + l.height },
            ..Default::default()
        },
    );
    ImmReleaseContext(hw, ctx);
}

/// 仅在编辑文字时读取纯文本，按全局内存实际长度限制扫描，不更改剪贴板。
pub(crate) unsafe fn paste(hw: HWND) -> Option<String> {
    if OpenClipboard(hw) == 0 {
        return None;
    }
    const CF_UNICODETEXT: u32 = 13;
    let data = GetClipboardData(CF_UNICODETEXT);
    let mut result = None;
    if !data.is_null() {
        let n = GlobalSize(data) / 2;
        let ptr = GlobalLock(data).cast::<u16>();
        if !ptr.is_null() {
            let units = std::slice::from_raw_parts(ptr, n);
            if let Some(end) = units.iter().position(|&c| c == 0) {
                result = Some(
                    String::from_utf16_lossy(&units[..end])
                        .replace("\r\n", "\n")
                        .replace('\r', "\n"),
                );
            }
            GlobalUnlock(data);
        }
    }
    CloseClipboard();
    result
}
