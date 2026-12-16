# 浮槎 · GPUI 原生端

本目录是并行的 Rust 桌面客户端，不是 WebView，也不启动 Tauri、浏览器或下载服务。基线为 `Orisn/fucha` 的 `849416b0786854856737d1e45ac2b9911e246536`。独立工作区和锁文件不改变仓库原有的构建、安装包或下载核心。

## 先试界面

在 `native-gpui` 目录运行。需要 Rust **1.100.1 stable**（实测版本）；仓库原先的 1.95 无法编译此版 GPUI 的宏依赖。无需修改全局默认工具链。

```sh
rustup toolchain install 1.100.1 --profile minimal
cargo +1.100.1 run --locked -- --mock
cargo +1.100.1 run --locked -- --offline
cargo +1.100.1 test --locked
```

- 无参数或 `--mock`：模拟下载，可试暂停、继续、添加、队列、移除、删除确认与设置。只操作内存，不读取 MDM 配置，不请求输入的 URL，不创建下载文件。
- `--offline`：预览离线引导，可切入模拟模式，不发起连接。
- **只有显式传入 `--live` 才连接真实核心。** 在已有下载核心运行且用户已启用本机自动化 API 时运行 `cargo +1.100.1 run --locked -- --live`。此模式的操作会影响真实任务，确认“删除文件”将请求核心一并删除磁盘文件。请先用独立测试环境验证，不要用生产列表试删。

Windows 使用 MSVC Rust、Visual Studio C++ Build Tools 和 Windows SDK。Linux 需要可用的 X11 或 Wayland、图形驱动、字体及开发库（如 fontconfig、xkbcommon、xkbcommon-x11）。图形窗口需要桌面会话；GPUI 的无屏交互测试不需要显示器。首次构建会从 crates.io 下载依赖。

## 已实现

- 原生输入框、中文侧栏、品牌标记、状态和分类筛选、文件名与 URL 搜索、虚拟化列表、进度、速度、分类、可用空间和任务数。
- 新建任务支持 HTTP、HTTPS、FTP、磁力链接；可填文件名、目录、分类，选择立即开始或加入主队列。
- 单项暂停、继续或重试，队列启停；全部暂停、全部继续、清理已完成。**批量操作作用于全部任务，不限当前筛选**。移除记录和删除磁盘文件分开，均需确认。运行中的任务需先暂停。
- 浅色/深色偏好，保存目录预填；真实模式有系统目录选择器、文件定位和本机浏览器扩展接管记录。偏好仅保存到系统配置目录下的 `fucha-gpui/preferences.json`，不会改写核心设置。
- 断线保留旧列表、禁用写入并定时重连。核心连接身份改变时取消待确认操作；写请求不自动重试。

## 接入边界

当前基线使用 `src-tauri/src/{lib,pump}.rs` 中的进程内核心，**并没有**旧版仓库说明里的 8484 HTTP 服务。原生端使用现有 `crates/ipc/src/{lib,api}.rs` 的本机单行 JSON 协议，不新开网络端口。仅 `--live` 读取 `MDM_DATA_DIR`、程序旁的 `data` 或系统数据目录中的 `misterdownloadmanager` 下的端点信息。非标准路径请显式设置 `MDM_DATA_DIR`。目的地址固定为 IPv4 回环，端口由本机核心提供；不显示令牌，也不自动开启自动化 API。

- 此版是**独立客户端**，不是自带下载引擎的独立安装包。如果由原版浮槎提供核心，关闭原版也会断开原生端。独立打包、单进程托管、浏览器扩展安装入口和 Tauri 专属设置不在此版。默认目录只对原生端新建任务预填，不是 MDM 的 General 全局目录。
- 列表每秒刷新一次，不接收 Tauri 私有通知；核心对新增请求的 `ok` 仅表示收到，不代表任务已经开始或成功。请在列表中确认。选择单项“删除文件”时务必核对路径。
- 自动化测试覆盖模拟状态、协议编解码、地址校验及 GPUI 窗口点击。不代表已验证 Windows 实机、真实 MDM、浏览器或实际网络下载。发布前请在隔离 Windows 用户和测试核心下验收目录、添加、队列、删除、断线与重连。

依赖：[GPUI 0.3.0](https://docs.rs/gpui/0.3.0/gpui/) · [上游实现](https://github.com/zed-industries/gpui) · [GPUI Component 1.0](https://docs.rs/gpui-component/1.0.0/gpui_component/)。
许可沿用仓库 GPL-3.0-or-later；图标由 gpui-kit-assets 提供，分发二进制时请保留依赖的许可声明。

### Microsoft Edge 与浮槎

继续使用 MDM 原有的 Edge 扩展。启动 MDM，再用浮槎的 `--live` 模式连接同一实例。连接页会区分「未找到 MDM」「连不上 MDM」和「自动化 API 未开启」，不会启动 MDM、替你安装扩展或修改它的设置。

浮槎只能读取同一个 MDM 数据目录里的 `extension-seen`。有联络记录不代表扩展当前在线，没记录也不等于没安装。若在 Edge 转交给 MDM 的下载未出现，先确认任务已进入 MDM 列表。连接后的新任务可从「本次新增」查看；浮槎不会自动切换当前筛选，也不会把新任务一律标为 Edge 来源。
