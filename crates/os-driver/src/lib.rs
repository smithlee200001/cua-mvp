use anyhow::Result;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[cfg(target_os = "macos")]
pub mod macos;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppInfo {
    pub name: String,
    pub pid: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandOutput {
    pub status_code: i32,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PermissionStatus {
    pub accessibility_granted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiNode {
    pub ref_id: String,
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    pub enabled: bool,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub actions: Vec<String>,
}

/// 跨平台操作系统驱动统一接口（覆盖 Tier 1 系统/CLI 与 Tier 2 原生无障碍树）
#[async_trait]
pub trait OsDriver: Send + Sync {
    /// 检查当前进程是否已获得操作系统无障碍控制权限
    fn check_permissions(&self) -> PermissionStatus;

    /// 打开系统无障碍权限设置页
    async fn open_accessibility_settings(&self) -> Result<()>;

    // --- Tier 1: 系统与应用控制 ---
    async fn list_running_apps(&self) -> Result<Vec<AppInfo>>;
    async fn get_frontmost_app(&self) -> Result<Option<String>>;
    async fn activate_app(&self, app_name: &str) -> Result<()>;
    async fn quit_app(&self, app_name: &str, force: bool) -> Result<()>;
    async fn run_command(&self, program: &str, args: &[String]) -> Result<CommandOutput>;

    // --- Tier 2: 原生无障碍树（macOS AX / Windows UIA）---
    async fn ax_snapshot(
        &self,
        app_name: &str,
        max_depth: usize,
        max_nodes: usize,
        filter: Option<&str>,
    ) -> Result<Vec<UiNode>>;
    async fn ax_press(&self, node_ref: &str) -> Result<()>;
    async fn ax_set_value(&self, node_ref: &str, value: &str) -> Result<()>;
    async fn send_hotkey(&self, keys: &[String]) -> Result<()>;
}

pub fn create_default_driver() -> Arc<dyn OsDriver> {
    #[cfg(target_os = "macos")]
    {
        Arc::new(macos::MacOsDriver::new())
    }
    #[cfg(not(target_os = "macos"))]
    {
        compile_error!("MVP 阶段一当前仅实现 macOS 后端，Windows/Linux 后端将在阶段三补齐");
    }
}
