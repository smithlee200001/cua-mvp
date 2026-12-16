# Desktop Computer Use (CUA) 架构设计与演进规划文档

> 本文档整理了本项目（`cua-mvp`）的行业技术调研、核心技术选型、三级路由混合架构设计、安全护栏机制与分阶段演进路线。

---

## 1. 背景与行业技术调研

### 1.1 什么是 Computer Use（CUA）
**Computer Use Agent（CUA）** 的本质是让 AI 像人一样通过闭环持续操作计算机：

```text
感知当前状态 (Observe) → 推理规划 (Plan) → 目标定位 (Ground) → 执行动作 (Act) → 校验反馈并循环
```

### 1.2 开源与商业方案调研结论

通过调研主流开源项目（`browser-use`、`Open Interpreter`、`UI-TARS-desktop`、`trycua/cua`、`OmniParser`、`Agent-S`、`Microsoft UFO`、`vercel-labs/agent-desktop`、`Windows-MCP`、`Terminator`）以及头部商业 AI 产品（Claude Computer Use、OpenAI ChatGPT Agent、Microsoft Copilot Computer Use、Manus AI、Perplexity Comet、Devin、AutoGLM），行业已形成 **3 个核心共识**：

1. **全面走向“混合执行”，不再迷信纯像素点击**：
   纯截屏猜坐标（Pixel-only）存在 Token 消耗大、延迟高、小图标易点偏的问题。能通过系统 API / CLI / 配置文件解决的任务（毫秒级、100% 精准），绝不走视觉点鼠标；能通过操作系统无障碍树（Accessibility / UIA）解决的界面操作，不退化到像素猜测；纯视觉仅作为最后兜底。
2. **云端沙盒与本地直控并存**：
   B 端调研与长链路任务偏向云端一次性虚拟机（如 Windows 365、E2B/Firecracker、Cua）；个人桌面效率工具则必须具备**本地直控能力**，才能直接操作本机软件、私有文件与已有登录态。
3. **安全护栏是桌面 CUA 的生命线**：
   本地桌面操作权限极高，必须标配 **风险分级 + 高危操作人工确认（Human-in-the-Loop）+ 紧急停止（Kill Switch）+ 审计日志**。

---

## 2. 技术选型（全栈纯 Rust）

本项目采用 **全栈 Rust（后端引擎 + OS 原生驱动 + 桌面 GUI 全部使用 Rust）**：

- **核心优势**：单二进制分发、极低内存与待机 CPU 占用、通过 FFI/原生绑定直连 macOS/Windows 系统底层 API（零 Python/Node 跨进程桥接损耗）、强类型系统天然适合安全策略建模。

### 2.1 GUI 框架选型：`iced` vs `egui`

| 对比维度 | `iced`（本项目采用） | `egui`（`eframe`） |
| :--- | :--- | :--- |
| 架构模式 | Elm 响应式（`State` / `Message` / `update` / `view`） | 即时模式（Immediate Mode） |
| 异步集成 | 原生支持 `tokio`、`Task`、`Subscription` | 同步帧循环，需手动维护后台线程与重绘信号 |
| 界面质感 | 现代消费级桌面风格（System76 COSMIC 桌面采用） | 偏开发者工具与数据可视化风格（如 Rerun） |
| 待机开销 | 事件驱动，空闲时近乎 0 CPU | 适合高频刷新/实时画图场景 |
| 中文渲染注意事项 | `text()` 默认 `Shaping::Basic`，**需统一开启 `Shaping::Advanced` 并配置中文字体（如 macOS `PingFang SC`）** | 默认无中文字体，需手动加载 CJK 字体文件 |

### 2.2 目标操作系统基线
- **macOS**：`macOS 12.3+`（`iced` 底层 `wgpu` 走 Metal，CUA 驱动直连 `AXUIElement` / AppleScript，阶段三高速截屏依赖 `ScreenCaptureKit`）。
- **Windows（阶段三规划）**：`Windows 10 / 11`（`wgpu` 走 DX12，CUA 驱动直连 MS UI Automation）。
- **Linux（阶段三规划）**：主流 X11 / Wayland 发行版（CUA 驱动直连 `AT-SPI`）。

---

## 3. 系统总体架构设计

### 3.1 五层架构

