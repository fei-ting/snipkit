# SnipKit

Windows 10 / 11 x64 本地截图工具。当前为 0.1.0 试用版，使用 Rust 和原生 Win32。

## 使用

1. 构建完成后，双击 `dist/SnipKit.exe`，在托盘找到取景框图标。
2. 按 Alt + A 或左键单击图标，拖动鼠标框选。松开后拖动内部移动，拖动边缘调整。
3. 按 Enter、双击选区或单击“复制”，在支持图片的应用中按 Ctrl + V。按 Esc 或右键可取消。
4. 右键托盘图标进入设置。单击快捷键栏后按新组合键，再点“保存”。若微信已经注册 Alt + A，可尝试 Ctrl + Shift + A。
5. 开机自启动默认关闭。启用后请保持 EXE 所在路径固定。移除程序前，先关闭自启动并从托盘退出。

图片只交给 Windows 剪贴板，程序不保存截图文件。Windows 自身的剪贴板历史、同步行为由系统设置决定。快捷键配置保存在当前用户的 Software\SnipKit 注册表项中。自启动通过当前用户 Run 项下的 SnipKit 值管理。

## 构建

在项目根目录用 PowerShell 运行 `./build.ps1`。脚本先执行测试，再构建 Release，并将可执行文件复制到 dist 目录。覆盖之前先退出正在运行的 SnipKit。

- 使用系统已有的 Rust stable 和对应 Windows 链接工具时，也可直接执行 `cargo test --locked`、`cargo build --release --locked`。
- 本机使用用户目录下独立的 SnipKitBuild 缓存。未全局安装 Rust 时，脚本自动查找该缓存及 Git for Windows 的构建依赖。运行成品无需这些工具。

## 本机验证记录

Windows 10 22H2 x64，GNU Release 构建。EXE 为 290,816 字节（284 KiB），检查导入表只见 Windows 系统 DLL。

在静默启动后等待 30 秒，约 60 秒内采样 30 次。待机私有工作集的中位数为 0.914 MiB，末次总工作集约 6.74 MiB，Private Bytes 约 1.29 MiB。数据仅代表本机本次待机测量，不含截图过程的内存峰值。

默认测试通过 12 项。遮罩绘制测试覆盖局部选区像素、分块边界和缓冲失败后的直接重绘。合成双屏测试预热一次后再采集、裁剪 1,000 次，校验 CF_DIB 头、像素排列、屏幕空隙和 GDI 对象计数。独立剪贴板测试需要创建私有窗口站，本机返回拒绝访问。具备该权限的测试环境可运行 `cargo test --locked isolated_clipboard -- --ignored`。测试不会清空当前交互桌面的剪贴板。

尚未验证真实应用粘贴、物理多屏混合 DPI、重新登录后的启动行为及 Windows 11。自绘控件的屏幕阅读器支持与高对比度适配仍待完善。
