# 代理切换 Proxy Switch (Rust)

单个小 exe（约 360KB），纯 Win32，无 GUI 框架。配置保存在
`%APPDATA%\ProxySwitch\config.json`，日志在同目录 `log.txt`。

## 功能

- 主窗口只有两个按钮：「切换到公司网络」「切换到手机网络」，设置收在弹窗里
- 点按钮同时切换 WiFi 和系统代理：先扫描确认目标网络在附近，找不到就弹窗提醒、
  什么都不改；连接失败自动退回原 WiFi
- 公司 WiFi `**********`（广播 SSID `******`）→ 公司代理 127.0.0.1:7879
- 手机热点 `任意门` → 自动检测手机网关 IP，切手机代理；代理暂时连不上时后台重试，
  通了自动切换，不弹窗报错
- GlobalProtect 还连着时不允许切手机网络；它中途重连时代理自动切回公司配置
- GlobalProtect 断开后按断开时刻计时，提前 5 分钟（55 分钟）自动切回公司配置
- 家里等其他 WiFi 完全不管：代理不动、回切计时取消
- 手动点「公司默认配置」切回 127.0.0.1:7879 并保持，自动切换不抢回
- WiFi 切换期间及切换后 10 秒内暂停状态判断，避免中间状态误报
- 最小化/关窗口收进托盘；已在托盘运行时再双击 exe 直接打开窗口
- 可选开机自启（HKCU Run 键，`--minimized` 启动直接进托盘）
- 设置里可检测家里路由器网关开放的常见代理端口（7890 等）
- exe 内嵌图标、版本信息和清单（asInvoker），减少杀毒软件误报
- 只改当前用户局域网代理（ProxyEnable/ProxyServer），不动例外列表

## 构建

```sh
cargo build --release --target x86_64-pc-windows-gnu
# 产物 target/x86_64-pc-windows-gnu/release/proxy-switch.exe
```

交叉编译需要 mingw-w64 链接器（见 `.cargo/config.toml`）。
