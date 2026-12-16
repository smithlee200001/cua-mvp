use llm_client::ToolDefinition;
use serde_json::json;

/// 构建暴露给大模型的工具集合（Tier 1 系统/CLI + Tier 2 无障碍树）
pub fn build_tool_definitions() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition::new(
            "list_running_apps",
            "[Tier 1] 列出当前正在运行的桌面 GUI 应用及其 PID",
            json!({
                "type": "object",
                "properties": {},
                "required": []
            }),
        ),
        ToolDefinition::new(
            "activate_app",
            "[Tier 1 - 慎用] 将指定名称的应用窗口切换到前台激活。遵循无焦点优先策略：除非后台 AX 无法操作，否则不要调用此工具",
            json!({
                "type": "object",
                "properties": {
                    "app_name": {
                        "type": "string",
                        "description": "应用名称，例如 'Visual Studio Code'、'Google Chrome'、'Finder'"
                    }
                },
                "required": ["app_name"]
            }),
        ),
        ToolDefinition::new(
            "quit_app",
            "[Tier 1] 关闭指定桌面应用。默认使用优雅退出（force=false），保留未保存弹窗保护",
            json!({
                "type": "object",
                "properties": {
                    "app_name": {
                        "type": "string",
                        "description": "应用名称，例如 'Visual Studio Code'"
                    },
                    "force": {
                        "type": "boolean",
                        "description": "是否强制结束进程，默认 false"
                    }
                },
                "required": ["app_name"]
            }),
        ),
        ToolDefinition::new(
            "run_command",
            "[Tier 1] 执行本地 CLI 命令（例如管理 VS Code 扩展可用 code --disable-extension rust-lang.rust-analyzer）",
            json!({
                "type": "object",
                "properties": {
                    "program": {
                        "type": "string",
                        "description": "可执行程序名或完整路径，例如 'code'"
                    },
                    "args": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "命令行参数数组"
                    }
                },
                "required": ["program", "args"]
            }),
        ),
        ToolDefinition::new(
            "ax_snapshot",
            "[Tier 2] 获取指定应用的 macOS 无障碍控件树快照，返回带 ref_id（如 e1, e2）的可交互控件列表。操作 VS Code/Chrome 等大界面应用时，强烈建议传入 filter 关键词精准定位（例如 filter='rust-analyzer' 或 filter='Stop server'），避免被前 180 个无关节点截断",
            json!({
                "type": "object",
                "properties": {
                    "app_name": {
                        "type": "string",
                        "description": "目标应用名称，例如 'Visual Studio Code'"
                    },
                    "filter": {
                        "type": "string",
                        "description": "可选：关键词过滤（不区分大小写，匹配 title/description/value/role），传入后会深度遍历整棵树直到找到匹配控件（包括底部状态栏）"
                    },
                    "max_depth": {
                        "type": "integer",
                        "description": "最大遍历深度，默认 14（传入 filter 时自动放宽到 22）"
                    },
                    "max_nodes": {
                        "type": "integer",
                        "description": "最多返回节点数，默认 180"
                    }
                },
                "required": ["app_name"]
            }),
        ),
        ToolDefinition::new(
            "ax_press",
            "[Tier 2] 按 ref_id 对最近一次 ax_snapshot 中的控件执行无障碍点击（AXPress），支持后台无焦点操作",
            json!({
                "type": "object",
                "properties": {
                    "node_ref": {
                        "type": "string",
                        "description": "ax_snapshot 返回的控件引用 ID，如 'e12'"
                    }
                },
                "required": ["node_ref"]
            }),
        ),
        ToolDefinition::new(
            "ax_set_value",
            "[Tier 2] 按 ref_id 向输入框控件直接写入文本值（AXValue）",
            json!({
                "type": "object",
                "properties": {
                    "node_ref": {
                        "type": "string",
                        "description": "ax_snapshot 返回的控件引用 ID，如 'e5'"
                    },
                    "value": {
                        "type": "string",
                        "description": "要写入的文本内容"
                    }
                },
                "required": ["node_ref", "value"]
            }),
        ),
        ToolDefinition::new(
            "send_hotkey",
            "[Tier 2 兜底] 发送系统组合快捷键。仅在后台 ax_press/ax_set_value 无法完成时使用；可传入 app_name 实现“瞬切发送后自动切回原前台应用”以尽量不打扰用户",
            json!({
                "type": "object",
                "properties": {
                    "keys": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "按键数组，支持 cmd/shift/ctrl/opt + 主键（如 enter/esc/tab/space/字母）"
                    },
                    "app_name": {
                        "type": "string",
                        "description": "可选：目标应用名称。传入后会自动记录当前前台应用 -> 瞬切目标应用发送快捷键 -> 自动恢复原前台应用"
                    }
                },
                "required": ["keys"]
            }),
        ),
    ]
}
