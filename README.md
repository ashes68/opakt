# Opakt

一个干净、安静的本地归档解压工具，基于自研开源归档格式 **Pakt**（[Pakt 引擎与格式仓库](https://github.com/ashes68/pakt)）构建。

支持查看 `.pakt` 文件内容、校验完整性、解压全部或选中的文件，解压过程带实时进度条，随时可以取消。软件完全在本地离线运行，不上传文件，也没有广告和捆绑安装。

> **当前版本：v0.1.0-preview.1（Windows 预览版）**
> 预览版仍在早期开发阶段，目前提供「查看 + 校验 + 解压」能力，暂不支持新建压缩包或解压 ZIP / 7z / RAR。欢迎试用并反馈问题！

---

## 下载与安装（Windows 10 / 11，64 位）

前往 **[Releases 发布页](https://github.com/ashes68/opakt/releases)** 下载最新版本，或直接下载当前预览版（[v0.1.0-preview.1](https://github.com/ashes68/opakt/releases/tag/v0.1.0-preview.1)）：

| 版本类型 | 下载文件 | 适合人群与使用方式 |
|---|---|---|
| **安装版（推荐）** | [`Opakt_0.1.0-preview.1_x64-setup.exe`](https://github.com/ashes68/opakt/releases/download/v0.1.0-preview.1/Opakt_0.1.0-preview.1_x64-setup.exe) | 双击运行安装向导（支持简体中文）。默认安装到当前用户目录，**不需要管理员权限**，自动创建开始菜单和桌面快捷方式，可在系统「设置 → 应用」中正常卸载 |
| **免安装便携版** | [`Opakt_0.1.0-preview.1_x64-portable.zip`](https://github.com/ashes68/opakt/releases/download/v0.1.0-preview.1/Opakt_0.1.0-preview.1_x64-portable.zip) | 解压 zip 后双击里面的 `Opakt.exe` 直接运行。不写入注册表，可放在 U 盘或任意文件夹随身带走 |

每个发布文件旁边都附带了 SHA256 校验值，下载后可以在 PowerShell 中运行 `Get-FileHash 文件路径` 核对文件是否完整。

### 没有 .pakt 文件？下载示例归档试手

刚接触 `.pakt` 格式也不用急，发布页附带了两个现成的测试小归档（都来自开源 Pakt 项目的公开测试样例）：

- [明文示例 sample-plain.pakt](https://github.com/ashes68/opakt/releases/download/v0.1.0-preview.1/sample-plain.pakt)：无需口令，打开即可浏览、整档校验和解压（里面含中文路径和说明文本）。
- [口令加密示例 sample-encrypted.pakt](https://github.com/ashes68/opakt/releases/download/v0.1.0-preview.1/sample-encrypted.pakt)：打开后在左侧口令框输入 **`p0a-demo-pass`** 解锁，可以测试加密解锁和解压流程。

### 运行前请注意两点

1. **需要微软官方 WebView2 运行时（一般系统已自带）**
   Opakt 使用 Windows 自带的 WebView2 渲染界面。Windows 11 和大多数较新的 Windows 10 已经预装官方 WebView2 运行时；如果系统没有，安装包会引导你自动下载安装。
   **如果你用的是精简版系统，或者以前装过第三方「精简版 / 魔改版 WebView2」**，可能会导致窗口无法启动或卡顿黑屏。建议先卸载第三方修改版，从微软官网安装原版运行时：
   👉 [微软官方 WebView2 下载页](https://developer.microsoft.com/zh-cn/microsoft-edge/webview2/)（选择 *Evergreen Standalone Installer (x64)* 离线安装包即可）。

2. **首次打开可能弹出蓝色「Windows 已保护你的电脑」提示**
   预览版没有购买商业代码签名证书，SmartScreen 会对新发布的未签名软件弹出提示。点击 **「更多信息」→「仍要运行」** 即可正常启动。如果你不放心，欢迎核对上方 SHA256 值，或者按照下方「从源码构建」自己动手编译。

---

## 功能特点

- **查看与搜索归档内容**：打开 `.pakt` 文件即可浏览内部目录和文件，支持按路径实时筛选，显示文件大小、修改时间等信息。
- **支持口令加密归档**：遇到加密的 `.pakt` 文件，输入口令即可解锁查看和解压。口令只在本次使用期间保留在内存中，不会被保存或上传。
- **整档完整性校验**：一键校验整个归档的数据块和完整性校验树（Merkle 根），确认文件没有损坏或被篡改。界面会把「能打开看目录」和「整档校验通过」分开显示，不混淆结论。
- **灵活解压，不覆盖你的文件**：支持「全部提取」（写入前先自动做整档校验）和勾选部分文件「提取所选」。目标位置已经存在同名文件时会直接停止并提示，**绝不覆盖你已有的文件**。
- **实时进度条与随时取消**：解压过程显示进度条和已处理字节数。点「取消」后，当前文件处理完就会停下；**已经解压好的文件会保留**，没写完的临时文件会自动清理，不会留下半截文件。
- **看得懂的校验说明**：如果归档带有签名，软件会如实告诉你签名密码学验证是否通过，同时说明「当前没有配置可信公钥来源，不代表发布者身份已确认」，不会夸大地标一个「绝对安全」。

## 界面预览

支持跟随系统自动切换浅色 / 深色主题，也可以手动锁定浅色或深色。

| 浅色主题（文件列表） | 深色主题（文件列表） |
|---|---|
| ![浅色主题](docs/screenshots/public/overview-light.png) | ![深色主题](docs/screenshots/public/overview-dark.png) |

| 主题切换菜单（跟随系统 / 浅色 / 深色） | 解压进度与随时取消 |
|---|---|
| ![主题菜单](docs/screenshots/public/theme-menu.png) | ![提取进度](docs/screenshots/public/progress-light.png) |

## 使用步骤

1. 打开 Opakt，点击右上角或中间的 **「打开 .pakt…」**，选择一个 `.pakt` 归档文件（也可以在 Releases 里下载测试归档试手）。
2. 如果文件加了口令，在左侧输入口令并解锁。
3. 在文件列表中：
   - 想检查整个文件是否完好，点左侧的 **「整档校验」**。
   - 想全部解压，点 **「全部提取…」**；只想要其中几个文件，勾选它们后点 **「提取所选 (N)…」**。
4. 选择保存到哪个文件夹。解压过程中可以看进度条，不需要了就点 **「取消」**。

## 当前预览版的限制（请知悉）

- **格式支持**：目前只支持 `.pakt` 格式，暂不支持 ZIP、7z、RAR 的解压，也不支持把文件打包成压缩包（打包功能已在开发路线中，后续版本开放）。
- **操作系统**：本次只提供 **Windows 10/11 x64** 的安装包和便携版。界面主题与自适应布局已为 macOS、Linux、Android、iOS 预留了基础设计，但这些平台尚未发布可安装版本。
- **试用性质**：预览版用于测试功能和收集体验反馈。用于重要数据备份前，请自行保留好原始文件副本。遇到 Bug 或有想要的功能，欢迎在 GitHub 的 [Issues](https://github.com/ashes68/opakt/issues) 中反馈。

## 从源码构建

如果你想自己编译 Opakt：

### 环境准备

- Windows 10/11 x64 + Visual Studio Build Tools（C++ 桌面开发工作负载）
- [Rust](https://rustup.rs/)（项目根目录 `rust-toolchain.toml` 固定使用 Rust `1.100.1`，含 `rustfmt` 与 `clippy`）
- Node.js `22` 与 npm
- 微软官方 Edge WebView2 运行时

压缩与加密核心通过 crates.io 依赖开源项目 [`pakt-engine`](https://github.com/ashes68/pakt)（精确锁定 `=0.0.0-preview.2`），构建时**不需要**手动克隆 Pakt 仓库。

### 构建步骤

```powershell
# 1. 克隆仓库
git clone https://github.com/ashes68/opakt.git
cd opakt

# 2. 安装前端依赖并构建
Push-Location apps/desktop
npm ci
npm run build

# 3. 构建 Release 可执行文件与 NSIS 安装包（当前配置默认只打 NSIS）
npm run tauri -- build
```

构建产物位置：

- 免安装主程序：`target/release/opakt-desktop.exe`（双击直接运行）
- 安装包：`target/release/bundle/nsis/Opakt_0.1.0-preview.1_x64-setup.exe`

开发调试模式（带热更新，仅供开发使用）：

```powershell
Push-Location apps/desktop
npm run tauri dev
```

## 代码结构与开源说明

```text
crates/opakt-pakt/    对 Pakt 引擎读侧、校验与受控提取接口的安全封装
crates/opakt-bridge/  与界面无关的业务桥接层（文件选择会话、进度事件、取消控制、报告数据结构）
apps/desktop/         桌面应用外壳（Tauri 2 + TypeScript 前端 + Vite）
tests/fixtures/       测试用 .pakt 归档（明文与口令加密样例，口令为 p0a-demo-pass）
tools/                启动冒烟、交互模拟、响应式与主题回归测试脚本
```

底层归档格式、压缩与加密算法、格式规范与黄金测试向量均在 Pakt 仓库维护：[https://github.com/ashes68/pakt](https://github.com/ashes68/pakt)。

## 许可证

Opakt 源码以 **MIT 或 Apache License 2.0 双许可证** 开源发布，你可以任选其一使用：

- [MIT License](LICENSE-MIT)
- [Apache License 2.0](LICENSE-APACHE)

第三方依赖各自遵循其原有许可证。
