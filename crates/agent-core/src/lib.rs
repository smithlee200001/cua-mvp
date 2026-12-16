pub mod policy;
pub mod tools;

use anyhow::{anyhow, Result};
use llm_client::{ChatMessage, LlmClient};
use os_driver::OsDriver;
use policy::{assess_tool_risk, RiskLevel};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

const SYSTEM_PROMPT: &str = r#"你是一个运行在用户本地 macOS 电脑上的桌面端 Computer Use 智能体。
请严格遵循**“无焦点优先 + 三级路由”**策略，在尽量不切换前台窗口、不打扰用户当前工作的前提下完成指令：

1. **无焦点优先原则（最重要）**：
   - **默认禁止调用 `activate_app`**，尽量保持用户当前 App 留在最前面。
   - `ax_snapshot`、`ax_press`、`ax_set_value`、`quit_app`、`run_command` 全部支持**后台无焦点执行**。
   - 操作任意后台应用（如 VS Code）时，**第一步直接调用 `ax_snapshot(app_name)`**，优先通过 `ax_press` 点击侧边栏/按钮、通过 `ax_set_value` 向输入框写入内容，全程不切换窗口焦点。
   - 只有在后台 `ax_press` / `ax_set_value` 确实找不到入口或目标控件拒绝后台响应时，才允许作为最后手段调用 `send_hotkey(keys, app_name=目标应用)`（底层会自动瞬切发送后立刻恢复原前台应用）。

2. **Tier 1（系统接口与 CLI）**：
   - 关闭应用：直接调用 `quit_app`（默认 force=false 优雅退出），然后可用 `list_running_apps` 核实。
   - 注意：VS Code 的 `code` CLI 没有 `--enable-extension` 参数，且 `--disable-extension` 仅对新启动的临时进程有效；因此启用/禁用已打开 VS Code 里的扩展（如 rust-analyzer）请直接走 **Tier 2（后台 AX）**。

3. **Tier 2（后台原生无障碍控件树 AX）**：
   - 操作 VS Code、Chrome 等大界面软件时，**强烈建议给 `ax_snapshot` 传入 `filter` 关键词**（例如关闭/停止 VS Code 的 `rust-analyzer`：先 `ax_snapshot("Visual Studio Code", filter="rust-analyzer")` 精准定位左下角状态栏按钮 → `ax_press` 点开操作菜单 → 再 `ax_snapshot("Visual Studio Code", filter="Stop server")` 找到并 `ax_press` 停止服务器；或 `filter="Extensions"` 进入扩展面板操作）。
   - 优先使用 `ax_press(ref_id)` 和 `ax_set_value(ref_id, value)` 在后台直接操作控件。
   - 每次界面可能发生变化后，重新 `ax_snapshot` 验证结果，避免使用过期的 `ref_id`。

4. **回复规范**：
   - 执行完毕后，用简洁的中文向用户汇报你做了什么、是否全程无焦点完成以及最终结果。
   - 如果用户拒绝了某项高危操作，请尊重用户决定并停止该操作。
"#;

#[derive(Debug, Clone)]
pub struct ConfirmationRequest {
    pub id: String,
    pub tool_name: String,
    pub args_preview: String,
    pub reason: String,
}

#[derive(Debug)]
pub enum AgentEvent {
    StepStarted {
        step: usize,
        max_steps: usize,
    },
    Thought(String),
    ToolStarted {
        tier: String,
        tool_name: String,
        args_preview: String,
    },
    ToolFinished {
        tool_name: String,
        success: bool,
        summary: String,
    },
    NeedConfirmation {
        request: ConfirmationRequest,
        responder: oneshot::Sender<bool>,
    },
    Finished(String),
    Cancelled,
    Error(String),
}

pub struct AgentOrchestrator {
    llm: Arc<dyn LlmClient>,
    driver: Arc<dyn OsDriver>,
    max_steps: usize,
}

impl AgentOrchestrator {
    pub fn new(llm: Arc<dyn LlmClient>, driver: Arc<dyn OsDriver>) -> Self {
        Self {
            llm,
            driver,
            max_steps: 12,
        }
    }

    pub fn with_max_steps(mut self, max_steps: usize) -> Self {
        self.max_steps = max_steps;
        self
    }

