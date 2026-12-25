//! 设置窗口保留编辑草稿，只有保存成功才替换当前热键。
use super::*;
use selection::Area;
use settings::Hotkey;
use ui::*;

/// 设置页的局部编辑状态，不持有桌面位图。
pub(crate) struct Editor {
    /// 正在编辑的快捷键。
    pub hotkey: Hotkey,
    /// 待保存的登录启动开关。
    pub enabled: bool,
    /// 等待按键时暂停全局截图响应。
    pub recording: bool,
    /// 当前控件，从快捷键到保存依次编号。
    focus: i32,
    /// 由键盘移动焦点时显示焦点框。
    keyboard: bool,
    /// 校验或系统保存失败时的中文提示。
    pub error: Option<&'static str>,
    /// 每英寸逻辑点数。
    pub dpi: i32,
}
/// 由应用层实际提交设置，关闭操作直接舍弃草稿。
pub(crate) enum Action {
    None,
    Save,
    Close,
    Drag,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn edit_then_cancel_does_not_save() {
        unsafe {
            for dpi in [96, 120, 144, 192] {
                let mut e = Editor::new(Hotkey::default(), false, dpi);
                let click = |x, y| (scale(dpi, x) | (scale(dpi, y) << 16)) as isize;
                e.input(WM_LBUTTONDOWN, 0, click(300, 130));
                assert!(e.recording);
                assert!(matches!(
                    e.input(WM_KEYDOWN, VK_ESCAPE as usize, 0),
                    Action::None
                ));
                assert!(!e.recording);
                e.input(WM_LBUTTONDOWN, 0, click(352, 220));
                assert!(e.enabled);
                assert!(matches!(
                    e.input(WM_LBUTTONDOWN, 0, click(200, 325)),
                    Action::Close
                ));
                assert!(matches!(
                    e.input(WM_LBUTTONDOWN, 0, click(320, 325)),
                    Action::Save
                ));
            }
        }
    }
}
impl Editor {
    pub(crate) fn new(hotkey: Hotkey, enabled: bool, dpi: i32) -> Self {
        Self {
            hotkey,
            enabled,
            dpi,
            recording: false,
            focus: 0,
            keyboard: false,
            error: None,
        }
    }
    fn area(&self, x: i32, y: i32, w: i32, h: i32) -> Area {
        let s = |n| scale(self.dpi, n);
        Area::at(s(x), s(y), s(w), s(h))
    }
    fn controls(&self) -> [Area; 5] {
        [
            self.area(232, 111, 146, 42),
            self.area(329, 211, 49, 26),
            self.area(182, 306, 92, 37),
            self.area(286, 306, 92, 37),
            self.area(358, 3, 43, 40),
        ]
    }
    pub(crate) unsafe fn paint(&self, hw: HWND, changed: bool) {
        let p = Paint::begin_supersampled(hw, self.dpi);
        let a = |x, y, w, h| self.area(x, y, w, h);
        let pt = |x, y| (p.s(x), p.s(y));
        let [hot, toggle, cancel, save, _] = self.controls();
        p.fill(a(0, 0, 405, 367), 0xf9fbfb);
        p.line(&[pt(24, 28), pt(24, 16), pt(36, 16)], TEAL, 3);
        p.line(&[pt(29, 33), pt(41, 33), pt(41, 21)], TEAL, 3);
        p.panel(a(30, 22, 6, 6), 3, TEAL, TEAL);
        p.label(a(53, 5, 150, 36), "SnipKit", 15, INK, true, false);
        p.line(&[pt(374, 19), pt(384, 29)], INK, 1);
        p.line(&[pt(384, 19), pt(374, 29)], INK, 1);
        p.label(a(26, 50, 300, 44), "截图设置", 23, INK, true, false);
        p.label(a(26, 108, 194, 25), "全局快捷键", 15, INK, true, false);
        let hint = if self.recording {
            "按 Esc 取消录入"
        } else {
            "点击右侧组合键即可修改"
        };
        p.label(a(26, 135, 202, 23), hint, 13, MUTED, false, false);
        p.panel(hot, 7, WHITE, if self.recording { TEAL } else { 0xb6c5c8 });
        let name = if self.recording {
            "请按下组合键".to_string()
        } else {
            self.hotkey.name()
        };
        p.label(
            hot,
            &name,
            if name.len() > 15 { 12 } else { 15 },
            INK,
            true,
            true,
        );
        p.fill(a(26, 178, 352, 1), 0xdce4e5);
        p.label(a(26, 197, 270, 26), "开机自启动", 15, INK, true, false);
        p.label(
            a(26, 223, 286, 26),
            "登录 Windows 后在托盘运行",
            13,
            MUTED,
            false,
            false,
        );
        let color = if self.enabled { TEAL } else { 0x819096 };
        p.panel(toggle, 13, color, color);
        p.panel(
            a(if self.enabled { 355 } else { 333 }, 215, 18, 18),
            9,
            WHITE,
            WHITE,
        );
        if let Some(msg) = self.error {
            p.label(a(26, 253, 356, 26), msg, 12, 0xb23427, false, false)
        }
        p.fill(a(0, 284, 404, 1), 0xdce4e5);
        p.panel(cancel, 6, WHITE, 0xbdcacc);
        p.label(cancel, "取消", 14, INK, false, true);
        let c = if changed && !self.recording {
            TEAL
        } else {
            0x627c7a
        };
        p.panel(save, 6, c, c);
        p.label(save, "保存", 14, WHITE, true, true);
        if self.keyboard {
            let f = self.controls()[self.focus as usize];
            let pad = p.s(3);
            DrawFocusRect(
                p.dc,
                &rect(Area {
                    l: f.l - pad,
                    t: f.t - pad,
                    r: f.r + pad,
                    b: f.b + pad,
                }),
            );
        }
    }
    fn activate(&mut self, index: i32) -> Action {
        self.recording = index == 0;
        self.error = None;
        self.focus = index.clamp(0, 3);
        match index {
            1 => self.enabled = !self.enabled,
            2 | 4 => return Action::Close,
            3 => return Action::Save,
            _ => {}
        }
        Action::None
    }
    pub(crate) unsafe fn input(&mut self, msg: u32, key: usize, l: isize) -> Action {
        match msg {
            WM_CLOSE => return Action::Close,
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                self.keyboard = false;
                let (x, y) = (l as i16 as i32, (l >> 16) as i16 as i32);
                if let Some(i) = self.controls().iter().position(|a| a.has(x, y)) {
                    return self.activate(i as i32);
                }
                if y < scale(self.dpi, 46) {
                    return Action::Drag;
                }
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                if l & (1 << 30) != 0 {
                    return Action::None;
                }
                let k = key as u16;
                if k == VK_ESCAPE {
                    if !self.recording {
                        return Action::Close;
                    }
                    self.recording = false;
                    self.error = None;
                } else if k == VK_TAB {
                    self.recording = false;
                    self.keyboard = true;
                    self.focus = (self.focus
                        + if GetKeyState(VK_SHIFT as i32) < 0 {
                            3
                        } else {
                            1
                        })
                        % 4;
                } else if self.recording {
                    if !matches!(k, VK_MENU | VK_CONTROL | VK_SHIFT) {
                        let h = Hotkey::pressed(key as u32);
                        if h.valid() {
                            self.hotkey = h;
                            self.recording = false;
                            self.error = None
                        } else {
                            self.error = Some("请选择其他组合，例如 Ctrl + Shift + S")
                        }
                    }
                } else if k == VK_RETURN || k == VK_SPACE {
                    return self.activate(self.focus);
                }
            }
            _ => {}
        }
        Action::None
    }
}
