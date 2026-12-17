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
默认运行自己目录中的内置 Core，既不修改 Edge，也不安装或寻找旧 MDM。“开始”快捷
方式指向固定入口，由这个入口挑选当前完整且已确认的二进制配对。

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
   卸载删安装包登记的文件和自身快捷方式，保留 profile 和下载文件；新增的
   `.fucha-pairs` 可执行文件版本目录可能保留，不做宽范围递归卸载。要释放这部分
   空间，只在浮槎完全退出后，明确手动清理确认为独立版安装目录下的 `.fucha-pairs`。
   始终保留用户本地数据目录，里面才是任务和下载。

## Windows 验收门槛

- 干净 Windows 无 MDM 上，真实 Core 在回环夹具跑通暂停、进程退出、重启后的 Range
  和已知文件 SHA-256；测试不允许真实 URL 流量，也不读之前的用户 profile。
- 相同源版本的两个二进制在 ZIP/Setup 解包 SHA-256 完全一致。以当前用户安装并检查
  自己的 Start 菜单项，点击无参入口可连自己 Core，关闭后不遗留核心进程，再卸载时
  检查清单内容和测试下载文件保留、旧 MDM 状态未出现。
- 至少用连续两个独立版构建（不可拿旧 GPUI 0.1.2 代替）测试：成功切换后常规
  快捷方式打开新的一对；拒绝缺核心/不同来源/错误摘要；拒绝配对握手；杀掉候选初次
  普通启动，看常规快捷方式是否回到旧版，任务清单、已有文件和卸载行为不变。
- 原生界面、安装/卸载、Ctrl/Windows 系统关闭、以及 Windows 文件系统下的活跃版本
  替换没有实测时不能发布。单靠 Linux 的选择器和伪 PE fixture 只能证明事务逻辑，
  不能替代 Windows 的进程、权限和安装测试。

视频/图集、BT/种子、浏览器交接、RSS、完整调度、代理及其他未接入的功能仍明确标为
未验收。不要把初版打包当作 MDM 完整替代，也不要把两个应用的发布历史合并。

## 不发布的双版本整机彩排

`tools/standalone-two-gate.workflow.yml` 是未启用的审核模板。只在项目维护者允许
验证时，将其作为 `fucha-standalone-verify` 分支上**唯一**的 push 验证工作流；
若已有 `.github/workflows/fucha-standalone-validation.yml`，原地替换它，不另外
增加一个会重复构建的工作流。不合并主分支、不要发标签、不要使用发布 token。
一个标准 Windows runner 顺序执行两道门槛：

1. `verify-owned-windows.ps1 -TransferOnly` 用限定端口及文件的真实 MDM 引擎验
   HTTP 下载、暂停、进程退出、重开、Range、SHA-256。该进程受独立系统防火墙
   约束：必须有效启用所有 profile，只针对测试 EXE 的出站规则，IPv4 目的地址
   只排除 127.0.0.1，IPv6 全禁止。使用确定的 CIDR 表达，重新读 ActiveStore 并
   核对语义集合；不接受关键词或放宽条件。若 Windows 拒绝定义或 readback，不会
   启动夹具或发流量，也不会进入第二门槛。
2. `rehearse-standalone-windows.ps1` 本机构建固定测试 A/B，只验证不发布。在同一
   作业中通过经校验的安装包实际安装 A，测试摘要不符、真实 B Core 探测后故意拒绝
   B 窗口、B 普通程序退出早于 Core 确认、A→B 成功。之后重新通过原快捷方式选中 B、
   验证单实例锁和过期 Core 是否退出，卸载时再验用户任务清单和文件保留。产物验证
   只上传摘要和结果文本；没有 Release、GitHub 下载二进制或公网上传安装包。

`standalone-rehearsal` 是独立测试编译特性，不在正式 `standalone-distribution`
安装器或更新入口中。彩排包另有自己的 AppId、文件名前缀和 `track=rehearsal`
清单，正式发布只接受 `track=release`，即使把彩排 ZIP 改名并配上正确校验和，
生产安装脚本也拒绝它。测试版也禁用 GitHub 自动更新，只接受一次真正编译内置的
本地测试命令，并只读取 hosted Windows 临时根里的固定计划/候选文件。计划固定
B 的精确版本、本次干净提交和同一作业独立记下的 SHA-256/长度。复制并校验后，进入
和正式更新相同的受限 ZIP 解包、配对候选验证、普通 Core 确认及原子提交。

这些测试不会把坏包发到 GitHub；真实 GitHub 新资产的端到端下载只能在有正式资产后
验证。基础 Core 和双版本实测都成功仍不等于 MDM 所有功能已移植，不自动发布。
