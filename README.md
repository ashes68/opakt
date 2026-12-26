# Opakt

一个干净、安静的本地归档工具，基于自研开源归档格式 **Pakt**（[Pakt 引擎与格式仓库](https://github.com/ashes68/pakt)）构建。

支持新建 `.pakt` 压缩包（可加口令加密）、查看归档内容、校验完整性，以及解压全部或选中的文件。打包和解压过程都有实时进度条，随时可以取消。软件默认完全在本地离线运行，不上传文件，也没有广告和捆绑安装；更新日志随软件内置，只有当你主动点击「联网同步」时才会连接 GitHub 拉取线上发布说明。

> **当前版本：v0.1.0-preview.2（Windows 预览版）**
> 预览版仍在早期开发阶段：目前已支持 `.pakt` 格式的**新建打包、口令加密、查看、校验和解压**，暂不支持解压或打包 ZIP / 7z / RAR 等其它格式。欢迎试用并反馈问题！

---

## 下载与安装（Windows 10 / 11，64 位）

前往 **[Releases 发布页](https://github.com/ashes68/opakt/releases)** 查看各版本，或直接下载当前预览版（[v0.1.0-preview.2](https://github.com/ashes68/opakt/releases/tag/v0.1.0-preview.2)）：

| 版本类型 | 下载文件 | 适合人群与使用方式 |
|---|---|---|
| **安装版（推荐）** | [`Opakt_0.1.0-preview.2_x64-setup.exe`](https://github.com/ashes68/opakt/releases/download/v0.1.0-preview.2/Opakt_0.1.0-preview.2_x64-setup.exe) | 双击运行安装向导（支持简体中文）。默认安装到当前用户目录，**不需要管理员权限**，自动创建开始菜单和桌面快捷方式，可在系统「设置 → 应用」中正常卸载 |
| **免安装便携版** | [`Opakt_0.1.0-preview.2_x64-portable.zip`](https://github.com/ashes68/opakt/releases/download/v0.1.0-preview.2/Opakt_0.1.0-preview.2_x64-portable.zip) | 解压 zip 后双击里面的 `Opakt.exe` 直接运行。不写入注册表，可放在 U 盘或任意文件夹随身带走 |

发布说明中附有每个文件的 SHA256 校验值，下载后可以在 PowerShell 中运行 `Get-FileHash 文件路径` 核对文件是否完整。

### 没有 .pakt 文件？下载示例归档试手

刚接触 `.pakt` 格式也不用急，发布页附带了两个现成的测试小归档（来自开源 Pakt 项目的测试样例）：

- [明文示例 sample-plain.pakt](https://github.com/ashes68/opakt/releases/download/v0.1.0-preview.2/sample-plain.pakt)：无需口令，打开即可浏览、整档校验和解压（里面含中文路径和说明文本）。
- [口令加密示例 sample-encrypted.pakt](https://github.com/ashes68/opakt/releases/download/v0.1.0-preview.2/sample-encrypted.pakt)：打开后在左侧口令框输入 **`p0a-demo-pass`** 解锁，可以测试加密解锁和解压流程。

当然你也可以直接点顶栏的 **「新建压缩包…」**，把电脑里现有的几个文件或文件夹打包成第一个 `.pakt` 压缩包来试手！

### 运行前请注意两点

1. **需要微软官方 WebView2 运行时（一般系统已自带）**
   Opakt 使用 Windows 自带的 WebView2 渲染界面。Windows 11 和大多数较新的 Windows 10 已经预装官方 WebView2 运行时；如果系统没有，安装包会引导你自动下载安装。
   **如果你用的是精简版系统，或者以前装过第三方「精简版 / 魔改版 WebView2」**，可能会导致窗口无法启动或卡顿黑屏。建议先卸载第三方修改版，从微软官网安装原版运行时：
   👉 [微软官方 WebView2 下载页](https://developer.microsoft.com/zh-cn/microsoft-edge/webview2/)（选择 *Evergreen Standalone Installer (x64)* 离线安装包即可）。

2. **首次打开可能弹出蓝色「Windows 已保护你的电脑」提示**
   预览版没有购买商业代码签名证书，SmartScreen 会对新发布的未签名软件弹出提示。点击 **「更多信息」→「仍要运行」** 即可正常启动。如果你不放心，欢迎核对上方 SHA256 值，或者按照下方「从源码构建」自己动手编译。

---

## 功能特点

- **新建压缩包，与 Pakt 打包规则对齐**：点击右上角 **「新建压缩包…」**，可以同时添加多个文件和文件夹一起打包；打包后每个源会作为压缩包内的顶层条目存放，**原始文件不会被修改**。
- **丰富的打包选项**：
  - **压缩方式**：默认「自动」（采用 PaktLZ 快速压缩，兼顾速度与压缩率），也可手动选择 PaktLZ、Zstandard（Zstd）、XZ（压缩率更高、耗时更长）或「仅存储（不压缩）」；还支持「逐块自动竞争编码（compete）」和「训练共享字典」（适合大量相似小文件，未达触发条件会自动按普通模式打包并在报告中说明）。
  - **口令加密**：可选「不加密」或「口令加密」，口令输入后可勾选「显示口令」方便核对。
  - **纠错保护（FEC）**：可开启 Reed-Solomon 纠错条带提高抗损坏能力。注意 Pakt 规则要求数据量至少凑满一个完整数据条带，文件太小仍开启会被拒绝（提示参数错误 `E_ARG`），不会留下坏包。
- **安全不覆盖、失败不留半截包**：不会覆盖已有同名文件——即使你在 Windows「另存为」对话框里选择了已有文件，Opakt 也会再次拒绝并请你换一个新文件名。打包在独立临时文件中完成，只有完整写好并落盘后才生成正式压缩包；**中途取消或失败都不会留下未写完的压缩包，临时文件会自动清理**。
- **打包报告与体积对比**：打包完成后直接显示原始大小、压缩包大小、体积缩小比例、压缩方式、是否加密、Merkle 根等信息；点击报告里的 **「在列表中打开此压缩包」** 可以立即查看成员并做整档校验。
- **查看与搜索归档内容**：打开 `.pakt` 文件即可浏览内部目录和文件，支持按路径实时筛选，显示文件大小、修改时间等信息。
- **整档完整性校验**：一键校验整个归档的数据块和完整性校验树（Merkle 根），确认文件没有损坏或被篡改。界面会把「能打开看目录」和「整档校验通过」分开显示，不混淆结论。
- **灵活解压，不覆盖你的文件**：支持「全部提取」（写入前先自动做整档校验）和勾选部分文件「提取所选」。目标位置已经存在同名文件时会直接停止并提示，绝不覆盖你已有的文件。
- **实时进度条与随时取消**：打包、校验和解压过程都显示进度条和字节进度，随时可点「取消」。解压取消时，**已经解压好的文件会保留**，没写完的临时文件会被清理。
- **看得懂的校验说明**：如果归档带有签名，软件会如实告诉你签名密码学验证是否通过，同时说明「当前没有配置可信公钥来源，不代表发布者身份已确认」，不会夸大地标一个「绝对安全」。
- **版本与更新日志（离线可看，按需同步）**：点击顶栏的版本号徽标，或右下角的 **「更新日志 · 版本号」**，即可打开「版本与更新日志」窗口。
  - **离线可用**：发布说明在编译时直接嵌入程序本体（同步保存在仓库根目录的 [`CHANGELOG.md`](CHANGELOG.md)），断网、无网或使用免安装便携版都能直接查看。手动同步过的日志还会保存在本机离线缓存里；如果之后软件升级自带了更新的日志，会自动优先展示新版本自带的内容。
  - **只在主动点击时联网**：打开弹窗、查看列表都**不会自动联网**。只有点击 **「联网同步」** 才会通过 Windows 系统网络组件（WinHTTP，走系统代理与证书校验）读取 GitHub Releases（包含预览版），若接口触发限流或暂不可用会自动改用公开的 Atom 订阅源。同步失败时只在该窗口内给出提示，绝不打断正在进行的打包或解压。
  - **来源诚实透明**：界面会明确标出当前显示的是「随包内置」「本地缓存」还是「GitHub 在线」，并提供 **「清除本地缓存」** 一键回到纯内置版本。软件不会自动检查更新、不会自动下载安装包，也不会上传任何数据。

### 文件关联、国内网络与「关于」补充说明

- **双击 `.pakt` 直接用 Opakt 打开**：在右上角 **「设置」（齿轮图标）→「文件默认打开方式」** 中可将 Opakt 设为 `.pakt` 默认程序、加入右键「打开方式」列表，或调起 Windows 原生「打开方式」窗口。关联只写入当前用户（`HKCU`），**不需要管理员权限**，也不改写受系统保护的 `UserChoice`；只有你主动点击时才会修改关联，未点击前程序运行本身不会写注册表。
  - Windows 若已锁定默认应用选择，设置页会如实提示并引导你通过「系统选择窗口…」或「默认应用页」确认，不会伪装已修改成功。
  - Opakt 已运行时再双击另一个 `.pakt`，会自动切回已有窗口并载入新归档（不重复开一堆窗口）；正在打包/解压时会等当前操作完成后再打开。
  - ZIP / 7z / RAR 等格式在设置页中仅以「开发中」说明展示，当前版本不能误设为它们的默认程序。
- **国内网络下的更新日志与检查更新**：「更新日志 → 联网同步」和「设置 → 关于 → 检查更新」共用同一套国内友好的多源获取通道：在「设置 → 网络与更新源」可选 **自动选择（推荐）/ 加速镜像优先 / 仅 GitHub 官方直连**（默认「自动选择」：优先 GitHub 官方接口，超时、连接重置或触发匿名限流时自动切换国内加速镜像与公开 Atom 源，仍然只在你主动点击时才联网）。
- **检查更新与 Logo 位置**：点击右下角状态栏的 **「关于」** 打开「关于 Opakt」窗口（预留有独立程序 Logo 位置）。打开窗口本身**不会自动联网**；点击 **「检查更新」** 才会与 GitHub 最新发布（含预览版，过滤草稿）核对，如实区分「已是最新」「发现新版本」「联网检查未完成」。国内直连慢时可一键选择「加速打开发布页」用浏览器下载。
## 界面预览

支持跟随系统自动切换浅色 / 深色主题，也可以手动锁定浅色或深色。

| 浅色主题（查看与整档校验） | 深色主题（查看与整档校验） |
|---|---|
| ![浅色主题](docs/screenshots/public/overview-light.png) | ![深色主题](docs/screenshots/public/overview-dark.png) |

| 新建压缩包（源列表、加密与压缩选项） | 打包进行中（实时进度与取消） |
|---|---|
| ![新建压缩包](docs/screenshots/public/pack-dialog-light.png) | ![打包进度](docs/screenshots/public/pack-progress-dark.png) |

| 打包报告与一键打开 | 主题切换菜单（跟随系统 / 浅色 / 深色） |
|---|---|
| ![打包报告](docs/screenshots/public/pack-report-light.png) | ![主题菜单](docs/screenshots/public/theme-menu.png) |

## 使用步骤

### 新建一个压缩包

1. 点击右上角 **「新建压缩包…」**。
2. 点击 **「添加文件…」** 或 **「添加文件夹…」** 选择要打包的内容（可多次添加，重复添加同一项会自动去重，点「移除」可删掉误加的项）。
3. 点击 **「选择保存位置…」** 选择新压缩包保存到哪里、叫什么名字（会自动根据第一个源名称建议文件名）。
4. 按需选择是否「口令加密」、压缩方式和纠错保护（不确定就用默认「自动」即可），然后点击 **「开始打包」**。
5. 等待底部进度条走完，在「打包报告」里查看体积对比；可以直接点 **「在列表中打开此压缩包」** 检查结果。

### 解压或查看现有压缩包

1. 点击右上角或中间的 **「打开 .pakt…」**，选择一个 `.pakt` 归档文件（也可以在 Releases 里下载测试归档试手）。
2. 如果文件加了口令，在左侧输入口令并解锁。
3. 在文件列表中：
   - 想检查整个文件是否完好，点左侧的 **「整档校验」**。
   - 想全部解压，点 **「全部提取…」**；只想要其中几个文件，勾选它们后点 **「提取所选 (N)…」**。
4. 选择保存到哪个文件夹。解压过程中可以看进度条，不需要了就点 **「取消」**。

## 当前预览版的限制（请知悉）

- **格式支持**：目前只支持 `.pakt` 格式，暂不支持 ZIP、7z、RAR 的解压或打包。
- **打包能力边界**：当前「新建压缩包」支持明文和口令加密，固定使用 Pakt 的严格路径规则（`portable`，拒绝符号链接与非法路径名），**暂不附带签名块**，也暂未开放收件人公钥加密和签名密钥选择（报告中会如实注明未附带签名）。通过 Pakt 命令行（CLI）打包的高级参数仍可在 Pakt 项目中使用。
- **纠错保护（FEC）的数据量要求**：按 Pakt 设计，开启 FEC 后至少需要凑满一个完整条带的数据量（例如标准 16:2 档条带较大）。小包开启 FEC 可能会被引擎以 `E_ARG` 拒绝并给出提示，这不是故障，关闭 FEC 或换用 4:2 档即可。
- **操作系统**：本次只提供 **Windows 10/11 x64** 的安装包和便携版。界面主题、自适应布局与精简模式已为 macOS、Linux、Android、iOS 预留了基础设计，但这些平台尚未发布可安装版本，且移动端的新建打包文件选择器尚未接入。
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
- 安装包：`target/release/bundle/nsis/Opakt_0.1.0-preview.2_x64-setup.exe`

开发调试模式（带热更新，仅供开发使用）：

```powershell
Push-Location apps/desktop
npm run tauri dev
```

### 更新日志与版本号同步（发版维护）

仓库根目录的 [`CHANGELOG.md`](CHANGELOG.md) 是随程序内置的离线更新日志快照，与 GitHub Releases 保持同步（包含 prerelease，自动跳过草稿与非语义化版本 tag）：

```powershell
# 从 GitHub 拉取最新 Release 更新 CHANGELOG.md（优先 API，失败/限流自动回退公开 Atom 源）
# 可选：设置环境变量 GITHUB_TOKEN 或 GH_TOKEN 提高发版时的 API 额度（仅脚本读取，软件本体不使用 token）
node tools/sync-changelog.mjs

# 离线自测脚本逻辑（不访问网络、不写文件）
node tools/sync-changelog.mjs --self-test

# 发版前校验：Cargo.toml / tauri.conf.json / package.json 三处版本号一致，且快照与线上一致
node tools/sync-changelog.mjs --check
```

`CHANGELOG.md` 中 `<!-- opakt-releases:begin -->` 到 `<!-- opakt-releases:end -->` 之间为受管区块，发版时请让脚本自动更新这一段；标记之外的手写说明（如「未发布计划」）会原样保留且不会被软件当成已发布版本展示。

### 更新日志模块测试

```powershell
# 桥接层解析、缓存、回退与并发单元/集成测试
cargo test -p opakt-bridge --test changelog

# 真实 WinHTTP 联网冒烟测试（单独按需运行，离线默认跳过）
cargo test -p opakt-desktop --lib -- --ignored

# 真实 WebView2 端到端冒烟（自动拉起临时 Vite、隔离浏览器配置目录，不弹出外部浏览器、不污染本机缓存）
pwsh -NoProfile -File tools/changelog-smoke.ps1
```

## 代码结构与开源说明

```text
crates/opakt-pakt/    对 Pakt 引擎读写接口的安全封装（列表、解锁、整档校验、受控提取、打包与取消）
crates/opakt-bridge/  与界面无关的业务桥接层（归档会话与更新日志模型、HTML/Atom 清洗、离线缓存与回退策略）
apps/desktop/         桌面应用外壳（Tauri 2 + TypeScript 前端 + Vite；WinHTTP 联网封装在 src-tauri/src/changelog_http.rs）
CHANGELOG.md          随安装包内置的离线更新日志快照（由 tools/sync-changelog.mjs 维护）
tests/fixtures/       测试用 .pakt 归档与公开 Atom 订阅源样例
tools/                启动冒烟、更新日志生成/校验与 WebView2 冒烟、交互模拟、响应式与真实打包测试脚本
```

底层归档格式、压缩与加密算法、格式规范与黄金测试向量均在 Pakt 仓库维护：[https://github.com/ashes68/pakt](https://github.com/ashes68/pakt)。

## 许可证

Opakt 源码以 **MIT 或 Apache License 2.0 双许可证** 开源发布，你可以任选其一使用：

- [MIT License](LICENSE-MIT)
- [Apache License 2.0](LICENSE-APACHE)

第三方依赖各自遵循其原有许可证。