```text
┌────────────────────────────────────────────────────────────────┐
│  1. 交互入口层 (app-ui / iced)                                  │
│     桌面命令窗口 / 快捷指令 / 权限检测 / 高危确认条 / 紧急停止    │
└───────────────────────────────┬────────────────────────────────┘
                                ▼
┌────────────────────────────────────────────────────────────────┐
│  2. 大脑编排层 (agent-core + llm-client)                        │
│     意图理解 → 三级路由决策 → ReAct 状态机 → 结果校验 & 防死循环  │
└───────────┬───────────────────┬───────────────────┬────────────┘
            ▼                   ▼                   ▼
┌───────────────────┐ ┌───────────────────┐ ┌────────────────────┐
│ Tier 1: 系统/CLI  │ │ Tier 2: 无障碍树   │ │ Tier 3: 视觉兜底    │
│ 启停 App / 改配置  │ │ macOS AX / UIA    │ │ 截屏 + 视觉定位模型 │
│ 软件 CLI / API    │ │ 控件树 + 语义触发  │ │ + 键鼠模拟/剪贴板   │
└───────────┬───────┘ └─────────┬─────────┘ └─────────┬──────────┘
            └───────────────────┼─────────────────────┘
                                ▼
┌────────────────────────────────────────────────────────────────┐
│  4. 安全护栏层 (policy)                                         │
│     L0/L1/L2 风险分级 / 白名单策略 / 人工确认阻塞 / 审计日志      │
└────────────────────────────────────────────────────────────────┘
```

### 3.2 三级路由执行策略

1. **Tier 1：系统接口 / CLI / 配置直连（最高优先级）**
   - 场景：优雅退出/激活应用（`osascript`）、进程查询、软件官方 CLI（如 `code --disable-extension`）、本地配置读写。
   - 特点：毫秒级、静默无打扰、100% 确定性。
2. **Tier 2：原生无障碍控件树（主力 GUI 操控）**
   - 场景：任意标准桌面软件的按钮点击、输入框填值、菜单与弹窗操作。
   - 机制：抓取目标应用 `AXUIElement` / `UIA` 控件树，过滤并压缩为带稳定临时引用（`e1`, `e2`...）的精简列表；大模型按 `ref_id` 点名执行 `AXPress` / `AXSetValue`。
   - 特点：百毫秒级、相比截屏省 80%+ Token、**支持后台无焦点操作（不抢占物理鼠标）**；引用失效时返回 `STALE_REF` 提示重新抓树。
3. **Tier 3：纯视觉定位 + 键鼠模拟（通用兜底，阶段三实现）**
   - 场景：无障碍树缺失的自绘界面（Canvas、游戏、远程桌面、老旧应用）或 Tier 2 连续失败时自动降级。
   - 机制：截屏缩放 → 视觉定位模型（如 UI-TARS / 多模态 VLM）输出归一化坐标 → 按逻辑分辨率与 DPI 换算真实像素 → 调用 `CGEventPost` / `SendInput` 点击，中文输入统一走“系统剪贴板 + `Cmd/Ctrl+V` 粘贴”。

### 3.3 典型任务执行链路示例

- **示例 1：“替我关闭 VS Code”**
  - 路由命中 **Tier 1** → 调用 `quit_app("Visual Studio Code", force=false)` → macOS 执行 AppleScript 优雅退出（保留未保存修改提醒保护）→ 核验进程状态 → 完成。
- **示例 2：“关闭 VS Code 的 `rust-analyzer`”**
  - **优先路径（Tier 1）**：调用白名单 CLI `code --disable-extension rust-lang.rust-analyzer` → 静默禁用，无需切换窗口。
  - **回退路径（Tier 2）**：若 CLI 不可用，则通过 `ax_snapshot("Visual Studio Code")` + `send_hotkey(["cmd", "shift", "x"])` + `ax_set_value` + `ax_press` 在无障碍控件树中完成禁用并校验状态。

---

## 4. 工程模块化设计（Cargo Workspace）

