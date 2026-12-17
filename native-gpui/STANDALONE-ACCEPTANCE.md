# 浮槎独立核心：开发与验收说明

本分支把 GPUI Kit 主线和 vendored MDM 的真实 Core 进程接起来。它不是 0.1.2 安装包的更新，不是可发布的成品，也不自动导入 MDM 数据。

## Windows 开发构建

在仓库根目录运行（需 VS C++ Build Tools、Windows SDK 和 Rust 1.100.1）：

```powershell
$target = 'x86_64-pc-windows-msvc'
rustup toolchain install 1.100.1 --profile minimal --target $target
$work = Join-Path $env:TEMP ('fucha-standalone-' + [guid]::NewGuid().ToString('N'))
$bin = New-Item -ItemType Directory -Path (Join-Path $work 'app')
$build = Join-Path $work 'target'
cargo +1.100.1 build --locked --release --target $target --target-dir $build -p mdm-core --features owned-runtime --bin fucha-owned-runtime
if ($LASTEXITCODE) { throw '内置核心构建失败' }
Copy-Item (Join-Path $build "$target\release\fucha-owned-runtime.exe") $bin.FullName
cargo +1.100.1 build --locked --release --target $target --target-dir $build --manifest-path native-gpui/Cargo.toml --features standalone
if ($LASTEXITCODE) { throw 'GPUI 构建失败' }
Copy-Item (Join-Path $build "$target\release\fucha-gpui.exe") $bin.FullName
& (Join-Path $bin.FullName 'fucha-gpui.exe')
```

安装版还没有发布。以上构建双击 / 无参只用同目录的浮槎核心，没有 MDM 回退；`--offline` 和 `--mock` 则是主动选择的断开/模拟。老 GPUI 预览的构建默认行为和 GitHub 自动更新完全不变。

普通开发构建只从 `%LOCALAPPDATA%\Fucha\owned-core-dev-v1` 读取自己的内容。显式操作创建的任务和续传状态归这个目录，不读旧 MDM 的设置或下载清单，不注册浏览器，不主动监听。保存的是可续传的完整 URL，含 URL 自身可能携带的签名参数；它们只落在每用户私有配置和续传文件里，不进测试日志。暂不接受任意目标目录、配置迁移或旧凭据；不要用真实资料验收。

关闭窗口会等待同目录核心停止、刷盘和退出；崩溃后待恢复任务回到已暂停，不会主动下载。无效或不匹配的部分文件不覆盖。对某些文件，服务器不支持 Range／校验不匹配时，不能保证有断点续传。

## 验收范围和已知缺口

| 真实 MDM 能力 | 独立版状态 |
| --- | --- |
| 本机 Core、设备自己的清单、停启和恢复 | 代码已接；需要先通过 Windows 精确依赖构建，以及真实 Core 无参冷启动、关闭、重开和 Range 验收。 |
| HTTP/HTTPS/普通文件、FTP/FTPS、主队列 | 代码接的是 vendored 引擎，不是新造下载器。最先验固定 HTTP 地址、排队、暂停、进程退出、重启、非零 Range 和 SHA-256。HTTPS、FTP、代理、手工路径和批量在这里没有通过实测；删磁盘文件在当前宿主明确禁用。 |
| 浏览器扩展与下载交接 | 未接通。需浮槎自己专用 native host 与明确选用，不覆盖 MDM 同名宿主，不默认装扩展。 |
| 磁力/BT、做种、选文件 | 底层 vendored 源码存在；没有进入浮槎宿主和 GPUI。需重新接入 Session/快照/选项，默认不额外开放远程端口。 |
| 视频及字幕、图集、网站抓取 | vendored Core 和工具实现存在；未打包常用助手、未接前端选择，也没有发布许可清点或测试。 |
| RSS、定时/限速、凭据、Debrid、代理/PAC、远程控制 | 未接通；不运行旧 App 或后台任务来补这些功能，不获取旧凭据。 |
| Windows 安装、预览渠道、回滚 | 现有 0.1.2 保持原状。新的发布门槛：独立安装目录/AppId，两个 EXE 同一已核验的 ZIP 和 installer，二进制和上游许可证/源码说明完整，ZIP 的安全解包明确要求同版本核心，双方完成握手再提交更新并能故障回滚。尚未制作、安装或验收，不发只有前端的替代包。 |

验收模板在 `tools/standalone-validation.workflow.yml`，当前不在 Actions 配置路径，不能启动。评审后只在 `fucha-standalone-verify` 放置该只读工作流。Windows 脚本只允许受控 GitHub-hosted runner，须在开始传输前通过针对夹具核心 EXE 的有效系统出站策略检查。构建专用测试特性后，App 和真实 Core 用相同的私有 stdio 路径；传输层仍强制恰好一个数值 IPv4 回环端口和文件、无代理或 DNS、禁止跨地址或跳转，完整断点后核对已知内容。它不应在普通 UI 或你自己的 Windows 配置里执行。proof artifact 只有验证文本，不是安装包，也不发布 GitHub Release。
