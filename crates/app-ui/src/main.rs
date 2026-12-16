use agent_core::{AgentEvent, AgentOrchestrator, ConfirmationRequest};
use iced::widget::{
    button, column, container, row, rule, scrollable, text_input, Space,
};
use iced::{window, Alignment, Color, Element, Font, Length, Size, Subscription, Task, Theme};

/// 封装 text 控件，强制开启 Shaping::Advanced 以正确渲染中文、全角标点与 Emoji
fn text<'a>(fragment: impl iced::widget::text::IntoFragment<'a>) -> iced::widget::Text<'a> {
    iced::widget::text(fragment).shaping(iced::widget::text::Shaping::Advanced)
}
use llm_client::{LlmConfig, OpenAiCompatibleClient};
use os_driver::{create_default_driver, OsDriver};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

fn load_dotenv() {
    let Ok(content) = std::fs::read_to_string(".env") else {
        return;
    };
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            let key = k.trim();
            let val = v.trim().trim_matches('"').trim_matches('\'');
            if std::env::var(key).is_err() {
                std::env::set_var(key, val);
            }
        }
    }
}

pub fn main() -> iced::Result {
    load_dotenv();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
        )
        .init();

    let app = iced::application(App::new, App::update, App::view)
        .title("Computer Use - Rust Desktop Agent")
        .subscription(App::subscription)
        .theme(App::theme)
        .window(window::Settings {
            size: Size::new(820.0, 620.0),
            level: window::Level::AlwaysOnTop,
            ..Default::default()
        });

    #[cfg(target_os = "macos")]
    let app = app.default_font(Font::with_name("PingFang SC"));

    app.run()
}

#[derive(Debug, Clone)]
enum LogKind {
    User,
    Info,
    Thought,
    Tool,
    Success,
    Error,
}

#[derive(Debug, Clone)]
struct LogEntry {
    kind: LogKind,
    text: String,
}

struct PendingConfirmation {
    request: ConfirmationRequest,
    responder: oneshot::Sender<bool>,
}

struct App {
    driver: Arc<dyn OsDriver>,
    accessibility_granted: bool,
    always_on_top: bool,

    // LLM 设置
    show_settings: bool,
    base_url: String,
    api_key: String,
    model: String,

    // 任务输入与运行状态
    prompt: String,
    running: bool,
    logs: Vec<LogEntry>,
    event_rx: Option<mpsc::UnboundedReceiver<AgentEvent>>,
    cancel_token: Option<CancellationToken>,
    pending_confirm: Option<PendingConfirmation>,
}

#[derive(Debug, Clone)]
enum Message {
    PromptChanged(String),
    QuickPrompt(String),
    RunTask,
    StopTask,
    PollEvents,
    ConfirmAction(bool),
    ToggleSettings,
    ToggleAlwaysOnTop,
    BaseUrlChanged(String),
    ApiKeyChanged(String),
    ModelChanged(String),
    RefreshPermissions,
    OpenAccessibilitySettings,
    ClearLogs,
    Noop,
}

impl App {
    fn new() -> (Self, Task<Message>) {
        let driver = create_default_driver();
        let perm = driver.check_permissions();
        let cfg = LlmConfig::from_env();

        let mut logs = vec![LogEntry {
            kind: LogKind::Info,
            text: "已就绪。采用无焦点优先 + 三级路由策略：优先后台系统/CLI 与 AX 无障碍树，尽量不切换前台焦点。".to_string(),
        }];

        if !perm.accessibility_granted {
            logs.push(LogEntry {
                kind: LogKind::Error,
                text: "提示：当前尚未授予 macOS 辅助功能权限。Tier 1 应用退出与 CLI 仍可用，若需 Tier 2 无障碍控件树操作请点击右上角授权。".to_string(),
            });
        }

        let app = Self {
            driver,
            accessibility_granted: perm.accessibility_granted,
            always_on_top: true,
            show_settings: cfg.api_key.trim().is_empty(),
            base_url: cfg.base_url,
            api_key: cfg.api_key,
            model: cfg.model,
            prompt: String::new(),
            running: false,
            logs,
            event_rx: None,
            cancel_token: None,
            pending_confirm: None,
        };
        (app, Task::none())
    }

