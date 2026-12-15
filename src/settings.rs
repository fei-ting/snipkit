//! 保存当前用户的快捷键和登录启动选项，不持久化任何截图。
use super::*;
use std::os::windows::ffi::OsStrExt;
const PREFS: &str = r"Software\SnipKit";
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

/// 可持久化的全局组合键，修饰键不包含系统的防重复标志。
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Hotkey {
    /// Ctrl、Alt、Shift 的 Win32 位掩码。
    pub mods: u32,
    /// 字母、数字或 F1 至 F11 的虚拟键码。
    pub key: u32,
}
impl Default for Hotkey {
    fn default() -> Self {
        Self {
            mods: MOD_ALT,
            key: 65,
        }
    }
}
impl Hotkey {
    pub(crate) fn valid(self) -> bool {
        let m = self.mods;
        m != 0
            && m & !(MOD_ALT | MOD_SHIFT | MOD_CONTROL) == 0
            && matches!(self.key,48..=57|65..=90|112..=122)
            && !(m == MOD_CONTROL && matches!(self.key, 65 | 67 | 86 | 88 | 89 | 90))
            && !(m == MOD_ALT && self.key == VK_F4 as u32)
    }
    pub(crate) fn name(self) -> String {
        let mut s = String::new();
        for (flag, label) in [
            (MOD_CONTROL, "Ctrl + "),
            (MOD_ALT, "Alt + "),
            (MOD_SHIFT, "Shift + "),
        ] {
            if self.mods & flag != 0 {
                s.push_str(label)
            }
        }
        if self.key >= 112 {
            s.push_str(&format!("F{}", self.key - 111))
        } else {
            s.push(self.key as u8 as char)
        }
        s
    }
    pub(crate) unsafe fn read() -> Self {
        let n = number("Hotkey");
        let k = Self {
            key: n & 255,
            mods: n >> 8,
        };
        if k.valid() {
            k
        } else {
            Self::default()
        }
    }
    pub(crate) unsafe fn write(self) -> bool {
        save_number("Hotkey", self.key | (self.mods << 8))
    }
    pub(crate) unsafe fn register(self, hw: HWND, id: i32) -> bool {
        RegisterHotKey(hw, id, self.mods | MOD_NOREPEAT, self.key) != 0
    }
    pub(crate) unsafe fn pressed(key: u32) -> Self {
        let mut mods = 0;
        for (v, m) in [
            (VK_CONTROL, MOD_CONTROL),
            (VK_MENU, MOD_ALT),
            (VK_SHIFT, MOD_SHIFT),
        ] {
            if GetKeyState(v as i32) < 0 {
                mods |= m
            }
        }
        Self { mods, key }
    }
}
pub(crate) unsafe fn number(name: &str) -> u32 {
    let mut n = 0u32;
    let mut size = 4;
    let status = RegGetValueW(
        HKEY_CURRENT_USER,
        wide(PREFS).as_ptr(),
        wide(name).as_ptr(),
        RRF_RT_REG_DWORD,
        null_mut(),
        (&mut n as *mut u32).cast(),
        &mut size,
    );
    if status == 0 {
        n
    } else {
        0
    }
}
pub(crate) unsafe fn save_number(name: &str, n: u32) -> bool {
    RegSetKeyValueW(
        HKEY_CURRENT_USER,
        wide(PREFS).as_ptr(),
        wide(name).as_ptr(),
        REG_DWORD,
        (&n as *const u32).cast(),
        4,
    ) == 0
}

pub(crate) unsafe fn startup() -> Result<Option<Vec<u16>>, &'static str> {
    let mut bytes = 0;
    let (path, name) = (wide(RUN), wide("SnipKit"));
    let status = RegGetValueW(
        HKEY_CURRENT_USER,
        path.as_ptr(),
        name.as_ptr(),
        RRF_RT_REG_SZ,
        null_mut(),
        null_mut(),
        &mut bytes,
    );
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if status != 0 || bytes > 65536 {
        return Err("无法读取开机自启动项");
    }
    let mut data = vec![0u16; bytes as usize / 2 + 1];
    if RegGetValueW(
        HKEY_CURRENT_USER,
        path.as_ptr(),
        name.as_ptr(),
        RRF_RT_REG_SZ,
        null_mut(),
        data.as_mut_ptr().cast(),
        &mut bytes,
    ) != 0
    {
        return Err("无法读取开机自启动项");
    }
    data.truncate(bytes as usize / 2);
    Ok(Some(data))
}
pub(crate) fn command() -> Result<Vec<u16>, &'static str> {
    let exe = std::env::current_exe().map_err(|_| "无法获取程序路径")?;
    let cmd: Vec<u16> = std::iter::once(34)
        .chain(exe.as_os_str().encode_wide())
        .chain(wide("\" --startup"))
        .collect();
    if cmd.len() > 260 {
        return Err("程序路径过长，请移至较短的目录");
    }
    Ok(cmd)
}
pub(crate) unsafe fn write_startup(cmd: Option<&[u16]>) -> bool {
    let (path, name) = (wide(RUN), wide("SnipKit"));
    if let Some(cmd) = cmd {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            path.as_ptr(),
            name.as_ptr(),
            REG_SZ,
            cmd.as_ptr().cast(),
            (cmd.len() * 2) as u32,
        ) == 0
    } else {
        matches!(
            RegDeleteKeyValueW(HKEY_CURRENT_USER, path.as_ptr(), name.as_ptr()),
            ERROR_SUCCESS | ERROR_FILE_NOT_FOUND
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validate() {
        assert_eq!(Hotkey::default().name(), "Alt + A");
        assert!(!Hotkey {
            key: 86,
            mods: MOD_CONTROL
        }
        .valid());
        assert!(!Hotkey {
            key: 0,
            mods: MOD_ALT
        }
        .valid());
        assert!(Hotkey {
            key: 122,
            mods: MOD_CONTROL | MOD_SHIFT
        }
        .valid());
        assert!(!Hotkey {
            key: 123,
            mods: MOD_CONTROL
        }
        .valid());
    }
    #[test]
    fn quoted_startup() {
        let s = String::from_utf16(&command().unwrap()).unwrap();
        assert!(s.starts_with('"') && s.ends_with("\" --startup\0"));
    }
}
