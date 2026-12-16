# 浮槎：独立版开发分支 · Windows x64 构建

这个分支用于本地构建和审查。它保留原有界面和 MDM 源码，并加入浮槎自有引擎的启动与凭据隔离基础。**还不是能独立下载的完整应用，也不是安装包或 Release。**

## 在仓库根目录用 PowerShell 构建

需要 Visual Studio C++ Build Tools（Desktop development with C++）及 Windows SDK、Git、rustup。首次构建需要获取锁定的 Rust 依赖。使用完整仓库，勿只下载子目录：`standalone-engine` 构建时会校验并复用仓库内的 MDM 分段代码。

```powershell
rustup toolchain install 1.100.1 --profile minimal --target x86_64-pc-windows-msvc

# GPUI 原生桌面界面
cargo +1.100.1 build --locked --release --target x86_64-pc-windows-msvc --manifest-path native-gpui/Cargo.toml

# 不依赖另行安装 MDM 的离线独立启动验证程序
cargo +1.100.1 build --locked --release --target x86_64-pc-windows-msvc --manifest-path standalone-engine/Cargo.toml --features managed-smoke
```

不设置 `CARGO_TARGET_DIR` 时，产物分别是：

- `native-gpui/target/x86_64-pc-windows-msvc/release/fucha-gpui.exe`：直接运行或加 `--mock` 可试界面，不会实际下载。现有 `--live` 仍连接额外运行的 MDM/兼容核心，不是独立模式。
- `standalone-engine/target/x86_64-pc-windows-msvc/release/fucha-managed-engine.exe`：无界面、无网络的工程验证程序，需要专用新目录和父进程管道（见 [standalone-engine/README.md](standalone-engine/README.md)），不是可双击使用的下载引擎。不要指向现有 MDM 数据。

这两个程序**尚未接通**。独立启动验证程序复用真实 MDM 分段算法，对模拟数据验证分段与恢复，没有发出请求；`mdm-core` 的空白会话与禁用凭据入口也尚未接入 GPUI。旧 MDM 配置、凭据和 Edge 扩展不会由验证程序读取或迁移。真实传输、续传、Edge 与完整功能仍待接入和验收。

## 已验证与未验证

此前 Linux 启动验证通过 26 项测试（含 2 项独立进程管道测试）；该验证程序 Windows MSVC 目标通过类型检查，未在 Windows 执行。核心凭据策略通过定向测试，完整 `mdm-core` 集成测试尚未执行；它在云端缺少固定依赖。没有在本次提交启动云端构建、Actions 或发布。

详见 [原生界面说明](native-gpui/README.md) 和 [核心启动设计](notes/fucha-managed-core.md)。