    pub async fn run_task(
        &self,
        user_prompt: String,
        event_tx: mpsc::UnboundedSender<AgentEvent>,
        cancel: CancellationToken,
    ) {
        let tool_defs = tools::build_tool_definitions();
        let mut messages = vec![
            ChatMessage::system(SYSTEM_PROMPT),
            ChatMessage::user(user_prompt),
        ];

        for step in 1..=self.max_steps {
            if cancel.is_cancelled() {
                let _ = event_tx.send(AgentEvent::Cancelled);
                return;
            }

            let _ = event_tx.send(AgentEvent::StepStarted {
                step,
                max_steps: self.max_steps,
            });

            let resp = tokio::select! {
                _ = cancel.cancelled() => {
                    let _ = event_tx.send(AgentEvent::Cancelled);
                    return;
                }
                res = self.llm.chat(&messages, &tool_defs) => res,
            };

            let assistant_msg = match resp {
                Ok(r) => r.message,
                Err(e) => {
                    let _ = event_tx.send(AgentEvent::Error(format!("大模型调用失败: {:#}", e)));
                    return;
                }
            };

            if let Some(content) = assistant_msg.content.as_deref() {
                let trimmed = content.trim();
                if !trimmed.is_empty() {
                    let _ = event_tx.send(AgentEvent::Thought(trimmed.to_string()));
                }
            }

            let tool_calls = assistant_msg.tool_calls.clone().unwrap_or_default();
            messages.push(assistant_msg.clone());

            if tool_calls.is_empty() {
                let final_text = assistant_msg
                    .content
                    .unwrap_or_else(|| "任务已完成。".to_string());
                let _ = event_tx.send(AgentEvent::Finished(final_text));
                return;
            }

            for tc in tool_calls {
                if cancel.is_cancelled() {
                    let _ = event_tx.send(AgentEvent::Cancelled);
                    return;
                }

                let tool_name = tc.function.name.clone();
                let args: Value = serde_json::from_str(&tc.function.arguments)
                    .unwrap_or_else(|_| json!({}));
                let args_preview = serde_json::to_string(&args).unwrap_or_default();
                let tier = tool_tier(&tool_name).to_string();

                let risk = assess_tool_risk(&tool_name, &args);
                if risk.level == RiskLevel::HighRisk {
                    let (resp_tx, resp_rx) = oneshot::channel();
                    let _ = event_tx.send(AgentEvent::NeedConfirmation {
                        request: ConfirmationRequest {
                            id: tc.id.clone(),
                            tool_name: tool_name.clone(),
                            args_preview: args_preview.clone(),
                            reason: risk.reason,
                        },
                        responder: resp_tx,
                    });

                    let approved = tokio::select! {
                        _ = cancel.cancelled() => {
                            let _ = event_tx.send(AgentEvent::Cancelled);
                            return;
                        }
                        ans = resp_rx => ans.unwrap_or(false),
                    };

                    if !approved {
                        let msg = "用户拒绝执行该高危操作".to_string();
                        let _ = event_tx.send(AgentEvent::ToolFinished {
                            tool_name: tool_name.clone(),
                            success: false,
                            summary: msg.clone(),
                        });
                        messages.push(ChatMessage::tool_result(tc.id, msg));
                        continue;
                    }
                }

                let _ = event_tx.send(AgentEvent::ToolStarted {
                    tier,
                    tool_name: tool_name.clone(),
                    args_preview,
                });

                let exec_res = tokio::select! {
                    _ = cancel.cancelled() => {
                        let _ = event_tx.send(AgentEvent::Cancelled);
                        return;
                    }
                    r = self.execute_tool(&tool_name, &args) => r,
                };

                match exec_res {
                    Ok(output) => {
                        let _ = event_tx.send(AgentEvent::ToolFinished {
                            tool_name: tool_name.clone(),
                            success: true,
                            summary: summarize(&output, 220),
                        });
                        messages.push(ChatMessage::tool_result(tc.id, output));
                    }
                    Err(e) => {
                        let err_text = format!("工具执行错误: {:#}", e);
                        let _ = event_tx.send(AgentEvent::ToolFinished {
                            tool_name: tool_name.clone(),
                            success: false,
                            summary: summarize(&err_text, 220),
                        });
                        messages.push(ChatMessage::tool_result(tc.id, err_text));
                    }
                }
            }
        }

        let _ = event_tx.send(AgentEvent::Error(format!(
            "已达到最大执行步数限制 ({})，任务自动终止",
            self.max_steps
        )));
    }

