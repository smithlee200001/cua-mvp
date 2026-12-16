pub mod ax;

use crate::{AppInfo, CommandOutput, OsDriver, PermissionStatus, UiNode};
use anyhow::{anyhow, Context, Result};
use async_trait::async_trait;
use ax::AxSession;
use std::sync::Arc;
use std::time::Duration;
use sysinfo::System;
use tokio::process::Command;

pub struct MacOsDriver {
    ax: Arc<AxSession>,
}

impl MacOsDriver {
    pub fn new() -> Self {
        Self {
            ax: Arc::new(AxSession::new()),
        }
    }

    fn normalize_app_alias(name: &str) -> String {
        let lower = name.trim().to_lowercase();
        match lower.as_str() {
            "vscode" | "vs code" | "code" => "Visual Studio Code".to_string(),
            "chrome" => "Google Chrome".to_string(),
            "wechat" | "微信" => "WeChat".to_string(),
            _ => name.trim().to_string(),
        }
    }

    async fn resolve_pid(&self, app_name: &str) -> Result<i32> {
        let normalized = Self::normalize_app_alias(app_name);
        let apps = self.list_running_apps().await?;

        let target_lower = normalized.to_lowercase();
        if let Some(app) = apps.iter().find(|a| a.name.to_lowercase() == target_lower) {
            return Ok(app.pid);
        }
        if let Some(app) = apps
            .iter()
            .find(|a| a.name.to_lowercase().contains(&target_lower))
        {
            return Ok(app.pid);
        }

        // VS Code 在 macOS 进程名有时显示为 Electron 或 Code
        if target_lower.contains("visual studio code") {
            if let Some(app) = apps
                .iter()
                .find(|a| a.name.eq_ignore_ascii_case("Code") || a.name.eq_ignore_ascii_case("Electron"))
            {
                return Ok(app.pid);
            }
        }

        Err(anyhow!("未找到正在运行的应用: {}", normalized))
    }
}

impl Default for MacOsDriver {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl OsDriver for MacOsDriver {
    fn check_permissions(&self) -> PermissionStatus {
        self.ax.check_permissions()
    }

    async fn open_accessibility_settings(&self) -> Result<()> {
        // 先调用 macOS 原生授权提示，让系统自动把实际归属的宿主进程加入辅助功能列表
        let ax = Arc::clone(&self.ax);
        let _ = tokio::task::spawn_blocking(move || ax.prompt_accessibility_permission()).await;

        Command::new("open")
            .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
            .status()
            .await
            .context("打开 macOS 辅助功能设置失败")?;
        Ok(())
    }

    async fn list_running_apps(&self) -> Result<Vec<AppInfo>> {
        // 优先用 AppleScript 列出可见的 GUI 应用名称与 PID
        let script = r#"
            set output to ""
            tell application "System Events"
                repeat with p in (every application process whose background only is false)
                    set output to output & (name of p) & "\t" & (unix id of p) & "\n"
                end repeat
            end tell
            return output
        "#;

        let out = Command::new("osascript")
            .arg("-e")
            .arg(script)
            .output()
            .await;

        if let Ok(output) = out {
            if output.status.success() {
                let text = String::from_utf8_lossy(&output.stdout);
                let mut apps = Vec::new();
                for line in text.lines() {
                    let parts: Vec<&str> = line.split('\t').collect();
                    if parts.len() == 2 {
                        if let Ok(pid) = parts[1].trim().parse::<i32>() {
                            apps.push(AppInfo {
                                name: parts[0].trim().to_string(),
                                pid,
                            });
                        }
                    }
                }
                if !apps.is_empty() {
                    return Ok(apps);
                }
            }
        }

        // 回退到 sysinfo
        let mut sys = System::new_all();
        sys.refresh_all();
        let apps = sys
            .processes()
            .iter()
            .map(|(pid, proc_)| AppInfo {
                name: proc_.name().to_string_lossy().into_owned(),
                pid: pid.as_u32() as i32,
            })
            .collect();
        Ok(apps)
    }

    async fn get_frontmost_app(&self) -> Result<Option<String>> {
        let script = r#"tell application "System Events" to get name of first application process whose frontmost is true"#;
        let out = Command::new("osascript")
            .arg("-e")
            .arg(script)
            .output()
            .await
            .context("获取当前前台应用失败")?;

        if out.status.success() {
            let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !name.is_empty() {
                return Ok(Some(name));
            }
        }
        Ok(None)
    }

