# Opakt 品牌视觉规范 v3.0 — 验印 / VERIFIED SEAL

> 同一只文件夹：Pakt 把拉链拉上，Opakt 把拉链拉开、抽出一页纸。
> 安全不是贴上去的盾牌贴纸：拉链头本身就是钥匙孔，纸面左下角压着一枚只有靠近才看见的盲印封签。

本目录是 **v3.0「验印」** 全套。它在 v2「墨色圆角包体 + 纸白文件夹 + 抽出纸页」的基础上，接入 v6 C+ **烟熏磨砂玻璃**材质，并与 Pakt 共用两枚安静的安全标记：

1. **钥匙孔拉片（第一眼）**：拉链头是整只包唯一的开启机关；把圆形穿绳孔改成经典钥匙孔（r 5.8，槽 4.7×13.6），远看拉头是一把小锁，近看仍是拉片冲压出的孔。
2. **盲压印封签（第二层）**：左下纸面压出双圈盾牌对勾（外环 r 12.4 / 内环 r 9.25，盾牌 9×11.1）——不描边、不上色，只在自然光里靠一明一暗显形。≥128 px 清晰，64 px 以下自然淡出，小尺寸不强救。
3. **C+ 烟熏磨砂玻璃**：墨色圆角包体（232×232 / R54）叠加冷暖径向光、细颗粒与 1.6 px 光边；纸白文件夹、纸色拉链带、6 齿与放大拉头保持干净，不抢眼。

v1 的暖红封签已彻底弃用；v8/v9 自定义几何字标未采用，字标继续使用 Noto Sans SC SemiBold 600 转曲。

## 概念

- **墨色磨砂玻璃包体（TILE 232×232 / R54）**：应用图标容器，深底另加 `#4A463D` 2.2 px 细描边，避免融进 `#131514`。
- **纸白文件夹**：与 Pakt 主标记 1:1 同几何（`FOLDER 176×164 / R20`）；拉链带 `176×52`、6 齿（步距 17 / 齿 11×24 / 错位 5）。
- **抽出纸页（`SHEET 68×82 / R10 / 6°`，墨色描边 8）**：两条墨绿文字线（34×5.5 与 22×5.5），代表解压出来的文件。这是 Opakt 独有、区别于 Pakt 闭合状态的元素。
- **钥匙孔拉头与盲压印封签**：与 Pakt 同一组几何；封签在纸白 tone 上以纸面深浅显形。
- **紧凑标记（32 网格）**：顶栏 / favicon 专用光学版本——5 齿、加粗拉头、保留抽出纸页与钥匙孔，**省略盲压印封签**，在 32 px 与 16 px 下仍清晰。

## 文件清单

| 路径 | 用途 |
|---|---|
| `svg/opakt-app-icon.svg` | 应用图标主文件（透明外圈，C+ 磨砂玻璃 + 钥匙孔 + 盲压印封签，256 网格） |
| `svg/opakt-app-icon-on-dark.svg` | 深色底专用：包体加 `#4A463D` 2.2 px 暖灰细描边 |
| `svg/opakt-app-icon-ios-opaque.svg` | iOS / apple-touch 不透明纸底版本 |
| `svg/opakt-mark-compact.svg` / `-compact-16.svg` | 32 网格顶栏 / favicon 紧凑标记（钥匙孔与纸页保留，封签省略） |
| `svg/opakt-lockup-horizontal.svg` / `-dark.svg` | 横版组合（应用图标 + Opakt 字标，字标已转曲） |
| `svg/opakt-github-banner-light.svg` / `-dark.svg` | **GitHub 仓库主页 / 社交预览头图，1280×640（v3 新增）** |
| `svg/opakt-github-header-light.svg` / `-dark.svg` | README 顶部横幅，1600×420（v3 新增） |
| `svg/opakt-x-pakt-relationship-light.svg` / `-dark.svg` | Opakt ← Pakt 同源关系与「验印」细节板，1600×760（v3 新增） |
| `svg/opakt-brand-sheet.svg` | 规范总览板，1600×1620（v3 新增头图预览与封签细节卡） |
| `png/opakt-app-icon-{16,24,32,48,64,128,256,512,1024}.png` | 各尺寸 PNG 图标（1024 为母版） |
| `png/opakt-app-icon-512-on-dark.png` | 深色底预览 |
| `png/opakt-mark-compact-32.png` / `-64.png` | 紧凑标记 PNG |
| `png/opakt-lockup-horizontal-light.png` / `-dark.png` | 横版组合 PNG（2×） |
| `png/opakt-github-banner-{light,dark}-{1280,2560}.png` | GitHub 头图 PNG（1× / 2×） |
| `png/opakt-github-header-{light,dark}-{1600,3200}.png` | README 横幅 PNG（1× / 2×） |
| `png/opakt-x-pakt-relationship-{light,dark}-{1600,3200}.png` | 关系板 PNG（1× / 2×） |
| `png/opakt-brand-preview.png` | 品牌规范板预览（1600 宽） |
| `icons/icon.ico` | Windows 多尺寸 ICO（16–256） |
| `icons/icon.icns` | macOS ICNS（16–1024） |
| `icons/tauri-icons/` | Tauri CLI 生成的完整图标集（Windows / macOS / Linux / iOS / Android，52 个文件） |
| `web/favicon.svg`、`favicon.ico`、`favicon-32.png`、`favicon-48.png`、`apple-touch-icon.png` | 网站图标全套 |
| `embed/opakt-topbar-mark.html` / `.svg` | 顶栏内联 32 px 紧凑标记 |
| `opakt.tokens.json` | 几何、材质、色值、禁用项等机器可读 token |

