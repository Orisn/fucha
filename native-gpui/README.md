# 浮槎 · GPUI 原生端

本目录是并行的 Rust 桌面客户端，不是 WebView，也不启动 Tauri、浏览器或下载服务。基线为 `Orisn/fucha` 的 `849416b0786854856737d1e45ac2b9911e246536`。独立工作区和锁文件不改变仓库原有的构建、安装包或下载核心。

## 先试界面

在 `native-gpui` 目录运行。使用仓库根目录钉住的 Rust **1.101.0**。客户端是单独的 Cargo 工作区，但从此目录运行同样遵循根目录的工具链和配置；无需修改全局默认。

```sh
rustup toolchain install 1.101.0 --profile minimal
cargo +1.101.0 run --locked -- --mock
cargo +1.101.0 run --locked -- --offline
cargo +1.101.0 test --locked
```

- 无参数或 `--mock`：模拟下载，可试暂停、继续、添加、队列、移除、删除确认与设置。只操作内存，不读取 MDM 配置，不请求输入的 URL，不创建下载文件。
- `--offline`：预览离线引导，可切入模拟模式，不发起连接。
- **只有显式传入 `--live` 才连接真实核心。** 在已有下载核心运行且用户已启用本机自动化 API 时运行 `cargo +1.101.0 run --locked -- --live`。此模式的操作会影响真实任务，确认“删除文件”将请求核心一并删除磁盘文件。请先用独立测试环境验证，不要用生产列表试删。

Windows 使用 MSVC Rust、Visual Studio C++ Build Tools 和 Windows SDK。Linux 需要可用的 X11 或 Wayland、图形驱动、字体及开发库（如 fontconfig、xkbcommon、xkbcommon-x11）。图形窗口需要桌面会话；GPUI 的无屏交互测试不需要显示器。首次构建会从 crates.io 下载依赖。

## 已实现

- 原生输入框、中文侧栏、品牌标记、状态和分类筛选、文件名与 URL 搜索、虚拟化列表、进度、速度、分类、可用空间和任务数。
- 新建任务支持 HTTP、HTTPS、FTP、磁力链接；可填文件名、目录、分类，选择立即开始或加入主队列。
- 单项暂停、继续或重试，队列启停；全部暂停、全部继续、清理已完成。**批量操作作用于全部任务，不限当前筛选**。移除记录和删除磁盘文件分开，均需确认。运行中的任务需先暂停。
- 浅色/深色偏好，保存目录预填；真实模式有系统目录选择器、文件定位和本机浏览器扩展接管记录。偏好仅保存到系统配置目录下的 `fucha-gpui/preferences.json`，不会改写核心设置。
- 断线保留旧列表、禁用写入并定时重连。核心连接身份改变时取消待确认操作；写请求不自动重试。
- **自动更新（Windows x64 预览）**：默认模拟模式（含双击启动）与 `--live` 模式默认在启动约 3 秒后检查一次 GitHub Releases，并在运行期间每 24 小时检查一次；可在设置中关闭“自动更新”开关或点击“检查更新”。“自动更新”开关会持久化到 `fucha-gpui/preferences.json`。发现新版本后自动下载并校验发布摘要（或 `SHA256SUMS.txt`），解包后检查 PE 是否为 Windows AMD64 GUI 程序，再暂存到 `%LOCALAPPDATA%\fucha-gpui\updates`。GitHub API 受限时会回退到 `releases.atom`，继续用 `SHA256SUMS.txt` 校验更新包。不会擅自重启：点击“重启并更新”后替换当前目录中的发布文件并启动新版本；新进程若启动后立即退出会自动回滚，旧文件以 `.fucha-old` 暂存并在启动后清理。`--offline` 模式不会访问网络。

## 接入边界

当前基线使用 `src-tauri/src/{lib,pump}.rs` 中的进程内核心，**并没有**旧版仓库说明里的 8484 HTTP 服务。原生端使用现有 `crates/ipc/src/{lib,api}.rs` 的本机单行 JSON 协议，不新开网络端口。仅 `--live` 读取 `MDM_DATA_DIR`、程序旁的 `data` 或系统数据目录中的 `misterdownloadmanager` 下的端点信息。非标准路径请显式设置 `MDM_DATA_DIR`。目的地址固定为 IPv4 回环，端口由本机核心提供；不显示令牌，也不自动开启自动化 API。

- 此目录同时构建普通预览客户端和 `standalone-distribution` 独立渠道。独立渠道自带受管核心、双 EXE 配对更新和显式选择的 Edge/Chrome 浏览器接管；普通预览仍可由原版浮槎提供核心，关闭原版也会断开原生端。独立版浏览器接管默认关闭，开启后只登记浮槎自己的宿主并释放内嵌扩展到 `%LOCALAPPDATA%\Fucha\browser-extension-v1`，不读取浏览器登录数据，不改 MDM。默认目录只对原生端新建任务预填，不是 MDM 的 General 全局目录。
- 独立版 Windows 运行时提供浮槎自己的系统托盘：左键双击或右键菜单“恢复浮槎”还原窗口，菜单“退出浮槎”先安全关闭内置核心再退出。设置中的“关闭窗口后继续在托盘运行”和“登录 Windows 时自动启动”均默认关闭；开启后台后关闭窗口只隐藏到托盘，关闭或托盘不可用时关闭窗口仍安全退出核心。开机启动只写当前用户 `FuchaStandalone`，指向稳定根入口 `fucha-gpui.exe --fucha-startup`，不指向 `.fucha-pairs` 版本目录，更新后路径不变，外部值不覆盖。普通二次启动唤醒已有窗口，`--fucha-startup` 二次启动静默退出；卸载清理浮槎自己的启动值和恢复标记。
- 列表每秒刷新一次，不接收 Tauri 私有通知；核心对新增请求的 `ok` 仅表示收到，不代表任务已经开始或成功。请在列表中确认。选择单项“删除文件”时务必核对路径。
- 自动化测试覆盖模拟状态、协议编解码、地址校验、GPUI 窗口点击、桌面托盘/后台状态机、恢复标记、内存注册表开机启动隔离，以及浏览器扩展单次 `suggest()`/超时回退、宿主邮箱和内存注册表隔离。真实 Windows 浏览器、真实托盘、真实 MDM 和实际网络下载仍须在隔离 Windows 用户与测试核心下验收。