    async fn activate_app(&self, app_name: &str) -> Result<()> {
        let normalized = Self::normalize_app_alias(app_name);
        let escaped = normalized.replace('"', "\\\"");
        let script = format!("tell application \"{}\" to activate", escaped);
        let output = Command::new("osascript")
            .arg("-e")
            .arg(&script)
            .output()
            .await
            .context("执行 osascript 激活应用失败")?;

        if !output.status.success() {
            return Err(anyhow!(
                "激活应用 {} 失败: {}",
                normalized,
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(())
    }

    async fn quit_app(&self, app_name: &str, force: bool) -> Result<()> {
        let normalized = Self::normalize_app_alias(app_name);
        if force {
            let pid = self.resolve_pid(&normalized).await?;
            let status = Command::new("kill")
                .args(["-9", &pid.to_string()])
                .status()
                .await
                .context("强制结束进程失败")?;
            if !status.success() {
                return Err(anyhow!("强制关闭 {} (PID {}) 失败", normalized, pid));
            }
            return Ok(());
        }

        let escaped = normalized.replace('"', "\\\"");
        let script = format!("tell application \"{}\" to quit", escaped);
        let output = Command::new("osascript")
            .arg("-e")
            .arg(&script)
            .output()
            .await
            .context("执行 osascript 优雅退出失败")?;

        if !output.status.success() {
            return Err(anyhow!(
                "退出应用 {} 失败: {}",
                normalized,
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(())
    }

    async fn run_command(&self, program: &str, args: &[String]) -> Result<CommandOutput> {
        let fut = Command::new(program).args(args).output();
        let output = tokio::time::timeout(Duration::from_secs(30), fut)
            .await
            .context("命令执行超时 (30s)")?
            .with_context(|| format!("无法启动命令: {}", program))?;

        let status_code = output.status.code().unwrap_or(-1);
        let stdout = truncate_output(&String::from_utf8_lossy(&output.stdout), 4000);
        let stderr = truncate_output(&String::from_utf8_lossy(&output.stderr), 2000);

        Ok(CommandOutput {
            status_code,
            stdout,
            stderr,
        })
    }

    async fn ax_snapshot(
        &self,
        app_name: &str,
        max_depth: usize,
        max_nodes: usize,
        filter: Option<&str>,
    ) -> Result<Vec<UiNode>> {
        let pid = self.resolve_pid(app_name).await?;
        let ax = Arc::clone(&self.ax);
        let filter_owned = filter.map(|s| s.to_string());
        tokio::task::spawn_blocking(move || {
            ax.snapshot_pid(pid, max_depth, max_nodes, filter_owned.as_deref())
        })
        .await
        .context("AX 快照线程异常")?
    }

    async fn ax_press(&self, node_ref: &str) -> Result<()> {
        let ax = Arc::clone(&self.ax);
        let key = node_ref.to_string();
        tokio::task::spawn_blocking(move || ax.press(&key))
            .await
            .context("AX 点击线程异常")?
    }

    async fn ax_set_value(&self, node_ref: &str, value: &str) -> Result<()> {
        let ax = Arc::clone(&self.ax);
        let key = node_ref.to_string();
        let val = value.to_string();
        tokio::task::spawn_blocking(move || ax.set_value(&key, &val))
            .await
            .context("AX 赋值线程异常")?
    }

    async fn send_hotkey(&self, keys: &[String]) -> Result<()> {
        if keys.is_empty() {
            return Err(anyhow!("快捷键不能为空"));
        }
        let mut modifiers = Vec::new();
        let mut main_key = None;

        for k in keys {
            match k.to_lowercase().as_str() {
                "cmd" | "command" | "meta" | "super" => modifiers.push("command down"),
                "shift" => modifiers.push("shift down"),
                "ctrl" | "control" => modifiers.push("control down"),
                "alt" | "opt" | "option" => modifiers.push("option down"),
                other => main_key = Some(other.to_string()),
            }
        }

        let key = main_key.ok_or_else(|| anyhow!("快捷键缺少主键"))?;
        let mod_clause = if modifiers.is_empty() {
            String::new()
        } else {
            format!(" using {{{}}}", modifiers.join(", "))
        };

        let script = match key.as_str() {
            "enter" | "return" => format!(
                "tell application \"System Events\" to key code 36{}",
                mod_clause
            ),
            "esc" | "escape" => format!(
                "tell application \"System Events\" to key code 53{}",
                mod_clause
            ),
            "tab" => format!(
                "tell application \"System Events\" to key code 48{}",
                mod_clause
            ),
            "space" => format!(
                "tell application \"System Events\" to key code 49{}",
                mod_clause
            ),
            k => {
                let escaped = k.replace('"', "\\\"");
                format!(
                    "tell application \"System Events\" to keystroke \"{}\"{}",
                    escaped, mod_clause
                )
            }
        };

        let output = Command::new("osascript")
            .arg("-e")
            .arg(&script)
            .output()
            .await
            .context("发送快捷键失败")?;

        if !output.status.success() {
            return Err(anyhow!(
                "发送快捷键失败: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(())
    }
}

fn truncate_output(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars).collect();
        out.push_str("\n...[output truncated]");
        out
    }
}
