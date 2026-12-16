use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RiskLevel {
    /// L0: 只读查询（自动放行）
    ReadOnly,
    /// L1: 常规安全操作（自动执行并播报）
    Standard,
    /// L2: 高危操作（强制暂停弹窗等待用户确认）
    HighRisk,
}

#[derive(Debug, Clone)]
pub struct RiskAssessment {
    pub level: RiskLevel,
    pub reason: String,
}

/// 评估单次工具调用的风险等级
pub fn assess_tool_risk(tool_name: &str, args: &Value) -> RiskAssessment {
    match tool_name {
        "list_running_apps" | "ax_snapshot" => RiskAssessment {
            level: RiskLevel::ReadOnly,
            reason: "只读系统状态或界面控件树查询".to_string(),
        },
        "activate_app" | "ax_press" | "ax_set_value" | "send_hotkey" => RiskAssessment {
            level: RiskLevel::Standard,
            reason: "常规界面交互操作".to_string(),
        },
        "quit_app" => {
            let force = args.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
            if force {
                RiskAssessment {
                    level: RiskLevel::HighRisk,
                    reason: "强制结束进程（kill -9）可能导致未保存数据丢失".to_string(),
                }
            } else {
                RiskAssessment {
                    level: RiskLevel::Standard,
                    reason: "优雅退出应用（会保留应用的未保存提示）".to_string(),
                }
            }
        }
        "run_command" => {
            let program = args
                .get("program")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let cmd_args: Vec<String> = args
                .get("args")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();

            // 白名单安全命令（如 VS Code 扩展查询/启用/禁用）直接归为 Standard
            let is_safe_vscode_cli = matches!(
                program,
                "code" | "/Applications/Visual Studio Code.app/Contents/Resources/app/bin/code"
            ) && cmd_args.first().is_some_and(|flag| {
                matches!(
                    flag.as_str(),
                    "--list-extensions" | "--disable-extension" | "--enable-extension" | "--version"
                )
            });

            if is_safe_vscode_cli {
                RiskAssessment {
                    level: RiskLevel::Standard,
                    reason: "受控 VS Code 扩展管理 CLI 命令".to_string(),
                }
            } else {
                RiskAssessment {
                    level: RiskLevel::HighRisk,
                    reason: format!(
                        "执行本地终端命令 `{} {}`，需要用户明确确认",
                        program,
                        cmd_args.join(" ")
                    ),
                }
            }
        }
        _ => RiskAssessment {
            level: RiskLevel::HighRisk,
            reason: format!("未知工具调用: {}", tool_name),
        },
    }
}