## 接入方式

```html
<!-- 网站 favicon -->
<link rel="icon" href="brand/web/favicon.svg" type="image/svg+xml">
<link rel="alternate icon" href="brand/web/favicon.ico" sizes="32x32">

<!-- 网页 / 应用顶栏（直接内联 embed/opakt-topbar-mark.html 里的 32 px 紧凑 SVG） -->
```

- **GitHub 仓库主页头图（社交预览）**：用 `png/opakt-github-banner-dark-2560.png`（或浅色版）上传到仓库 Settings → Social preview（建议 1280×640 的 2×）。
- **README 顶部横幅**：把 `png/opakt-github-header-dark-3200.png`（或浅色版）放在 README 最上方。
- **Tauri 桌面应用**：把 `brand/png/opakt-app-icon-1024.png` 作为母版；`brand/icons/tauri-icons/` 已是 Tauri CLI 2.13.1 生成好的全套，可直接替换 `apps/desktop/src-tauri/icons/`（替换后重新 `tauri build` 或 dev 热重载验证资源打包）。
- **Windows**：`brand/icons/icon.ico`；**macOS**：`brand/icons/icon.icns`。
- **注意**：本目录资产目前只生成在 `brand/`，**尚未替换 `apps/desktop` 的运行时代码、顶栏 inline SVG 或 `src-tauri/icons/`**；接入时请按上面路径复制并重新验证构建。

## 使用规范

- **应用图标**：16 px 起可辨（拉头是一个灰绿点，抽出纸页是右上纸角，钥匙孔在小尺寸变成一个深色点）。不要为了“更简洁”删掉抽出纸页或把钥匙孔改回普通圆孔——那是 Opakt 与 Pakt 的叙事核心。
- **封签可见度**：盲压印在 ≥128 px 清晰；64 px 以下自然淡出为纯纸面。小尺寸不要加粗描边去“救”封签，紧凑标记直接省略。
- **深色底**：使用 `opakt-app-icon-on-dark.svg`，包体边缘有 `#4A463D` 2.2 px 细描边；否则 `#24221E` 磨砂包体会融进 `#131514` 深底。
- **紧凑标记**：仅用于 ≤32 px 的顶栏、favicon、通知小图标；不要用紧凑版放大做应用图标。
- **留白**：应用图标外圈透明留白 12/256（约 4.7%）；系统图标遮罩由平台负责，不要自行裁成直角或重新加圆角。
- **材质边界**：允许 C+ 烟熏磨砂玻璃、冷暖径向光、细颗粒、自然阴影与纸面盲压印；不要加暖红、金色、发光、塑料按钮高光或夸张渐变。
- **不要做**：旋转或倾斜包体；把纸页移出右上角；把拉链带改成通栏以外的奇怪形状；把封签放大成主图形。
- **单色印刷**：建议直接用 `icons/icon.icns` 的纸底版本或仅用墨色 + 灰绿双色，不要转成纯黑白网点。

## 色板（Opakt UI 视觉规范 v1）

| Token | 浅色底 | 深色底 | 用途 |
|---|---|---|---|
| surface | `#EBE8E1` | `#131514` | 页面底 / 图标纸底 |
| panel / paper | `#F8F6F1` | `#1C1F1D` | 纸白文件夹、抽出纸页、封签高光 |
| panel2 | `#F2EFE8` | `#171918` | 次级面板 |
| ink | `#24221E` | `#ECE8DE` | 墨色包体、文字 |
| inkSoft | `#46423A` | `#C8C3B7` | 次级正文 |
| muted | `#7A7468` | `#948E82` | 标注 |
| accent | `#2C5E50` | `#7EB8A3` | 纸页文字线、版面强调 |
| accentBright | `#4F8D78` | — | 拉头滑块 |
| accentHigh | `#7EB8A3` | `#A5D8C4` | 拉头垂片 / 深底高光 |
| darkSurfaceEdge | — | `#4A463D` | 深色底包体细描边（2.2 px） |

**材质补充（C+ 烟熏磨砂玻璃）**：包体渐变 `#302F2A → #211F1B → #151411`，其上叠加 sage / warm / mint 径向柔光、sheen 高光、grain 细颗粒（opacity 0.26）与 1.6 px rim 光边；纸白文件夹保留自然投影（folder / sheet / pull 三层软阴影）。

> 这一版没有 `seal` 红色 token；v1 的暖红封签已彻底弃用。

## 字体

- 字标 **Opakt**：Noto Sans SC SemiBold 600（已转曲，不依赖字体文件）
- 标注 / 微文案：Consolas
- 艺术字（压 / 解）：仿宋（FangSong）

## 交付状态

- 资产直接落在 `Opakt/brand/`，**尚未提交、未推送**；`brand/` 在 git 中为已跟踪目录，本轮回填后会产生修改与新增文件，提交前请确认。
- `apps/desktop` 的运行时代码与 `src-tauri/icons/` 本任务未触碰；替换运行时图标 / 顶栏前请先备份并单独验证。