```text
computer/
├── Cargo.toml                  # Workspace 统一依赖管理
├── docs/
│   └── design-and-roadmap.md   # 本规划与设计文档
└── crates/
    ├── os-driver/              # 跨平台 OsDriver Trait 与 macOS Tier 1/2 实现
    ├── llm-client/             # LlmClient Trait 与 OpenAI 兼容 API（后续扩展 Codex CLI）
    ├── agent-core/             # 工具注册、三级路由提示词、ReAct 循环、RiskLevel 安全引擎
    ├── app-ui/                 # 纯 Rust iced 桌面应用（含中文 Shaping::Advanced 封装）
    └── mcp-server/ (规划)       # 将 os-driver 暴露为标准 MCP Server 供 Codex/Claude/Cursor 调用
```

### UI 与 Agent 异步解耦模型
- UI 运行在主线程，Agent 编排运行在后台 `tokio` 任务中，通过 `mpsc` 通道传递 `AgentEvent`（思考、工具开始/结束、高危确认请求、完成/错误）。
- 高危操作通过 `oneshot::channel` 挂起执行循环，等待用户在 UI 点击“允许”或“拒绝”；`CancellationToken` 支持任意时刻一键紧急中止。

---

## 5. 安全护栏设计

| 风险等级 | 典型操作 | 策略 |
| :--- | :--- | :--- |
| **L0 `ReadOnly`** | 列出应用、抓取无障碍控件树、截屏 | 自动放行 |
| **L1 `Standard`** | 激活窗口、优雅退出应用、常规控件点击、白名单 CLI（如 `code --disable-extension`） | 自动执行并在日志面板实时播报 |
| **L2 `HighRisk`** | 强杀进程（`force=true`）、非白名单终端命令、删除文件、敏感提交动作 | **强制暂停并弹出确认条，需人工批准** |

附加保护：
- **最大步数限制**（默认 `max_steps = 12`），防止模型陷入死循环。
- **紧急停止按钮 / 后续全局急停热键**，立即取消进行中的 LLM 请求与工具执行。

---

## 6. 分阶段演进路线图（Roadmap）

### 阶段一：MVP 核心闭环（已完成 ✅）
- [x] 搭建纯 Rust Cargo Workspace（`os-driver`、`llm-client`、`agent-core`、`app-ui`）
- [x] 实现 macOS Tier 1（应用列举/激活/优雅退出/受控 CLI）与 Tier 2（原生 `AXUIElement` FFI 抓树与后台点击）
- [x] 实现 OpenAI 兼容 Tool Calling 客户端（支持 OpenAI / DeepSeek / 豆包 / Ollama）
- [x] 实现三级路由 ReAct 状态机与 L0/L1/L2 安全确认机制
- [x] 实现 `iced 0.13` 深色桌面 UI（解决中文 `Shaping::Advanced` 与 `PingFang SC` 渲染问题）
- [x] 编写核心流程单元测试并推送至 GitHub

### 阶段二：Codex CLI 集成与桌面体验升级（规划中 🚧）
- [ ] **Codex CLI 双向接入**：
  - 方向 A：新增 `CodexCliClient` 实现 `LlmClient`，在 `iced` 桌面端直接复用本机 `codex` 登录态作为大脑（免单独配置 API Key）；
  - 方向 B：新增 `crates/mcp-server`，把 `os-driver` 暴露为标准 MCP Server，供 Codex CLI / Claude Code / Cursor 直接调用。
- [ ] **桌面常驻体验**：接入 `global-hotkey`（如 `Option + Space` 全局唤起悬浮框）与 `tray-icon`（菜单栏常驻图标）。
- [ ] **应用技能库（`skills/`）**：用 TOML/Markdown 沉淀 VS Code、Chrome、Finder 等高频软件的快捷操作规则。
- [ ] **本地配置持久化与审计日志**：将模型配置与执行历史持久化到本地目录。

### 阶段三：纯视觉兜底与全平台扩展（远期规划 🔭）
- [ ] **Tier 3 视觉兜底**：接入 `xcap` 高速截屏 + 视觉定位模型（UI-TARS / Qwen-VL / 多模态 API）+ `CGEvent` 坐标点击与剪贴板中文粘贴。
- [ ] **跨平台驱动**：补齐 Windows（`windows-rs` UIA + `SendInput`）与 Linux（`AT-SPI`）后端。
- [ ] **可选沙盒执行模式**：支持对接容器或轻量虚拟机环境执行高风险探索性任务。
