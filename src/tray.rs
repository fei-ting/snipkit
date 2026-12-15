//! 通知区域只注册一个图标，菜单在弹出时根据当前配置生成。
use super::*;
pub(crate) const TRAY: u32 = WM_APP + 1;
pub(crate) const SHOT: u32 = WM_APP + 2;
pub(crate) const EDIT: u32 = WM_APP + 3;
pub(crate) const TOGGLE: u32 = WM_APP + 4;
pub(crate) const EXIT: u32 = WM_APP + 5;

fn put(dst: &mut [u16], text: &str) {
    let limit = dst.len() - 1;
    for (d, c) in dst.iter_mut().take(limit).zip(text.encode_utf16()) {
        *d = c
    }
}

pub(crate) unsafe fn notify(hw: HWND, icon: HICON, action: u32, tip: &str, msg: &str) -> bool {
    let mut n = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hw,
        uID: 1,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: TRAY,
        hIcon: icon,
        ..Default::default()
    };
    put(&mut n.szTip, tip);
    if !msg.is_empty() {
        n.uFlags |= NIF_INFO;
        n.dwInfoFlags = NIIF_INFO | NIIF_NOSOUND;
        put(&mut n.szInfoTitle, "SnipKit");
        put(&mut n.szInfo, msg);
    }
    Shell_NotifyIconW(action, &n) != 0
}

pub(crate) unsafe fn menu(hw: HWND, key: &str, editing: bool) {
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    let startup = settings::startup();
    let mut flags = if editing || startup.is_err() {
        MF_GRAYED
    } else {
        MF_STRING
    };
    if matches!(startup, Ok(Some(_))) {
        flags |= MF_CHECKED
    }
    AppendMenuW(
        menu,
        MF_STRING,
        SHOT as usize,
        wide(&format!("截图\t{key}")).as_ptr(),
    );
    AppendMenuW(menu, MF_SEPARATOR, 0, null());
    AppendMenuW(menu, MF_STRING, EDIT as usize, wide("设置…").as_ptr());
    AppendMenuW(menu, flags, TOGGLE as usize, wide("开机自启动").as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, null());
    AppendMenuW(menu, MF_STRING, EXIT as usize, wide("退出").as_ptr());
    let mut pt = POINT::default();
    GetCursorPos(&mut pt);
    SetForegroundWindow(hw);
    let id = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_RIGHTBUTTON,
        pt.x,
        pt.y,
        0,
        hw,
        null(),
    );
    DestroyMenu(menu);
    PostMessageW(hw, WM_NULL, 0, 0);
    if id != 0 {
        PostMessageW(hw, id as u32, 0, 0);
    }
}
