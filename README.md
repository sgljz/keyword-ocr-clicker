# 攻防自动排队-聊天窗口获取官方公告版-Rust

![Rust](https://img.shields.io/badge/Rust-2021-orange?logo=rust)
![Windows](https://img.shields.io/badge/Windows-10%20%7C%2011-0078D6?logo=windows)
![Release](https://img.shields.io/badge/release-v1.0.0-blue)
![License](https://img.shields.io/badge/license-MIT-green)

剑网三阵营攻防排队辅助：监听游戏内**系统频道官方公告文字**，出现含设定关键字的喊话即自动点击【确定】完成排队。本项目为 C# OCR 版的 Rust 重构，单文件 exe、免安装。

> ⚠️ **风险提示**：模拟键鼠属于第三方辅助，违反游戏用户协议，存在封号风险；需管理员权限运行（非提权时以 `runas` 自提权，弹一次 UAC）。请自行判断使用。

## 界面预览

![界面截图](docs/screenshot.png)

## 功能特性

- **WinRT 直连 OCR**：Rust 直接调用 `Windows.Media.Ocr`（`BGRA → DataWriter → IBuffer → SoftwareBitmap`），无 PowerShell 子进程、无临时 PNG 落盘
- **双线程流水线**：初筛 1ms 轮询，亮度超阈值瞬间预定位光标并提交帧；OCR 线程识别命中后直接注入点击，**不跳过 OCR 确认、无误触**
- **原生 Win32 控件**：输入框与日志框均为原生 `EDIT`，支持中文 IME、自动换行、垂直滚动与选中复制；`WS_CLIPCHILDREN` + 局部重绘避免闪烁
- **等比窗口缩放**：拖动右下角时界面与控件等比缩放（锁定 740:604 纵横比，最小 0.6 倍）；日志字号固定按系统 DPI，不随窗口拖拽变化
- **全局 ESC 停止**：仅监听期间安装 `WH_KEYBOARD_LL` 全局键盘钩子，按 ESC 停止监听并**放行给游戏**；监听结束立即卸载
- **原生体验**：GUI 子系统无 CMD 控制台窗口；配置文件 `GfQueueHelperV2.ini`，键名与旧版兼容

## 下载安装

在本仓库 **Releases** 页下载 `v1.0.0 正式版` 附件：

| 项目 | 说明 |
|---|---|
| 附件名 | `GF-Auto-Queue-Rust-v1.0.0.exe`（中文全称「攻防自动排队-聊天窗口获取官方公告版-Rust.exe」；因 GitHub 附件名会剥离中文，发布采用 ASCII 名称） |
| 运行环境 | Windows 10 / 11，系统自带中文 OCR 语言包（`zh-Hans-CN`）；无需 .NET、无需安装 Python |
| 使用方式 | 单文件免安装，内嵌自定义图标，约 762KB；拷贝到任意 Win10/11 电脑直接运行，**不带 ini**，换机需重新框选区域与抓取坐标 |

## 使用方法

1. 游戏使用**窗口化 / 窗口化全屏**，在聊天设置中过滤系统频道，使待框选区域当前为空白。
2. 双击 exe（同意 UAC）。
3. **① 框选喊话区域**：主窗口隐藏，拖动框选系统频道空白聊天区，松开确认，Esc 取消；坐标保存到 ini。
4. **② 抓取确定键**：进入 5 秒倒计时，把鼠标移到游戏内【确定】按钮保持不动，倒计时结束自动记录坐标。
5. **填写关键字**：默认 `攻防排队即将开始`，可改为 `大富大贵` 等；比较时忽略空格和标点。点击次数默认 3、间隔默认 60ms。
6. **③ 开始监听**：状态显示「监听中 · N 秒」，框内出现含关键字的公告即自动连点并停止（单次）；再抢一次重新点击开始。
7. 监听期间按 **ESC** 可随时停止（ESC 同时传给游戏）；也可点界面【停止】按钮。

## 构建

环境要求：Rust 工具链（stable，Windows GNU 目标）、Python 3（生成图标）、MinGW `windres`（编译图标资源）。

```bat
build.cmd
```

脚本会自动生成多尺寸 ICO、编译 release，并输出中文 exe 与运行包。

> 若使用 GNU 工具链且项目路径含中文，请将 `CARGO_TARGET_DIR` 指向纯 ASCII 目录：`dlltool.exe` 无法正确处理中文路径下的导入库生成。

## 自检

| 命令 | 用途 |
|---|---|
| `攻防自动排队-聊天窗口获取官方公告版-Rust.exe --e2e` | 端到端自检：关键字归一化、亮度初筛、合成黄字公告经真实系统 OCR 命中、复用截屏缓冲；结果写 `e2e.log` |
| `攻防自动排队-聊天窗口获取官方公告版-Rust.exe --smoke` | 界面冒烟：EDIT 焦点/读写（`INPUT=OK`）、`WS_CLIPCHILDREN`（`CLIP=OK`）、等比缩放（`RESIZE=OK`）、日志字号固定（`LOGFONT=OK`）、钩子安装/卸载（`HOOK=OK`）；生成 `smoke.png` / `smoke.log` |

## 项目结构

| 路径 | 说明 |
|---|---|
| `src\` | Rust 源码（Win32 界面、OCR 桥、监听流水线、配置、自检等） |
| `tools\` | 多尺寸 ICO 生成脚本、windres 预处理器与资源文件 |
| `docs\` | README 使用的界面截图 |
| `Cargo.toml` / `Cargo.lock` | 依赖声明（微软官方 `windows` crate + 标准库与 Win32 FFI） |
| `build.cmd` | 一键构建 |
| `.gitignore` | 排除本机 ini、临时日志/截图、编译目录与 `*.exe`（编译结果走 Release，不进仓库） |
| `LICENSE` | MIT 许可证 |

## 已知边界

- OCR 延迟实测约 34–39ms，主要来自 `Windows.Media.Ocr` 引擎推理；直连中间层的收益在于去掉常驻 PowerShell 与临时 PNG，而非大幅降低单次耗时。
- 监听开始时框内必须为空；框选区域不要包含其他亮色 UI 元素；监听期间保持游戏前台、不要移动鼠标（初筛命中即预定位光标）。
- 系统 OCR 对部分生僻字可能误识，关键字宜选公告中固定、清晰、较短的片段；开始监听后先看「最近 OCR」与日志核对。
- ESC 停止时会**同时放行给游戏**，若游戏将 ESC 绑定为打开菜单，可能同步触发；全局钩子安装失败时写日志警告，仍可点界面【停止】按钮。
- 真实中文输入法上屏手感与游戏内实际触发时序需在本机实测确认。

## 许可协议

本项目基于 [MIT License](LICENSE) 开源。
