# 浮槎独立版：Windows 安装与更新开发说明

本方案从 `b0d26dd` 独立核心验证代码继续开发。不是 0.1.2 GPUI 预览的升级，
不把当前外接 MDM 的版本自动变成独立版。早期 GPUI 更新标签、安装标识和原有
下载不变。这里只做独立版的安装/更新打包和回退，不声称功能已达到 MDM 对等。

## 产物和版本

- 独立标签形如 `gpui-standalone-preview-0.2.0-preview.1`，与
  `gpui-preview-0.1.2` 不相容。独立更新要求 GitHub 的确切源路径、确切标签、
  被标成预发布的版本，同时具备安装包、ZIP、校验和及两个资产的 GitHub 摘要。
- ZIP 与安装包里的主程序、内置核心、配对清单对应同一固定源码提交及工具链。
  `fucha-standalone-pair.json` 记录 Windows x64 的两份 EXE 哈希、源码 SHA、
  独立发布版本、私有管道格式和 profile schema。Core 和 GUI 握手时检查源码 SHA。
- 从该源码的干净 Git 工作树在 Windows x64 构建。需要 Microsoft C++ Build Tools、
  Windows SDK、Rust 1.100.1、Inno Setup 6。`Output` 使用仓库外的新空目录：

```powershell
$dist = Join-Path $env:TEMP ('fucha-standalone-package-' + [guid]::NewGuid().ToString('N'))
./native-gpui/tools/package-standalone-windows.ps1 -Output $dist -Version 0.2.0-preview.1
# 下面的集成验证要由干净的 GitHub-hosted Windows runner 执行：
./native-gpui/tools/package-standalone-setup.ps1 -Output $dist -Version 0.2.0-preview.1
```

脚本不发布 Release。安装版只跟已验证的 ZIP 组成同一套发布产物，不单独发布 ZIP。
首次安装按普通用户自己的本地程序目录操作，只创建独立版自己的快捷方式和卸载项。
默认运行自己目录中的内置 Core，不启用浏览器接管，不安装或寻找旧 MDM。“开始”快捷
方式指向固定入口，由这个入口挑选当前完整且已确认的二进制配对。

浏览器接管是显式选择项。设置中开启后，程序只写入浮槎自己的当前用户
`com.fucha.download_link` 宿主登记，并把内嵌的 Edge/Chrome MV3 扩展释放到
`%LOCALAPPDATA%\Fucha\browser-extension-v1`。宿主由稳定根入口
`fucha-gpui.exe` 的专用命令承载，不是 `.fucha-pairs` 中的某个版本，也不新增第三个
EXE，因此现有双 EXE 更新链和配对清单保持原样。扩展只有 `downloads`、
`nativeMessaging`、`contextMenus` 权限，不申请站点权限，不读取 Cookie、密码、
请求头、页面内容或浏览器资料目录。宿主只在核心确认接收后允许浏览器取消下载；
核心不可用、拒绝、宿主超时或取消失败时，浏览器下载继续完成，且取消失败不会擦除
下载记录。关闭开关、禁用或卸载会先撤销浮槎权限并清理自己的登记，不改 MDM 或其
他程序的宿主条目。

## 更新、失败回退、卸载和数据

1. 下载更新 ZIP 后先核对 GitHub 摘要和大小。解包限制文件大小、数量和预先约定的
   路径，不替换数据，也不接受另一条发布渠道。每个二进制都再与内部配对清单校验。
2. 用户确认重启后，让旧 Core 安全退出并刷盘。新两个 EXE 在同一内容寻址目录
   中准备完整，不在当前正在运行的 EXE 上原地覆盖。更新过程有独立安装锁，GUI 本身
   还有相同用户、相同浮槎 profile 的单实例锁和 Core 的独立锁。
3. 在切换前，新 Core 用只读方式打开**同一个**独立版 profile，验证队列能读、
   程序来源和管道版本匹配，不运行网络、下载、监听或写文件。对新 GUI 单独做原生
   窗口验证。失败或超时会等待受控子进程退出，旧清单及两个旧程序没有被换掉。
