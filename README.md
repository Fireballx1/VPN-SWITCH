# 代理切换 Proxy Switch (Rust)

单个小 exe，纯 Win32 自绘界面。配置保存在
`%APPDATA%\ProxySwitch\config.json`，日志在同目录 `log.txt`。
首次运行请在设置里填写公司代理地址/端口、公司 WiFi 名称和手机热点名称。

## 三种模式

- **公司**：使用本机公司代理。GlobalProtect 连着或连上公司 WiFi 时自动判定；
  手动点击时若不在公司 WiFi，先扫描切换 WiFi，找不到则提醒且不改动。
- **代理**：使用当前网关的 OpenClash 代理（网关 IP 自动检测，端口默认 7890），
  手机热点和家里路由器统一处理。当前网关无代理时可切换到手机热点。
- **直连**：关闭系统代理。

自动判定顺序：GlobalProtect 连着或公司 WiFi → 公司；否则探测网关代理端口，
通 → 代理，不通 → 直连。手动选择后保持，直到 WiFi 变化才恢复自动判定。
GlobalProtect 断开后 55 分钟回切公司仅在公司场景生效，家里用代理模式不计时。

所有 WLAN 查询、网关检测和端口探测都在后台线程执行，界面只读缓存，不阻塞点击。
主窗口为自绘现代界面（状态卡片 + 胶囊分段开关，4 倍超采样抗锯齿），
设置弹窗同设计语言。托盘常驻，关窗口进托盘，可选开机自启。

## 构建

```sh
cargo build --release --target x86_64-pc-windows-gnu
# 产物 target/x86_64-pc-windows-gnu/release/proxy-switch.exe
```

交叉编译需要 mingw-w64 链接器（见 `.cargo/config.toml`）和 windres
（构建时生成图标、版本信息和清单资源）。
