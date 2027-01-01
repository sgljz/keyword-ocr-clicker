# 关键词识别自动点击

![Rust](https://img.shields.io/badge/Rust-2021-orange?logo=rust)
![Windows](https://img.shields.io/badge/Windows-10%20%7C%2011-0078D6?logo=windows)
![Release](https://img.shields.io/badge/release-v1.2.0-blue)
![License](https://img.shields.io/badge/license-MIT-green)

屏幕文字关键字触发自动点击工具：实时截屏监听指定屏幕区域，用内置 PP-OCR 离线识别文字；区域中出现含设定关键字的文本时，自动点击已抓取的目标位置。单文件 exe、免安装，内置 PP-OCR 离线识别引擎。

**适用场景**：适用于剑网3。

> ⚠️ **风险提示**：模拟键鼠输入可能违反部分软件或服务用户协议，存在被封禁或判为第三方辅助的风险；需管理员权限运行（非提权时以 `runas` 自提权，弹一次 UAC）。请自行判断使用场景。

## 界面预览

![界面截图](docs/screenshot.png)

## 功能特性

- **更快的本地离线 OCR**：内置 PP-OCR 识别模型 + ONNX Runtime（全部编进 exe，运行期不联网、不依赖系统 OCR 语言包）；只做文字行识别，跳过整图文本检测；实测合成基准集单帧 OCR p50 约 5ms、端到端 p50 约 6ms
- **快路径 + 复核双引擎**：快路径（PP-OCRv6 rec tiny）命中即点；遇到低置信度命中或与关键字高度形近的误识（如「报名」误识成「报各」）时自动调用复核模型（PP-OCRv4 rec）二次识别，宁可多花约 20ms 也不漏检
- **双线程流水线**：初筛 1ms 轮询，亮像素出现瞬间预定位光标并提交最新帧；同画面不重复识别；OCR 线程命中后才注入点击，**不跳过 OCR 确认、无误触**
- **明确可验证的规则**：归一化（去空格标点、小写）子串精确包含 + 平均字符置信度 ≥ 0.80 才点击，不做模糊匹配；连续 3 次识别失败或超时（>500ms）自动停止并报错
- **原生 Win32 控件**：输入框与日志框均为原生 `EDIT`，支持中文 IME、自动换行、垂直滚动与选中复制；`WS_CLIPCHILDREN` + 局部重绘避免闪烁
- **等比窗口缩放**：拖动右下角时界面与控件等比缩放（锁定 740:604 纵横比，最小 0.6 倍）；日志字号固定按系统 DPI，不随窗口拖拽变化
- **全局 ESC 停止**：仅监听期间安装 `WH_KEYBOARD_LL` 全局键盘钩子，按 ESC 停止监听并**放行给目标窗口**；监听结束立即卸载
- **原生体验**：GUI 子系统无 CMD 控制台窗口；配置文件 `KeywordClicker.ini`（首次运行会自动迁移旧版配置）

## 下载安装

在本仓库 **Releases** 页下载 `v1.2.0` 附件：

| 项目 | 说明 |
|---|---|
| 附件名 | `Keyword-OCR-Clicker-v1.2.0.exe`（中文全称「关键词识别自动点击.exe」；因 GitHub 附件名会剥离中文，发布采用 ASCII 名称） |
| 体积 / SHA-256 | 36,959,744 字节；`703e8b4a9dc3ec759c2cd3e49e800fee7232201e576f0f282473395971f0127c` |
| 运行环境 | Windows 10 / 11 x64；无需额外运行库、无需 Python、无需系统 OCR 语言包、无需联网 |
| 使用方式 | 单文件免安装，内嵌自定义图标，约 35.2MB（内嵌 ONNX Runtime 与 PP-OCR 模型）；拷贝到任意 Win10/11 x64 电脑直接运行，**不带 ini**，换机需重新框选区域与抓取坐标 |
| 首次启动 | 首次开始监听时会把内置运行库解包到 `%TEMP%\KeywordClickerOcr\`（约 20MB，一次性），模型直接从 exe 内存加载 |

## 使用方法

1. 准备待监听的界面：让将要出现文字的区域保持空白可监看（过滤、折叠或滚动到空白处），确保文字出现时该区域由空背景变为文字。
2. 双击 exe（同意 UAC）。
3. **① 框选文字区域**：主窗口隐藏，拖动框选需要监听的空白文字区域，松开确认，Esc 取消；坐标保存到 ini。框选时尽量给文字留出上下左右边距（建议 ≥ 6px）。
4. **② 抓取目标位置**：进入 5 秒倒计时，把鼠标移到目标按钮保持不动，倒计时结束自动记录坐标。
5. **填写关键字**：默认 `活动报名即将开始`，可改为 `开始报名` 等；比较时忽略空格和标点。点击次数默认 3、间隔默认 60ms。
6. **③ 开始监听**：状态显示「监听中 · N 秒」，框内出现含关键字的文字即自动连点并停止（单次）；需要再次触发时重新点击开始。
7. 监听期间按 **ESC** 可随时停止（ESC 同时传给目标窗口）；也可点界面【停止】按钮。

## 构建

环境要求：Rust 工具链（stable，Windows GNU 目标）、Python 3（生成图标、拉取与校验资源）、MinGW `windres`（编译图标资源）、首次构建需能访问 GitHub 与 HuggingFace。

```bat
build.cmd
```

脚本会先运行 `tools/fetch_assets.py` 检查 `assets/` 下的 ONNX Runtime 运行库与 PP-OCR 模型（缺失或哈希不符时按固定 SHA-256 下载校验），再生成多尺寸 ICO、编译 release，输出中文 exe 与运行包。

> 若使用 GNU 工具链且项目路径含中文，请将 `CARGO_TARGET_DIR` 指向纯 ASCII 目录：`dlltool.exe` 无法正确处理中文路径下的导入库生成。

`build.cmd` 默认使用系统 PATH 中的 `cargo`、`windres` 与 `python`；也可设置环境变量 `DEPEND` 指向自定义工具链根目录（内含 `rustup\`、`cargo\`、`tools\msys2-binutils\`），脚本会自动配置 `RUSTUP_HOME`、`CARGO_HOME`、`CARGO_TARGET_DIR` 与 `PATH`。

第三方组件：ONNX Runtime 1.32.0（MIT，许可见 `assets/LICENSE.onnxruntime.txt` 与 `ThirdPartyNotices.onnxruntime.txt`）；PP-OCRv6 rec tiny / PP-OCRv4 rec 模型（Apache-2.0，来自 PaddleOCR / RapidOCR 发布）。

## 自检

| 命令 | 用途 |
|---|---|
| `关键词识别自动点击.exe --e2e` | 端到端自检：关键字/形近判定、文字行带切分、引擎初始化、合成基准集准确率（召回率/误触率/CER/置信度）、OCR 与端到端延迟分位、旧版 Windows OCR 基线对照、截屏缓冲复用；结果写 `e2e.log` |
| `关键词识别自动点击.exe --smoke` | 界面冒烟：EDIT 焦点/读写（`INPUT=OK`）、`WS_CLIPCHILDREN`（`CLIP=OK`）、等比缩放（`RESIZE=OK`）、日志字号固定（`LOGFONT=OK`）、钩子安装/卸载（`HOOK=OK`）；生成 `smoke.png` / `smoke.log` |

`--e2e` 判定线：负样本误触为 0、关键字召回率 ≥ 95% 且不低于同集合 Windows OCR 基线、端到端延迟 p95 ≤ 20ms。

## 项目结构

| 路径 | 说明 |
|---|---|
| `src\` | Rust 源码（Win32 界面、监听流水线、配置、自检等）；`ocr.rs` 为 PP-OCR 双引擎（行带切分 + 快路径 + 复核），`ocr_win.rs` 仅作自检基线 |
| `tools\` | 多尺寸 ICO 生成脚本、windres 预处理器、`fetch_assets.py`（资源校验/下载） |
| `docs\` | README 使用的界面截图 |
| `assets\` | 构建时按 SHA-256 拉取的第三方运行库与模型（不入库，见 `.gitignore`） |
| `Cargo.toml` / `Cargo.lock` | 依赖声明（`windows` 官方绑定 + `ort` 动态加载 ONNX Runtime） |
| `build.cmd` | 一键构建 |
| `.gitignore` | 排除本机 ini、临时日志/截图、编译目录、`assets/` 与 `*.exe`（编译结果走 Release，不进仓库） |
| `LICENSE` | MIT 许可证 |

## 已知边界

- **单引擎无降级**：PP-OCR 引擎初始化/运行库解包/模型加载失败会明确报错并停止监听，不回退到系统 OCR。
- **快路径字体敏感**：快路径模型对个别字体/字号在裁剪边距过小时可能稳定误识（如微软雅黑 24px「报名」→「报各」）；已用 6px 边距 + 低阈值行带（110）+ 复核引擎缓解。真实界面字体如出现漏检，请先看日志里的「最近 OCR」与复核触发情况，再调整框选或关键字。
- 复核触发时该帧 OCR 增加约 20–35ms；正常命中不走复核。
- 监听开始时框内必须为空；框选区域不要包含其他亮色 UI 元素；监听期间保持目标窗口可见、不要移动鼠标（初筛命中即预定位光标）。
- 合成基准集覆盖微软雅黑、黑体、宋体与 16–34px 字号，但**真实界面字体与渲染未验证**；OCR 非 100% 准确，关键字宜选文本中固定、清晰、较短的片段，开始监听后先看「最近 OCR」核对。
- ESC 停止时会**同时放行给目标窗口**，若目标软件将 ESC 绑定为其他功能，可能同步触发；全局钩子安装失败时写日志警告，仍可点界面【停止】按钮。
- 真实中文输入法上屏手感与目标窗口实际触发时序需在本机实测确认。

## 许可协议

本项目基于 [MIT License](LICENSE) 开源。内置第三方组件（ONNX Runtime、PP-OCR 模型）遵循各自许可。