4. 一次性原子替换一个**暂待确认**的选择文件，再启动该版本的普通桌面入口。该入口
   等旧 GUI 释放单实例锁，实际连接 Core 并取得列表后完成确认。如果新版在普通
   握手之前停止，常规快捷方式忽略这一未确认的选择，下次启动会回到之前已验证的
   版本。更新后即刻无法启动该进程时，当前 GUI 会把选择文件恢复并重连旧 Core。
   新版已确认后发生的其他运行故障，不能假装是初始化失败；这时可以依靠保留的旧
   配对和经验证的手工复原流程。文件系统损坏、权限被外部改动不在保证范围内。
5. 更新不会读取旧 GPUI/MDM 数据，不允许独立版自动变更 profile schema。
   卸载删安装包登记的文件和自身快捷方式，并调用稳定入口的
   `--fucha-uninstall-cleanup` 清理浮槎自己的浏览器宿主登记、交接目录和扩展文件；
   保留 profile 和下载文件。新增的 `.fucha-pairs` 可执行文件版本目录可能保留，
   不做宽范围递归卸载。要释放这部分空间，只在浮槎完全退出后，明确手动清理确认
   为独立版安装目录下的 `.fucha-pairs`。始终保留用户本地数据目录，里面才是任务
   和下载。

## Windows 验收门槛

- 干净 Windows 无 MDM 上，真实 Core 在回环夹具跑通暂停、进程退出、重启后的 Range
  和已知文件 SHA-256；测试不允许真实 URL 流量，也不读之前的用户 profile。
- 相同源版本的两个二进制在 ZIP/Setup 解包 SHA-256 完全一致。以当前用户安装并检查
  自己的 Start 菜单项，点击无参入口可连自己 Core，关闭后不遗留核心进程，再卸载时
  检查清单内容和测试下载文件保留、旧 MDM 状态未出现。
- 至少用连续两个独立版构建（不可拿旧 GPUI 0.1.2 代替）测试：成功切换后常规
  快捷方式打开新的一对；拒绝缺核心/不同来源/错误摘要；拒绝配对握手；杀掉候选初次
  普通启动，看常规快捷方式是否回到旧版，任务清单、已有文件和卸载行为不变。
- 浏览器接管需在隔离 Windows 用户中显式开启，用真实 Edge/Chrome 加载释放出的
  扩展验证：核心接收后浏览器下载取消；核心不可用、宿主超时或取消失败时浏览器
  继续下载且不擦除记录；宿主登记始终指向稳定根 `fucha-gpui.exe`；MDM 的宿主和
  扩展条目保持不变；关闭开关和卸载只清理浮槎自己的配置。
- 原生界面、安装/卸载、Ctrl/Windows 系统关闭、以及 Windows 文件系统下的活跃版本
  替换没有实测时不能发布。单靠 Linux 的选择器和伪 PE fixture 只能证明事务逻辑，
  不能替代 Windows 的进程、权限和安装测试。

视频/图集、BT/种子、RSS、完整调度、代理及其他未接入的功能仍明确标为未验收。
不要把初版打包当作 MDM 完整替代，也不要把两个应用的发布历史合并。


本主分支不包含验证分支的 CI 配置或合成测试工具。普通 Windows x64 编译
使用 PowerShell 7、MSVC Build Tools/Windows SDK 与 Rust 1.100.1。
按两个清单分别执行 `cargo +1.100.1 fetch --locked --target x86_64-pc-windows-msvc --manifest-path <Cargo.toml>`，
再运行便携包命令并加 `-Offline`。浏览器原生宿主和扩展脚本内嵌在
`fucha-gpui.exe`，不增加第三个发布 EXE；公开媒体配套工具需在设置中手动准备。
安装器的受控安装及卸载验证依然需要干净的独立 Windows 环境。