    async fn execute_tool(&self, tool_name: &str, args: &Value) -> Result<String> {
        match tool_name {
            "list_running_apps" => {
                let apps = self.driver.list_running_apps().await?;
                Ok(serde_json::to_string_pretty(&apps)?)
            }
            "activate_app" => {
                let app_name = req_str(args, "app_name")?;
                self.driver.activate_app(app_name).await?;
                Ok(format!("已激活应用: {}", app_name))
            }
            "quit_app" => {
                let app_name = req_str(args, "app_name")?;
                let force = args.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
                self.driver.quit_app(app_name, force).await?;
                Ok(format!("已向应用 {} 发送退出指令 (force={})", app_name, force))
            }
            "run_command" => {
                let program = req_str(args, "program")?;
                let cmd_args: Vec<String> = args
                    .get("args")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| x.as_str().map(|s| s.to_string()))
                            .collect()
                    })
                    .unwrap_or_default();
                let out = self.driver.run_command(program, &cmd_args).await?;
                Ok(serde_json::to_string_pretty(&out)?)
            }
            "ax_snapshot" => {
                let app_name = req_str(args, "app_name")?;
                let filter = args.get("filter").and_then(|v| v.as_str());
                let max_depth = args
                    .get("max_depth")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(14) as usize;
                let max_nodes = args
                    .get("max_nodes")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(180) as usize;
                let nodes = self
                    .driver
                    .ax_snapshot(app_name, max_depth, max_nodes, filter)
                    .await?;
                Ok(serde_json::to_string_pretty(&nodes)?)
            }
            "ax_press" => {
                let node_ref = req_str(args, "node_ref")?;
                self.driver.ax_press(node_ref).await?;
                Ok(format!("已对控件 {} 执行 AXPress", node_ref))
            }
            "ax_set_value" => {
                let node_ref = req_str(args, "node_ref")?;
                let value = req_str(args, "value")?;
                self.driver.ax_set_value(node_ref, value).await?;
                Ok(format!("已向控件 {} 写入文本", node_ref))
            }
            "send_hotkey" => {
                let keys: Vec<String> = args
                    .get("keys")
                    .and_then(|v| v.as_array())
                    .ok_or_else(|| anyhow!("缺少 keys 数组参数"))?
                    .iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect();
                let target_app = args.get("app_name").and_then(|v| v.as_str());

                if let Some(app_name) = target_app {
                    // 无焦点兜底：记录原前台应用 -> 瞬切目标发送快捷键 -> 自动恢复原前台应用
                    let prev_app = self.driver.get_frontmost_app().await.ok().flatten();
                    self.driver.activate_app(app_name).await?;
                    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
                    let res = self.driver.send_hotkey(&keys).await;
                    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
                    if let Some(prev) = prev_app {
                        if !prev.eq_ignore_ascii_case(app_name) {
                            let _ = self.driver.activate_app(&prev).await;
                        }
                    }
                    res?;
                    Ok(format!(
                        "已向 {} 瞬切发送快捷键 {} 并恢复原前台焦点",
                        app_name,
                        keys.join("+")
                    ))
                } else {
                    self.driver.send_hotkey(&keys).await?;
                    Ok(format!("已发送快捷键: {}", keys.join("+")))
                }
            }
            _ => Err(anyhow!("未知工具: {}", tool_name)),
        }
    }
}

fn req_str<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args.get(key)
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("缺少字符串参数: {}", key))
}

fn tool_tier(name: &str) -> &'static str {
    match name {
        "list_running_apps" | "activate_app" | "quit_app" | "run_command" => "Tier 1",
        "ax_snapshot" | "ax_press" | "ax_set_value" | "send_hotkey" => "Tier 2 (AX)",
        _ => "Unknown",
    }
}

