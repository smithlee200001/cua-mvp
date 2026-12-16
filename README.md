# Computer Use (Rust + iced MVP)

纯 Rust 开发的桌面端 Computer Use 智能体（后端编排 + OS 原生驱动 + `iced` 桌面 UI 全栈 Rust）。

> 完整的行业调研、三级路由架构设计与演进路线请见：[docs/design-and-roadmap.md](docs/design-and-roadmap.md)

## 架构概览

```text
computer/
├── crates/
│   ├── os-driver/    # Tier 1 (macOS AppleScript/CLI) + Tier 2 (macOS AXUIElement 无障碍控件树)
│   ├── llm-client/   # OpenAI 兼容 Chat Completions + Tool Calling 客户端
│   ├── agent-core/   # 三级路由编排、ReAct 状态机、风险策略与高危人工确认
│   └── app-ui/       # 纯 Rust iced 桌面界面（指令输入、执行日志、权限检测、急停按钮）
└── .env.example      # 模型配置示例
```

## 快速启动

1. 复制环境变量配置并填入你的模型 API Key（兼容 OpenAI / DeepSeek / 豆包 / 本地 Ollama）：
   ```bash
   cp .env.example .env
   ```
2. 编译并启动桌面端应用：
   ```bash
   cargo run -p app-ui
   ```
3. （可选）如需使用 **Tier 2 原生无障碍树（AXUIElement）** 操控任意窗口控件，点击界面右上角 **“去授权”**，在 **系统设置 → 隐私与安全性 → 辅助功能** 中勾选你的终端或编译后的应用，再点 **“刷新”**。

## 运行单元测试

```bash
cargo test
```