    fn theme(&self) -> Theme {
        Theme::Dark
    }

    fn subscription(&self) -> Subscription<Message> {
        if self.running {
            iced::time::every(Duration::from_millis(40)).map(|_| Message::PollEvents)
        } else {
            Subscription::none()
        }
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::PromptChanged(val) => {
                self.prompt = val;
                Task::none()
            }
            Message::QuickPrompt(val) => {
                self.prompt = val;
                Task::none()
            }
            Message::ToggleSettings => {
                self.show_settings = !self.show_settings;
                Task::none()
            }
            Message::ToggleAlwaysOnTop => {
                self.always_on_top = !self.always_on_top;
                let level = if self.always_on_top {
                    window::Level::AlwaysOnTop
                } else {
                    window::Level::Normal
                };
                window::oldest().and_then(move |id| window::set_level(id, level))
            }
            Message::BaseUrlChanged(v) => {
                self.base_url = v;
                Task::none()
            }
            Message::ApiKeyChanged(v) => {
                self.api_key = v;
                Task::none()
            }
            Message::ModelChanged(v) => {
                self.model = v;
                Task::none()
            }
            Message::RefreshPermissions => {
                self.accessibility_granted = self.driver.check_permissions().accessibility_granted;
                Task::none()
            }
            Message::OpenAccessibilitySettings => {
                let driver = Arc::clone(&self.driver);
                Task::perform(
                    async move {
                        let _ = driver.open_accessibility_settings().await;
                    },
                    |_| Message::Noop,
                )
            }
            Message::ClearLogs => {
                self.logs.clear();
                Task::none()
            }
            Message::RunTask => {
                let user_prompt = self.prompt.trim().to_string();
                if user_prompt.is_empty() || self.running {
                    return Task::none();
                }

                let llm_cfg = LlmConfig {
                    base_url: self.base_url.trim().to_string(),
                    api_key: self.api_key.trim().to_string(),
                    model: self.model.trim().to_string(),
                };

                let llm = match OpenAiCompatibleClient::new(llm_cfg) {
                    Ok(c) => Arc::new(c),
                    Err(e) => {
                        self.logs.push(LogEntry {
                            kind: LogKind::Error,
                            text: format!("初始化模型客户端失败: {:#}", e),
                        });
                        return Task::none();
                    }
                };

                self.logs.push(LogEntry {
                    kind: LogKind::User,
                    text: format!("指令: {}", user_prompt),
                });
                self.prompt.clear();
                self.running = true;
                self.pending_confirm = None;

                let (tx, rx) = mpsc::unbounded_channel();
                let cancel = CancellationToken::new();
                self.event_rx = Some(rx);
                self.cancel_token = Some(cancel.clone());

                let driver = Arc::clone(&self.driver);
                tokio::spawn(async move {
                    let orchestrator = AgentOrchestrator::new(llm, driver);
                    orchestrator.run_task(user_prompt, tx, cancel).await;
                });

                Task::none()
            }
            Message::StopTask => {
                if let Some(cancel) = self.cancel_token.take() {
                    cancel.cancel();
                }
                if let Some(pending) = self.pending_confirm.take() {
                    let _ = pending.responder.send(false);
                }
                self.running = false;
                self.event_rx = None;
                self.logs.push(LogEntry {
                    kind: LogKind::Error,
                    text: "已触发紧急停止，任务中止。".to_string(),
                });
                Task::none()
            }
            Message::ConfirmAction(approved) => {
                if let Some(pending) = self.pending_confirm.take() {
                    self.logs.push(LogEntry {
                        kind: if approved {
                            LogKind::Info
                        } else {
                            LogKind::Error
                        },
                        text: format!(
                            "高危操作 [{}]：用户已{}",
                            pending.request.tool_name,
                            if approved { "允许" } else { "拒绝" }
                        ),
                    });
                    let _ = pending.responder.send(approved);
                }
                Task::none()
            }
            Message::PollEvents => {
                let mut finished = false;
                if let Some(rx) = self.event_rx.as_mut() {
                    while let Ok(ev) = rx.try_recv() {
                        match ev {
                            AgentEvent::StepStarted { step, max_steps } => {
                                self.logs.push(LogEntry {
                                    kind: LogKind::Info,
                                    text: format!("--- 第 {}/{} 步 ---", step, max_steps),
                                });
                            }
                            AgentEvent::Thought(t) => {
                                self.logs.push(LogEntry {
                                    kind: LogKind::Thought,
                                    text: format!("思考: {}", t),
                                });
                            }
                            AgentEvent::ToolStarted {
                                tier,
                                tool_name,
                                args_preview,
                            } => {
                                self.logs.push(LogEntry {
                                    kind: LogKind::Tool,
                                    text: format!("[{}] 调用 {} {}", tier, tool_name, args_preview),
                                });
                            }
                            AgentEvent::ToolFinished {
                                tool_name,
                                success,
                                summary,
                            } => {
                                self.logs.push(LogEntry {
                                    kind: if success {
                                        LogKind::Success
                                    } else {
                                        LogKind::Error
                                    },
                                    text: format!(
                                        "{} {}: {}",
                                        if success { "✓" } else { "✗" },
                                        tool_name,
                                        summary
                                    ),
                                });
                            }
                            AgentEvent::NeedConfirmation { request, responder } => {
                                self.pending_confirm = Some(PendingConfirmation {
                                    request,
                                    responder,
                                });
                            }
                            AgentEvent::Finished(msg) => {
                                self.logs.push(LogEntry {
                                    kind: LogKind::Success,
                                    text: format!("完成: {}", msg),
                                });
                                finished = true;
                            }
                            AgentEvent::Cancelled => {
                                finished = true;
                            }
                            AgentEvent::Error(err) => {
                                self.logs.push(LogEntry {
                                    kind: LogKind::Error,
                                    text: format!("错误: {}", err),
                                });
                                finished = true;
                            }
                        }
                    }
                }
                if finished {
                    self.running = false;
                    self.event_rx = None;
                    self.cancel_token = None;
                    self.pending_confirm = None;
                }
                Task::none()
            }
            Message::Noop => Task::none(),
        }
    }

    fn view(&self) -> Element<'_, Message> {
        let perm_label = if self.accessibility_granted {
            text("AX 权限: 已授权").color(Color::from_rgb(0.35, 0.85, 0.45))
        } else {
            text("AX 权限: 未授权").color(Color::from_rgb(0.95, 0.70, 0.25))
        };

        let mut header_row = row![
            text("Computer Use (Rust + iced)").size(20),
            Space::new().width(Length::Fill),
            perm_label,
        ]
        .spacing(10)
        .align_y(Alignment::Center);

        if !self.accessibility_granted {
            header_row = header_row.push(
                button(text("去授权").size(13)).on_press(Message::OpenAccessibilitySettings),
            );
        }

        header_row = header_row
            .push(button(text("刷新").size(13)).on_press(Message::RefreshPermissions))
            .push(
                button(text(if self.always_on_top { "置顶: 开" } else { "置顶: 关" }).size(13))
                    .on_press(Message::ToggleAlwaysOnTop)
                    .style(if self.always_on_top {
                        button::primary
                    } else {
                        button::secondary
                    }),
            )
            .push(
                button(text(if self.show_settings { "收起设置" } else { "模型设置" }).size(13))
                    .on_press(Message::ToggleSettings),
            );

        let mut content = column![header_row, rule::horizontal(1)].spacing(12);

        if self.show_settings {
            let settings_panel = container(
                column![
                    row![
                        text("Base URL:").width(85),
                        text_input("https://api.openai.com/v1", &self.base_url)
                            .on_input(Message::BaseUrlChanged),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                    row![
                        text("Model:").width(85),
                        text_input("gpt-4o-mini / deepseek-chat", &self.model)
                            .on_input(Message::ModelChanged),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                    row![
                        text("API Key:").width(85),
                        text_input("sk-...", &self.api_key)
                            .secure(true)
                            .on_input(Message::ApiKeyChanged),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                ]
                .spacing(8),
            )
            .padding(12)
            .style(container::rounded_box);

            content = content.push(settings_panel);
        }

        // 输入栏
        let action_btn = if self.running {
            button(text("紧急停止").size(14))
                .on_press(Message::StopTask)
                .style(button::danger)
        } else {
            button(text("执行").size(14))
                .on_press(Message::RunTask)
                .style(button::primary)
        };

        let input_row = row![
            text_input(
                "输入指令，例如：关闭 VS Code 的 rust-analyzer / 替我关闭 VS Code",
                &self.prompt
            )
            .on_input(Message::PromptChanged)
            .on_submit(Message::RunTask)
            .padding(10),
            action_btn,
        ]
        .spacing(10)
        .align_y(Alignment::Center);

        let quick_row = row![
            text("快捷测试:").size(13).color(Color::from_rgb(0.65, 0.65, 0.70)),
            button(text("替我关闭 VS Code").size(12))
                .on_press(Message::QuickPrompt("替我关闭 VS Code".into()))
                .style(button::secondary),
            button(text("关闭 VS Code 的 rust-analyzer").size(12))
                .on_press(Message::QuickPrompt("关闭 VS Code 的 rust-analyzer".into()))
                .style(button::secondary),
            button(text("列出正在运行的应用").size(12))
                .on_press(Message::QuickPrompt("列出当前正在运行的应用".into()))
                .style(button::secondary),
            Space::new().width(Length::Fill),
            button(text("清空日志").size(12))
                .on_press(Message::ClearLogs)
                .style(button::secondary),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        content = content.push(input_row).push(quick_row);

        // 高危操作确认条
        if let Some(pending) = &self.pending_confirm {
            let confirm_box = container(
                column![
                    text(format!("⚠ 高危操作确认: {}", pending.request.tool_name))
                        .size(15)
                        .color(Color::from_rgb(1.0, 0.75, 0.30)),
                    text(format!("原因: {}", pending.request.reason)).size(13),
                    text(format!("参数: {}", pending.request.args_preview))
                        .size(12)
                        .color(Color::from_rgb(0.75, 0.75, 0.80)),
                    row![
                        button(text("允许执行").size(13))
                            .on_press(Message::ConfirmAction(true))
                            .style(button::primary),
                        button(text("拒绝").size(13))
                            .on_press(Message::ConfirmAction(false))
                            .style(button::danger),
                    ]
                    .spacing(10),
                ]
                .spacing(6),
            )
            .padding(12)
            .width(Length::Fill)
            .style(container::bordered_box);

            content = content.push(confirm_box);
        }

        // 执行日志时间线
        let mut log_col = column![].spacing(6);
        for entry in &self.logs {
            let color = match entry.kind {
                LogKind::User => Color::from_rgb(0.45, 0.75, 1.0),
                LogKind::Info => Color::from_rgb(0.72, 0.72, 0.78),
                LogKind::Thought => Color::from_rgb(0.85, 0.80, 0.55),
                LogKind::Tool => Color::from_rgb(0.75, 0.60, 1.0),
                LogKind::Success => Color::from_rgb(0.40, 0.88, 0.55),
                LogKind::Error => Color::from_rgb(0.95, 0.45, 0.45),
            };
            log_col = log_col.push(text(&entry.text).size(13).color(color));
        }

        let log_view = container(scrollable(log_col).height(Length::Fill))
            .padding(12)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(container::rounded_box);

        content = content.push(log_view);

        container(content)
            .padding(16)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }
}
