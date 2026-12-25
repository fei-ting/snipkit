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
    fn fit(&self, units: &[u16], width: i32) -> Option<usize> {
        if units.is_empty() || width <= 0 {
            return Some(0);
        }
        let mut fit = 0;
        let ok = unsafe {
            GetTextExtentExPointW(
                self.dc,
                units.as_ptr(),
                units.len().try_into().ok()?,
                width,
                &mut fit,
                null_mut(),
                &mut SIZE::default(),
            )
        };
        (ok != 0).then_some(fit.max(0) as usize)
    }
}
pub(super) fn metrics(s: Style) -> Option<Pt> {
    Font::new(s)?.measure(&['汉' as u16])
}

/// 一行可见文字，start 是原文中的 UTF-8 字节偏移。
struct Row {
    start: usize,
    units: Vec<u16>,
    width: i32,
}

/// 仅包含可见行，光标超出框底时为 None。bounds 是排版占用区，不含透明留白。
pub(crate) struct Layout {
    pub bounds: Area,
    pub caret: Option<Pt>,
    pub height: i32,
    pub overflow: bool,
    lines: Vec<Row>,
}

impl Mark {
    /// 仅向下补足需要的高度，折行、字号和手动换行共享同一套度量。
    pub(super) fn grow_text(&mut self) {
        let Some(bottom) = self.auto_grow_to else {
            return;
        };
        if self.b.1 < bottom && !self.content.is_empty() {
            if let Some(l) = rows(self, bottom, None) {
                self.b.1 = self.b.1.max(l.bounds.b);
            }
        }
    }
}

fn units_for(c: char) -> usize {
    if c == '\t' {
        4
    } else {
        c.len_utf16()
    }
}

/// 将 GDI 返回的 UTF-16 长度对齐到完整字符，同时计算原文消耗的字节数。
fn prefix(s: &str, fit: usize, force_first: bool) -> (usize, usize) {
    let (mut bytes, mut units) = (0, 0);
    for c in s.chars() {
        let next = units + units_for(c);
        if c == '\n' || (next > fit && !(force_first && units == 0)) {
            break;
        }
        bytes += c.len_utf8();
        units = next;
        if units >= fit {
            break;
        }
    }
    (bytes, units)
}

/// 按文本框宽度折行。只测量可见行及其有限前缀，避免长文本拖动时反复展开整段。
fn rows(m: &Mark, bottom: i32, caret: Option<usize>) -> Option<Layout> {
    let font = Font::new(m.style)?;
    let (em, height) = font.measure(&['汉' as u16])?;
    let (x, mut y) = m.a;
    let width = m.b.0 - x;
    if width <= 0 || height <= 0 || bottom <= y {
        return None;
    }
    let mut lines = Vec::new();
    let mut max_width = 1;
    let mut cursor = None;
    let mut start = 0;
    let mut overflow = false;
    // 先估算一行半角字符，遇到窄字符再扩展。每次提交给 ExtTextOutW 至多 8192 个单元。
    let initial = (width as usize * 2 / em.max(1) as usize + 8).min(8192);
    loop {
        let rest = &m.content[start..];
        let mut chars = rest.chars().take_while(|&c| c != '\n').peekable();
        let mut limit = initial;
        let mut units = Vec::with_capacity(initial.min(rest.len()));
        let fit = loop {
            while let Some(&c) = chars.peek() {
                if units.len() + units_for(c) > limit {
                    break;
                }
                chars.next();
                if c == '\t' {
                    units.extend([32; 4]);
                } else {
                    units.extend_from_slice(c.encode_utf16(&mut [0; 2]));
                }
            }
            let fit = font.fit(&units, width)?;
            if fit < units.len() || chars.peek().is_none() || limit == 8192 {
                break fit;
            }
            limit = (limit * 2).min(8192);
        };
        let (bytes, count) = prefix(rest, fit, true);
        units.truncate(count);
        let advance = if units.is_empty() {
            0
        } else {
            font.measure(&units)?.0
        };
        max_width = max_width.max(advance.min(width));
        let end = start + bytes;
        let newline = m.content.as_bytes().get(end) == Some(&b'\n');
        let last = end == m.content.len();
        // 自动折行的交界位置属于下一行。光标超出框时隐藏，避免回到第一行。
        if let Some(i) =
            caret.filter(|&i| i >= start && (i < end || (i == end && (last || newline))))
        {
            let n = m
                .content
                .get(start..i)?
                .chars()
                .map(units_for)
                .sum::<usize>();
            let dx = if n == 0 {
                0
            } else {
                font.measure(&units[..n])?.0
            };
            cursor = Some(((x + dx).min(m.b.0 - 1), y));
        }
        lines.push(Row {
            start,
            units,
            width: advance,
        });
        y += height;
        overflow |= advance > width || y > bottom;
        if last || y >= bottom {
            overflow |= !last;
            break;
        }
        start = end + usize::from(newline);
    }
    Some(Layout {
        bounds: Area::at(x, m.a.1, max_width, y.min(bottom) - m.a.1),
        caret: cursor,
        height,
        overflow: overflow && !m.content.is_empty(),
        lines,
    })
}

/// 预览、输出和点击定位共用同一个裁剪范围，自动换行不写回原文。
pub(crate) fn layout(m: &Mark, caret: Option<usize>) -> Option<Layout> {
    rows(m, m.b.1, caret)
}

/// 命中可见文字行，行尾和框底留白允许点到下层标注。所有可见行均无宽度时，
/// 整框保留命中入口，避免隐藏文字无法重新选中和恢复。
pub(super) fn hit(m: &Mark, p: Pt) -> bool {
    if !m.bounds().has(p.0, p.1) {
        return false;
    }
    layout(m, None).is_some_and(|l| {
        if l.lines.iter().all(|line| line.width == 0) {
            return true;
        }
        let row = ((p.1 - m.a.1) / l.height) as usize;
        l.lines
            .get(row)
            .is_some_and(|line| p.0 - m.a.0 < line.width)
    })
}

/// 编辑期间整框接受点击，行尾留白落到该行末尾，末行下方落到文末。
pub(crate) fn caret_at(m: &Mark, p: Pt) -> Option<usize> {
    if !m.bounds().has(p.0, p.1) {
        return None;
    }
    let l = layout(m, None)?;
    let row = ((p.1 - m.a.1) / l.height) as usize;
    let Some(line) = l.lines.get(row) else {
        return Some(m.content.len());
    };
    let font = Font::new(m.style)?;
    let dx = p.0 - m.a.0;
    let fit = font.fit(&line.units, dx)?;
    let rest = &m.content[line.start..];
    let (bytes, n) = prefix(rest, fit, false);
    let mut index = line.start + bytes;
    // 单击字符右半边时放到字符后，代理对和制表符不可拆分。
    if n < line.units.len() {
        let c = m.content[index..].chars().next()?;
        let left = if n == 0 {
            0
        } else {
            font.measure(&line.units[..n])?.0
        };
        let right = font.measure(&line.units[..n + units_for(c)])?.0;
        if dx - left >= right - dx {
            index += c.len_utf8();
        }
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
    let tile = tile.intersect(r).intersect(m.bounds());
    if !tile.valid() || m.content.is_empty() {
        return Some(());
    }
    let l = layout(m, None)?;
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
                let line = &line.units;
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
    let (x, y) = l
        .caret
        .unwrap_or((l.bounds.r - 1, (l.bounds.b - l.height).max(l.bounds.t)));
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
