use anyhow::{anyhow, Context, Result};
use async_trait::async_trait;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
}

impl LlmConfig {
    pub fn from_env() -> Self {
        let base_url = std::env::var("LLM_BASE_URL")
            .unwrap_or_else(|_| "https://api.openai.com/v1".to_string());
        let api_key = std::env::var("LLM_API_KEY").unwrap_or_default();
        let model = std::env::var("LLM_MODEL").unwrap_or_else(|_| "gpt-4o-mini".to_string());
        Self {
            base_url,
            api_key,
            model,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

impl ChatMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: "system".to_string(),
            content: Some(content.into()),
            tool_calls: None,
            tool_call_id: None,
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: "user".to_string(),
            content: Some(content.into()),
            tool_calls: None,
            tool_call_id: None,
        }
    }

    pub fn tool_result(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: "tool".to_string(),
            content: Some(content.into()),
            tool_calls: None,
            tool_call_id: Some(tool_call_id.into()),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDefinition {
    #[serde(rename = "type")]
    pub kind: String,
    pub function: FunctionDefinition,
}

impl ToolDefinition {
    pub fn new(name: impl Into<String>, description: impl Into<String>, parameters: Value) -> Self {
        Self {
            kind: "function".to_string(),
            function: FunctionDefinition {
                name: name.into(),
                description: description.into(),
                parameters,
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FunctionDefinition {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub function: FunctionCall,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FunctionCall {
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone)]
pub struct ChatResponse {
    pub message: ChatMessage,
}

#[async_trait]
pub trait LlmClient: Send + Sync {
    async fn chat(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
    ) -> Result<ChatResponse>;
}

pub struct OpenAiCompatibleClient {
    http: Client,
    config: LlmConfig,
}

impl OpenAiCompatibleClient {
    pub fn new(config: LlmConfig) -> Result<Self> {
        let http = Client::builder()
            .timeout(Duration::from_secs(90))
            .build()
            .context("构建 HTTP 客户端失败")?;
        Ok(Self { http, config })
    }
}

#[derive(Serialize)]
struct ChatCompletionRequest<'a> {
    model: &'a str,
    messages: &'a [ChatMessage],
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<ToolDefinition>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
}

#[derive(Deserialize)]
struct ChatCompletionResponse {
    choices: Vec<Choice>,
}

#[derive(Deserialize)]
struct Choice {
    message: ChatMessage,
}

#[derive(Serialize)]
struct ResponsesTool<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    name: &'a str,
    description: &'a str,
    parameters: &'a Value,
}

#[derive(Serialize)]
struct ResponsesRequest<'a> {
    model: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    instructions: Option<String>,
    input: Vec<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<ResponsesTool<'a>>,
}

#[derive(Deserialize)]
struct ResponsesApiResponse {
    #[serde(default)]
    output: Vec<Value>,
    #[serde(default)]
    output_text: Option<String>,
}

fn is_reasoning_model(model: &str) -> bool {
    let m = model.trim().to_lowercase();
    m.starts_with("gpt-5")
        || m.starts_with("gpt-6")
        || m.starts_with("o1")
        || m.starts_with("o3")
        || m.starts_with("o4")
}

fn build_responses_payload<'a>(
    model: &'a str,
    messages: &[ChatMessage],
    tools: &'a [ToolDefinition],
) -> ResponsesRequest<'a> {
    let mut system_parts = Vec::new();
    let mut input = Vec::new();

    for msg in messages {
        match msg.role.as_str() {
            "system" => {
                if let Some(c) = &msg.content {
                    if !c.trim().is_empty() {
                        system_parts.push(c.clone());
                    }
                }
            }
            "user" => {
                input.push(serde_json::json!({
                    "type": "message",
                    "role": "user",
                    "content": msg.content.clone().unwrap_or_default()
                }));
            }
            "assistant" => {
                if let Some(c) = &msg.content {
                    if !c.trim().is_empty() {
                        input.push(serde_json::json!({
                            "type": "message",
                            "role": "assistant",
                            "content": c
                        }));
                    }
                }
                if let Some(calls) = &msg.tool_calls {
                    for tc in calls {
                        input.push(serde_json::json!({
                            "type": "function_call",
                            "call_id": tc.id,
                            "name": tc.function.name,
                            "arguments": tc.function.arguments
                        }));
                    }
                }
            }
            "tool" => {
                if let Some(call_id) = &msg.tool_call_id {
                    input.push(serde_json::json!({
                        "type": "function_call_output",
                        "call_id": call_id,
                        "output": msg.content.clone().unwrap_or_default()
                    }));
                }
            }
            _ => {}
        }
    }

    let instructions = if system_parts.is_empty() {
        None
    } else {
        Some(system_parts.join("\n\n"))
    };

    let resp_tools = tools
        .iter()
        .map(|t| ResponsesTool {
            kind: "function",
            name: &t.function.name,
            description: &t.function.description,
            parameters: &t.function.parameters,
        })
        .collect();

    ResponsesRequest {
        model,
        instructions,
        input,
        tools: resp_tools,
    }
}

fn parse_responses_api_body(text: &str) -> Result<ChatMessage> {
    let parsed: ResponsesApiResponse = serde_json::from_str(text)
        .with_context(|| format!("解析 /responses 响应 JSON 失败: {}", text))?;

    let mut text_parts = Vec::new();
    let mut tool_calls = Vec::new();

    for item in &parsed.output {
        let item_type = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
        match item_type {
            "message" => {
                if let Some(contents) = item.get("content").and_then(|v| v.as_array()) {
                    for part in contents {
                        if let Some(t) = part.get("text").and_then(|v| v.as_str()) {
                            if !t.trim().is_empty() {
                                text_parts.push(t.to_string());
                            }
                        }
                    }
                }
            }
            "function_call" => {
                let call_id = item
                    .get("call_id")
                    .or_else(|| item.get("id"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("call_0")
                    .to_string();
                let name = item
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let arguments = item
                    .get("arguments")
                    .and_then(|v| v.as_str())
                    .unwrap_or("{}")
                    .to_string();

                if !name.is_empty() {
                    tool_calls.push(ToolCall {
                        id: call_id,
                        kind: "function".to_string(),
                        function: FunctionCall { name, arguments },
                    });
                }
            }
            _ => {}
        }
    }

    if text_parts.is_empty() {
        if let Some(ot) = parsed.output_text {
            if !ot.trim().is_empty() {
                text_parts.push(ot);
            }
        }
    }

    let content = if text_parts.is_empty() {
        None
    } else {
        Some(text_parts.join("\n"))
    };

    let tool_calls = if tool_calls.is_empty() {
        None
    } else {
        Some(tool_calls)
    };

    Ok(ChatMessage {
        role: "assistant".to_string(),
        content,
        tool_calls,
        tool_call_id: None,
    })
}

impl OpenAiCompatibleClient {
    async fn send_chat_completions(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
        temperature: Option<f32>,
    ) -> Result<(reqwest::StatusCode, String)> {
        let endpoint = format!(
            "{}/chat/completions",
            self.config.base_url.trim_end_matches('/')
        );
        let body = ChatCompletionRequest {
            model: &self.config.model,
            messages,
            tools: tools.to_vec(),
            temperature,
        };

        let mut req = self.http.post(&endpoint).json(&body);
        if !self.config.api_key.trim().is_empty() {
            req = req.bearer_auth(self.config.api_key.trim());
        }

        let resp = req
            .send()
            .await
            .with_context(|| format!("请求模型接口失败: {}", endpoint))?;

        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        Ok((status, text))
    }

    async fn send_responses_api(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
    ) -> Result<ChatResponse> {
        let endpoint = format!("{}/responses", self.config.base_url.trim_end_matches('/'));
        let body = build_responses_payload(&self.config.model, messages, tools);

        let mut req = self.http.post(&endpoint).json(&body);
        if !self.config.api_key.trim().is_empty() {
            req = req.bearer_auth(self.config.api_key.trim());
        }

        let resp = req
            .send()
            .await
            .with_context(|| format!("请求 Responses API 失败: {}", endpoint))?;

        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(anyhow!(
                "Responses API 返回错误 HTTP {}: {}",
                status,
                text
            ));
        }

        let message = parse_responses_api_body(&text)?;
        Ok(ChatResponse { message })
    }
}

#[async_trait]
impl LlmClient for OpenAiCompatibleClient {
    async fn chat(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
    ) -> Result<ChatResponse> {
        if self.config.api_key.trim().is_empty()
            && !self.config.base_url.contains("127.0.0.1")
            && !self.config.base_url.contains("localhost")
        {
            return Err(anyhow!(
                "未配置 LLM_API_KEY，请在界面设置栏或 .env 中填入 API Key"
            ));
        }

        // 推理模型（gpt-5 / gpt-6 / o1 / o3 / o4）带工具调用时直接走 OpenAI /v1/responses
        if is_reasoning_model(&self.config.model) && !tools.is_empty() {
            return self.send_responses_api(messages, tools).await;
        }

        let init_temp = if is_reasoning_model(&self.config.model) {
            None
        } else {
            Some(0.1)
        };

        let (mut status, mut text) = self
            .send_chat_completions(messages, tools, init_temp)
            .await?;

        // 若 /chat/completions 提示需要 /responses 或 reasoning_effort 不兼容，自动切换到 /responses
        if status == reqwest::StatusCode::BAD_REQUEST {
            if text.contains("/responses") || text.contains("reasoning_effort") {
                tracing::info!("检测到模型要求使用 /v1/responses，自动切换接口重试...");
                return self.send_responses_api(messages, tools).await;
            }
            if text.contains("temperature") && init_temp.is_some() {
                tracing::info!("检测到模型不支持自定义 temperature，移除后重试...");
                let retry = self.send_chat_completions(messages, tools, None).await?;
                status = retry.0;
                text = retry.1;
            }
        }

        if !status.is_success() {
            return Err(anyhow!("模型接口返回错误 HTTP {}: {}", status, text));
        }

        let parsed: ChatCompletionResponse = serde_json::from_str(&text)
            .with_context(|| format!("解析模型响应 JSON 失败: {}", text))?;

        let message = parsed
            .choices
            .into_iter()
            .next()
            .ok_or_else(|| anyhow!("模型响应 choices 为空"))?
            .message;

        Ok(ChatResponse { message })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_reasoning_model_detection() {
        assert!(is_reasoning_model("gpt-6.2-sol"));
        assert!(is_reasoning_model("gpt-5.4"));
        assert!(is_reasoning_model("o3-mini"));
        assert!(!is_reasoning_model("gpt-4o-mini"));
        assert!(!is_reasoning_model("deepseek-chat"));
    }

    #[test]
    fn test_parse_responses_api_function_call() {
        let sample = r#"{
            "id": "resp_123",
            "output": [
                {"type": "reasoning", "summary": []},
                {
                    "type": "function_call",
                    "id": "fc_1",
                    "call_id": "call_abc",
                    "name": "quit_app",
                    "arguments": "{\"app_name\":\"Visual Studio Code\",\"force\":false}"
                }
            ]
        }"#;
        let msg = parse_responses_api_body(sample).unwrap();
        let calls = msg.tool_calls.unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "call_abc");
        assert_eq!(calls[0].function.name, "quit_app");
    }

    #[test]
    fn test_parse_responses_api_text_message() {
        let sample = r#"{
            "id": "resp_456",
            "output": [
                {
                    "type": "message",
                    "role": "assistant",
                    "content": [
                        {"type": "output_text", "text": "已优雅关闭 Visual Studio Code。"}
                    ]
                }
            ]
        }"#;
        let msg = parse_responses_api_body(sample).unwrap();
        assert_eq!(
            msg.content.as_deref(),
            Some("已优雅关闭 Visual Studio Code。")
        );
        assert!(msg.tool_calls.is_none());
    }
}
