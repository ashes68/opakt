# Opakt 品牌视觉规范 v2.0 — 解压 / OPENED

> 同一只文件夹：Pakt 把拉链拉上，Opakt 把拉链拉开、抽出一页纸。
> Opakt 是 Pakt 的下游桌面应用；v2.0 的图形让人直接想起“解压缩软件”。

本目录是 **v2.0 全新一套**，替换 v1「墨色圆角包体 + 圆环 + 暖红封签」。新方案不用红色、渐变、发光；用墨色包体、纸白文件夹、灰绿拉链与拉头，再加一页 8° 抽出的纸，表达“解包 / 解压”。

## 概念

- **墨色圆角包体（TILE 232×232 / R54）**：应用图标容器，和 Opakt 顶栏深色墨底一致。
- **纸白文件夹**：与 Pakt 主标记 1:1 同几何（`FOLDER 176×164 / R20`），让上下游成体系。
- **拉链（8 齿）与拉头**：Pakt 的闭合拉链在 Opakt 这里保持原样，只把“打开”交给抽出的纸页。
- **抽出纸页（`SHEET 78×104 / 8°`，墨色描边 10）**：两条墨绿文字线，代表解压出来的文件。这是 Opakt 独有、区别于 Pakt 闭合状态的元素。
- **紧凑标记（32 网格）**：顶栏 / favicon 专用光学版本——5 齿、加粗拉头、保留抽出纸页，32 px 与 16 px 下仍清晰。

## 文件清单

| 路径 | 用途 |
|---|---|
| `svg/opakt-app-icon.svg` | 应用图标主文件（透明外圈，256 网格） |
| `svg/opakt-app-icon-on-dark.svg` | 深色底专用：包体加 `#4A463D` 暖灰细描边 |
| `svg/opakt-app-icon-ios-opaque.svg` | iOS / apple-touch 不透明纸底版本 |
| `svg/opakt-mark-compact.svg` / `-compact-16.svg` | 32 网格顶栏 / favicon 紧凑标记 |
| `svg/opakt-lockup-horizontal.svg` / `-dark.svg` | 横版组合（应用图标 + Opakt 字标，字标已转曲） |
| `svg/opakt-brand-sheet.svg` | 规范总览板，1600×1420 |
| `png/opakt-app-icon-{16,24,32,48,64,128,256,512,1024}.png` | 各尺寸 PNG 图标（1024 为母版） |
| `png/opakt-app-icon-512-on-dark.png` | 深色底预览 |
| `png/opakt-mark-compact-32.png` / `-64.png` | 紧凑标记 PNG |
| `png/opakt-lockup-horizontal-light.png` / `-dark.png` | 横版组合 PNG（2×） |
| `icons/icon.ico` | Windows 多尺寸 ICO（16–256） |
| `icons/icon.icns` | macOS ICNS（16–1024） |
| `icons/tauri-icons/` | Tauri CLI 生成的完整图标集（Windows / macOS / Linux / iOS / Android，52 个文件） |
| `web/favicon.svg`、`favicon.ico`、`favicon-32.png`、`favicon-48.png`、`apple-touch-icon.png` | 网站图标全套 |
| `embed/opakt-topbar-mark.html` / `.svg` | 顶栏内联 32 px 紧凑标记 |
| `opakt.tokens.json` | 几何、色值、禁用项等机器可读 token |

## 接入方式

```html
<!-- 网站 favicon -->
<link rel="icon" href="brand/web/favicon.svg" type="image/svg+xml">
<link rel="alternate icon" href="brand/web/favicon.ico" sizes="32x32">

<!-- 网页 / 应用顶栏（直接内联 embed/opakt-topbar-mark.html 里的 32 px 紧凑 SVG） -->
```

- **Tauri 桌面应用**：把 `brand/png/opakt-app-icon-1024.png` 作为母版；`brand/icons/tauri-icons/` 已是 Tauri CLI 2.13.1 生成好的全套，可直接替换 `apps/desktop/src-tauri/icons/`（替换后重新 `tauri build` 或 dev 热重载验证资源打包）。
- **Windows**：`brand/icons/icon.ico`；**macOS**：`brand/icons/icon.icns`。
- **注意**：本目录资产目前只生成在 `brand/`，**尚未替换 `apps/desktop` 的运行时代码、顶栏 inline SVG 或 `src-tauri/icons/`**；接入时请按上面路径复制并重新验证构建。

## 使用规范

- **应用图标**：16 px 起可辨（拉头是一个灰绿点，抽出纸页是右上纸角）。不要为了“更简洁”删掉抽出纸页——那是 Opakt 与 Pakt 的唯一叙事差别。
- **深色底**：使用 `opakt-app-icon-on-dark.svg`，包体边缘有 `#4A463D` 细描边；否则 `#24221E` 包体会融进 `#131514` 深底。
- **紧凑标记**：仅用于 ≤32 px 的顶栏、favicon、通知小图标；不要用紧凑版放大做应用图标。
- **留白**：应用图标外圈透明留白 12/256（约 4.7%）；系统图标遮罩由平台负责，不要自行裁成直角或重新加圆角。
- **不要做**：加暖红、金色、渐变、发光、投影；旋转或倾斜包体；把拉链拉头改成单色以外的颜色；把纸页移出右上角。
- **单色印刷**：建议直接用 `icons/icon.icns` 的纸底版本或仅用墨色 + 灰绿双色，不要转成纯黑白网点。

## 色板（Opakt UI 视觉规范 v1）

| Token | 浅色底 | 深色底 | 用途 |
|---|---|---|---|
| surface | `#EBE8E1` | `#131514` | 页面底 / 图标纸底 |
| panel / paper | `#F8F6F1` | `#1C1F1D` | 纸白文件夹、抽出纸页 |
| ink | `#24221E` | `#ECE8DE` | 墨色包体、文字 |
| accent | `#2C5E50` | `#7EB8A3` | 纸页文字线、版面强调 |
| accentBright | `#4F8D78` | — | 拉头滑块 |
| accentHigh | `#7EB8A3` | `#A5D8C4` | 拉头垂片 |
| darkSurfaceEdge | — | `#4A463D` | 深色底包体细描边 |

> 这一版没有 `seal` 红色 token。v1 的暖红封签已彻底弃用。

## 字体

- 字标 **Opakt**：Noto Sans SC SemiBold 600（已转曲，不依赖字体文件）
- 标注 / 微文案：Consolas
- 艺术字（压 / 解）：仿宋（FangSong）

## 交付状态

- 资产落在 `Opakt/brand/`，已随本地基线 commit 纳入 git 跟踪（**未推送到远程仓库**）。
- `apps/desktop` 的运行时代码与 `src-tauri/icons/` 仍保持原样未替换；替换运行时图标 / 顶栏前请先备份并单独验证。