依赖：[GPUI 0.3.0](https://docs.rs/gpui/0.3.0/gpui/) · [上游实现](https://github.com/zed-industries/gpui) · [GPUI Component 1.0](https://docs.rs/gpui-component/1.0.0/gpui_component/)。
许可沿用仓库 GPL-3.0-or-later；图标由 gpui-kit-assets 提供，分发二进制时请保留依赖的许可声明。

### 发布新的 Windows 预览

先递增 `native-gpui/Cargo.toml` 的 `version`、同步更新 `Cargo.lock` 并合入 `main`，再在 GitHub Actions 手动运行 `Fucha GPUI Windows Preview`（可选填写同一版本做额外校验）。工作流会生成 `Fucha-GPUI-Preview-<version>-windows-x64.zip` 与 `SHA256SUMS.txt`，并发布 `gpui-preview-<version>` prerelease；客户端据此发现更新，已存在的同版本 tag 不会覆盖。

### Microsoft Edge 与浮槎

继续使用 MDM 原有的 Edge 扩展。启动 MDM，再用浮槎的 `--live` 模式连接同一实例。连接页会区分「未找到 MDM」「连不上 MDM」和「自动化 API 未开启」，不会启动 MDM、替你安装扩展或修改它的设置。

浮槎只能读取同一个 MDM 数据目录里的 `extension-seen`。有联络记录不代表扩展当前在线，没记录也不等于没安装。若在 Edge 转交给 MDM 的下载未出现，先确认任务已进入 MDM 列表。连接后的新任务可从「本次新增」查看；浮槎不会自动切换当前筛选，也不会把新任务一律标为 Edge 来源。

### 界面动效

“添加下载”、设置和删除确认会在列表旁打开，不会清空原来的筛选或滚动位置。使用 Esc 或面板关闭按钮返回；保存成功的新增任务仍会回到全部下载。“设置 → 界面动效 → 减少动态效果”可关闭面板过渡。

### Windows 原生标题栏与快捷操作

浮槎保留 Windows 的原生标题栏、系统按钮、拖动、缩放和系统菜单。Windows 11 支持时，活动窗口的标题栏和应用颜色相呼应；高对比度、非活动窗口、系统与应用主题不同或不支持颜色设置时，继续使用系统配色。标题栏本身没有改写，也未把最小窗口宽度改成窄分屏尺寸。

列表把暂停、继续和重试留在每行，定位文件、移除记录和删除文件收在「更多操作」。按 Tab 可到达菜单按钮，Enter 打开，方向键选中；移除和删除仍需确认。添加面板可用键盘选择分类。

### GPUI Kit 组件规范（0.1.2 预览）

保留固定的 GPUI 0.3.0、GPUI Component 1.0.0 和 Kit Assets 1.0.0。直接使用已在锁文件中的 GPUI Base 1.0.0，不引入新版本或新的渲染后端。

- 设置里的「减少动态效果」用 GPUI Kit 开关，带中文标签、键盘焦点；Tab 聚焦，空格切换，点「保存」才应用。
- 下载行使用 GPUI Base 的进度角色、轨道和填充，轨道跟随主题。总量未知不向辅助技术假报 0%，原有字节数与百分比保留。不在每一次下载快照上播放进度过渡。
- 「自动更新」也用标准开关，保留原来的默认值、保存与取消逻辑；新版、已就绪、失败用不同的状态提示，重启安装仍需要确认。
- 船标、虚拟列表、菜单、原生窗口标题栏及下载核心不变。

参考：[GPUI Kit 1.0 文档](https://gpui-kit.com/docs/) · [Switch](https://github.com/longbridge/gpui-kit/blob/v1.0.0/crates/component/src/switch.rs) · [Base Progress](https://github.com/longbridge/gpui-kit/blob/v1.0.0/crates/base/src/progress.rs)。

### Windows 安装版与便携版

预览发布同时提供当前用户安装程序（`-setup.exe`）和便携 ZIP。安装版默认位于 `%LOCALAPPDATA%\Programs\Fucha GPUI Preview`，有独立的开始菜单快捷方式和卸载入口，不需要管理员权限。不安装、改动或卸载旧 MDM 与浏览器扩展；卸载也不清理浮槎的用户偏好或下载文件。

两个附件来自同一份已校验的文件树。安装版和便携版都沿用原来的 GitHub Releases ZIP 更新协议：校验后暂存，须点「重启并更新」才替换。Windows「已安装的应用」里显示的是最近运行安装程序时的版本，应用内显示实际版本。未来新增的便携文件不一定会被旧卸载程序跟踪。两种发布文件都未签名，发布页的 `SHA256SUMS.txt` 可核对文件完整性。

原生交互与无障碍约定见 [界面微动效](MOTION.md)。
