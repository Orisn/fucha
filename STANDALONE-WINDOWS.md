# 浮槎独立版开发分支：Windows x64 本地构建与测试

这次把 GPUI 和浮槎自己的进程接到了一起：界面在开发模式下只启动同目录的内置核心，通过私有进程管道交换任务，不需要安装或启动老 MDM。**这是交给你验证的开发版，暂不是所有 MDM 功能都已接齐的成品。**

## 1. 在 PowerShell 编译并把两个 EXE 放在一起

先安好 Git、rustup、Visual Studio C++ Build Tools（含「使用 C++ 的桌面开发」）及 Windows SDK。请使用完整仓库；首次编译需要下载固定版本的 Rust 依赖。若已检出此分支，可跳过 clone 和 cd。

```powershell
git clone --branch fucha-standalone-dev https://github.com/Orisn/fucha.git fucha-standalone
Set-Location fucha-standalone

$target = 'x86_64-pc-windows-msvc'
rustup toolchain install 1.100.1 --profile minimal --target $target
if ($LASTEXITCODE) { throw 'Rust 工具链安装失败' }

$work = Join-Path $env:TEMP ('fucha-owned-test-' + [guid]::NewGuid().ToString('N'))
$guiBuild = Join-Path $work 'gui-build'
$coreBuild = Join-Path $work 'core-build'
$app = New-Item -ItemType Directory -Path (Join-Path $work 'launch') -Force

cargo +1.100.1 build --locked --release --target $target --target-dir $coreBuild -p mdm-core --features owned-runtime --bin fucha-owned-runtime
if ($LASTEXITCODE) { throw '内置核心编译失败' }

cargo +1.100.1 build --locked --release --target $target --target-dir $guiBuild --manifest-path native-gpui/Cargo.toml
if ($LASTEXITCODE) { throw 'GPUI 编译失败' }

Copy-Item (Join-Path $coreBuild "$target\release\fucha-owned-runtime.exe") $app.FullName
Copy-Item (Join-Path $guiBuild "$target\release\fucha-gpui.exe") $app.FullName
& (Join-Path $app.FullName 'fucha-gpui.exe') --owned-dev
```

`--owned-dev` 才会启动内置核心。不加参数还是模拟模式；`--live` 是旧的外接模式，**这次不要用它来测独立版**。两个 EXE 放在新临时目录，不会覆盖已安装的浮槎或 MDM。没有已安装 MDM 也可以试。

## 2. 先看连接，再用自己的测试文件

- 打开后底部应显示「浮槎内置核心 · 开发模式」，列表为空。先用测试 URL 勾选「加入主队列」，确认出现等待项；未主动点开始就不应下载。关闭界面后确认浮槎的内置进程退出。
- 每次运行使用全新的 `%LOCALAPPDATA%\Fucha\owned-runtime-dev\session-…\`，下载在该会话的 `downloads` 子目录，保留给你检查。只用测试文件；不加载老 MDM 的列表、配置或凭据，不安装 Edge 扩展，不注册宿主、不启用远程控制或监听端口。系统可能给下载文件标记网络来源，这是 MDM 的普通文件行为。
- 想试最小文件下载，可用自己电脑的回环夹具。第二个 PowerShell 窗口（可选，需要 Python 3）运行下面命令，再在浮槎添加 `http://127.0.0.1:8765/probe.txt`。确认文件内容后按 Ctrl+C 停止夹具。这个例子只验小文件，不证明断点续传。

```powershell
$fixture = Join-Path $env:TEMP ('fucha-fixture-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $fixture | Out-Null
Set-Content (Join-Path $fixture 'probe.txt') 'Fucha local fixture' -Encoding ascii
py -3 -m http.server --bind 127.0.0.1 --directory $fixture 8765
```

开发版不是强制回环的沙箱：用户主动启动普通任务时，内置核心会访问提交的地址，并可能按正常下载规则跟随重定向。所以验收请只用你可控的地址和无敏感数据的文件。

## 3. 这次没测过什么

GPUI 在 Linux 上已通过固定程序路径、严格消息格式和实际启动模拟子进程的三项测试。云电脑缺少锁定依赖 `arc-swap 1.9.3`，没有编译或运行真正的内置核心，也没有 Windows 实机、文件下载和续传结果。请把 Windows 构建或实际运行的首个错误带回来。

当前接入的是基础文件/FTP 路径、列表、暂停、继续和队列的开发实现。暂不持久化任务列表或验证重启续传，不支持删除磁盘文件；Edge、视频/图集、磁力/种子、完整调度、RSS、凭据和高级设置还没有接到这个开发模式。详见 [功能验收清单](notes/fucha-owned-integration.md)。