fn summarize(s: &str, max_chars: usize) -> String {
    let single_line = s.replace('\n', " ");
    if single_line.chars().count() <= max_chars {
        single_line
    } else {
        let mut out: String = single_line.chars().take(max_chars).collect();
        out.push_str("...");
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use llm_client::{ChatResponse, FunctionCall, ToolCall, ToolDefinition};
    use os_driver::{AppInfo, CommandOutput, PermissionStatus, UiNode};
    use std::sync::Mutex;

    struct MockLlm {
        responses: Mutex<Vec<ChatMessage>>,
    }

    #[async_trait]
    impl LlmClient for MockLlm {
        async fn chat(
            &self,
            _messages: &[ChatMessage],
            _tools: &[ToolDefinition],
        ) -> Result<ChatResponse> {
            let mut guard = self.responses.lock().unwrap();
            let msg = guard.remove(0);
            Ok(ChatResponse { message: msg })
        }
    }

    struct MockDriver {
        quit_called: Mutex<Vec<(String, bool)>>,
        commands_called: Mutex<Vec<(String, Vec<String>)>>,
    }

    #[async_trait]
    impl OsDriver for MockDriver {
        fn check_permissions(&self) -> PermissionStatus {
            PermissionStatus {
                accessibility_granted: true,
            }
        }
        async fn open_accessibility_settings(&self) -> Result<()> {
            Ok(())
        }
        async fn list_running_apps(&self) -> Result<Vec<AppInfo>> {
            Ok(vec![AppInfo {
                name: "Visual Studio Code".to_string(),
                pid: 1234,
            }])
        }
        async fn get_frontmost_app(&self) -> Result<Option<String>> {
            Ok(Some("computer-use".to_string()))
        }
        async fn activate_app(&self, _app_name: &str) -> Result<()> {
            Ok(())
        }
        async fn quit_app(&self, app_name: &str, force: bool) -> Result<()> {
            self.quit_called
                .lock()
                .unwrap()
                .push((app_name.to_string(), force));
            Ok(())
        }
        async fn run_command(&self, program: &str, args: &[String]) -> Result<CommandOutput> {
            self.commands_called
                .lock()
                .unwrap()
                .push((program.to_string(), args.to_vec()));
            Ok(CommandOutput {
                status_code: 0,
                stdout: "Extension disabled".to_string(),
                stderr: String::new(),
            })
        }
        async fn ax_snapshot(
            &self,
            _a: &str,
            _d: usize,
            _n: usize,
            _f: Option<&str>,
        ) -> Result<Vec<UiNode>> {
            Ok(vec![])
        }
        async fn ax_press(&self, _node_ref: &str) -> Result<()> {
            Ok(())
        }
        async fn ax_set_value(&self, _node_ref: &str, _value: &str) -> Result<()> {
            Ok(())
        }
        async fn send_hotkey(&self, _keys: &[String]) -> Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn test_close_vscode_tier1_flow() {
        let llm = Arc::new(MockLlm {
            responses: Mutex::new(vec![
                ChatMessage {
                    role: "assistant".into(),
                    content: Some("将通过 Tier 1 优雅退出 Visual Studio Code".into()),
                    tool_calls: Some(vec![ToolCall {
                        id: "call_1".into(),
                        kind: "function".into(),
                        function: FunctionCall {
                            name: "quit_app".into(),
                            arguments: r#"{"app_name":"Visual Studio Code","force":false}"#.into(),
                        },
                    }]),
                    tool_call_id: None,
                },
                ChatMessage {
                    role: "assistant".into(),
                    content: Some("已通过 Tier 1 优雅关闭 Visual Studio Code。".into()),
                    tool_calls: None,
                    tool_call_id: None,
                },
            ]),
        });

        let driver = Arc::new(MockDriver {
            quit_called: Mutex::new(vec![]),
            commands_called: Mutex::new(vec![]),
        });

        let orchestrator = AgentOrchestrator::new(llm, driver.clone());
        let (tx, mut rx) = mpsc::unbounded_channel();
        let cancel = CancellationToken::new();

        orchestrator
            .run_task("替我关闭VSCode".into(), tx, cancel)
            .await;

        let mut finished_msg = None;
        while let Ok(ev) = rx.try_recv() {
            if let AgentEvent::Finished(msg) = ev {
                finished_msg = Some(msg);
            }
        }

        assert!(finished_msg.is_some());
        assert_eq!(
            *driver.quit_called.lock().unwrap(),
            vec![("Visual Studio Code".to_string(), false)]
        );
    }

    #[tokio::test]
    async fn test_disable_rust_analyzer_safe_cli_no_prompt() {
        let llm = Arc::new(MockLlm {
            responses: Mutex::new(vec![
                ChatMessage {
                    role: "assistant".into(),
                    content: None,
                    tool_calls: Some(vec![ToolCall {
                        id: "call_2".into(),
                        kind: "function".into(),
                        function: FunctionCall {
                            name: "run_command".into(),
                            arguments: r#"{"program":"code","args":["--disable-extension","rust-lang.rust-analyzer"]}"#.into(),
                        },
                    }]),
                    tool_call_id: None,
                },
                ChatMessage {
                    role: "assistant".into(),
                    content: Some("已禁用 rust-analyzer 扩展。".into()),
                    tool_calls: None,
                    tool_call_id: None,
                },
            ]),
        });

        let driver = Arc::new(MockDriver {
            quit_called: Mutex::new(vec![]),
            commands_called: Mutex::new(vec![]),
        });

        let orchestrator = AgentOrchestrator::new(llm, driver.clone());
        let (tx, mut rx) = mpsc::unbounded_channel();
        let cancel = CancellationToken::new();

        orchestrator
            .run_task("关闭VSCode的rust-analyzer".into(), tx, cancel)
            .await;

        let mut saw_finished = false;
        while let Ok(ev) = rx.try_recv() {
            if matches!(ev, AgentEvent::Finished(_)) {
                saw_finished = true;
            }
        }
        assert!(saw_finished);
        assert_eq!(driver.commands_called.lock().unwrap().len(), 1);
    }
}
