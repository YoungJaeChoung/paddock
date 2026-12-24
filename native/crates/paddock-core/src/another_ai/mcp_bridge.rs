//! Paddock 로컬 MCP 브리지 순수 프로토콜 핸들러(JSON-RPC 2.0).
//!
//! 소켓·stdio·프로세스를 모른다. JSON-RPC 요청 문자열을 받아 `initialize` · `tools/list` · `tools/call`
//! (`list_tabs`, `ask_partner_async`, `get_partner_status`)을 해석하고 앱 계층이 실행할 명령(`McpEffect`)과
//! JSON-RPC 응답을 돌려준다.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::fork::sanitize_reason;

/// MCP 프로토콜 버전.
pub const PROTOCOL_VERSION: &str = "2024-11-05";
/// 비동기 파트너 질문 요약/질문 길이 상한(프롬프트 폭주 방어).
pub const MAX_PARTNER_QUERY_CHARS: usize = 8_000;

/// MCP `list_tabs`가 노출하는 열린 AI 탭 요약.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabSummary {
    pub terminal_id: u32,
    pub name: String,
    pub provider: String,
    pub is_resting: bool,
}

/// MCP `get_partner_status`가 반환하는 최근 비동기 감수 상태.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartnerStatus {
    pub origin_terminal: u32,
    pub checks_done: usize,
    pub max_checks: usize,
    pub is_running: bool,
    pub is_paused: bool,
    pub pending_issue: Option<String>,
}

/// MCP 툴 호출로 앱 계층이 비동기로 수행해야 할 부수효과.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum McpEffect {
    /// 아무 작업도 필요 없다(조회 전용 요청).
    None,
    /// 지정한 파트너 탭(또는 자동 감수자)에 원본 무영향 읽기 전용 Fork 질문을 비동기로 큐에 넣는다.
    EnqueueAsyncAsk {
        target_terminal: Option<u32>,
        summary: String,
        question: String,
    },
}

/// MCP 요청 처리 결과.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpReply {
    /// 클라이언트에 보낼 JSON-RPC 응답. 알림(id 없음)이면 None이다.
    pub response: Option<Value>,
    pub effect: McpEffect,
}

#[derive(Deserialize)]
struct RpcRequest {
    #[serde(default)]
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Value,
}

/// JSON-RPC 요청 1건을 처리한다.
pub fn handle_rpc(
    raw_line: &str,
    tabs: &[TabSummary],
    status: Option<&PartnerStatus>,
) -> McpReply {
    let req: RpcRequest = match serde_json::from_str(raw_line) {
        Ok(req) => req,
        Err(_) => {
            return McpReply {
                response: Some(rpc_error(Value::Null, -32700, "Parse error")),
                effect: McpEffect::None,
            };
        }
    };
    let Some(id) = req.id else {
        // JSON-RPC notification (e.g. notifications/initialized)
        return McpReply { response: None, effect: McpEffect::None };
    };

    match req.method.as_str() {
        "initialize" => McpReply {
            response: Some(rpc_ok(
                id,
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "paddock-partner-mcp", "version": "0.1.0" }
                }),
            )),
            effect: McpEffect::None,
        },
        "tools/list" => McpReply {
            response: Some(rpc_ok(
                id,
                json!({
                    "tools": [
                        {
                            "name": "list_tabs",
                            "description": "List other open AI CLI tabs in Paddock available for read-only fork review.",
                            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
                        },
                        {
                            "name": "ask_partner_async",
                            "description": "Send a non-blocking read-only fork check request to a partner AI tab without interrupting either session.",
                            "inputSchema": {
                                "type": "object",
                                "properties": {
                                    "target_terminal": { "type": "integer", "description": "Optional target tab terminal_id. Omit to use paired partner." },
                                    "summary": { "type": "string", "description": "Concise summary of the completed experiment or step." },
                                    "question": { "type": "string", "description": "Specific sanity check or anomaly question." }
                                },
                                "required": ["summary", "question"],
                                "additionalProperties": false
                            }
                        },
                        {
                            "name": "get_partner_status",
                            "description": "Check current async partner review budget, running state, and any pending high-severity issue.",
                            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
                        }
                    ]
                }),
            )),
            effect: McpEffect::None,
        },
        "tools/call" => handle_tool_call(id, &req.params, tabs, status),
        _ => McpReply {
            response: Some(rpc_error(id, -32601, "Method not found")),
            effect: McpEffect::None,
        },
    }
}

fn handle_tool_call(
    id: Value,
    params: &Value,
    tabs: &[TabSummary],
    status: Option<&PartnerStatus>,
) -> McpReply {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let args = params.get("arguments").unwrap_or(&Value::Null);
    match name {
        "list_tabs" => {
            let text = serde_json::to_string(tabs).unwrap_or_else(|_| "[]".to_string());
            McpReply { response: Some(tool_ok(id, text)), effect: McpEffect::None }
        }
        "get_partner_status" => {
            let text = match status {
                Some(s) => serde_json::to_string(s).unwrap_or_else(|_| "{}".to_string()),
                None => r#"{"active":false}"#.to_string(),
            };
            McpReply { response: Some(tool_ok(id, text)), effect: McpEffect::None }
        }
        "ask_partner_async" => {
            let summary = args.get("summary").and_then(Value::as_str).unwrap_or("").trim();
            let question = args.get("question").and_then(Value::as_str).unwrap_or("").trim();
            if summary.is_empty() || question.is_empty() {
                return McpReply {
                    response: Some(rpc_error(id, -32602, "summary and question are required")),
                    effect: McpEffect::None,
                };
            }
            if let Some(s) = status
                && (s.is_paused || s.checks_done >= s.max_checks)
            {
                return McpReply {
                    response: Some(tool_ok(
                        id,
                        r#"{"queued":false,"reason":"partner check budget exhausted or paused"}"#.to_string(),
                    )),
                    effect: McpEffect::None,
                };
            }
            let target_terminal = args.get("target_terminal").and_then(Value::as_u64).and_then(|v| u32::try_from(v).ok());
            if let Some(tid) = target_terminal
                && !tabs.iter().any(|t| t.terminal_id == tid)
            {
                return McpReply {
                    response: Some(rpc_error(id, -32602, "unknown target_terminal")),
                    effect: McpEffect::None,
                };
            }
            let safe_summary = clip_text(summary, MAX_PARTNER_QUERY_CHARS);
            let safe_question = sanitize_reason(question);
            McpReply {
                response: Some(tool_ok(
                    id,
                    r#"{"queued":true,"non_blocking":true,"note":"Continue working; critical issues will be surfaced asynchronously."}"#.to_string(),
                )),
                effect: McpEffect::EnqueueAsyncAsk {
                    target_terminal,
                    summary: safe_summary,
                    question: safe_question,
                },
            }
        }
        _ => McpReply {
            response: Some(rpc_error(id, -32602, "Unknown tool")),
            effect: McpEffect::None,
        },
    }
}

fn clip_text(
    text: &str,
    max_chars: usize,
) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max_chars).collect();
        out.push_str("\n[truncated]");
        out
    }
}

fn rpc_ok(
    id: Value,
    result: Value,
) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn tool_ok(
    id: Value,
    text: String,
) -> Value {
    rpc_ok(id, json!({ "content": [{ "type": "text", "text": text }] }))
}

fn rpc_error(
    id: Value,
    code: i64,
    message: &str,
) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_tabs() -> Vec<TabSummary> {
        vec![TabSummary {
            terminal_id: 9,
            name: "claude-review".to_string(),
            provider: "claude".to_string(),
            is_resting: false,
        }]
    }

    #[test]
    fn test_initialize_and_tools_list() {
        let init = handle_rpc(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#, &[], None);
        assert_eq!(init.effect, McpEffect::None);
        assert_eq!(init.response.unwrap()["result"]["protocolVersion"], PROTOCOL_VERSION);

        let list = handle_rpc(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#, &[], None);
        let tools = list.response.unwrap()["result"]["tools"].as_array().unwrap().len();
        assert_eq!(tools, 3);
    }

    #[test]
    fn test_ask_partner_async_queues_effect_and_respects_budget_and_unknown_tab() {
        let tabs = sample_tabs();
        let active = PartnerStatus {
            origin_terminal: 1,
            checks_done: 1,
            max_checks: 5,
            is_running: false,
            is_paused: false,
            pending_issue: None,
        };
        let req = r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"ask_partner_async","arguments":{"target_terminal":9,"summary":"exp 1 done","question":"any leakage?"}}}"#;
        let reply = handle_rpc(req, &tabs, Some(&active));
        assert_eq!(
            reply.effect,
            McpEffect::EnqueueAsyncAsk {
                target_terminal: Some(9),
                summary: "exp 1 done".to_string(),
                question: "any leakage?".to_string(),
            }
        );

        // 예산 소진 시 거부
        let exhausted = PartnerStatus { checks_done: 5, ..active };
        let blocked = handle_rpc(req, &tabs, Some(&exhausted));
        assert_eq!(blocked.effect, McpEffect::None);

        // 없는 탭 지정 시 에러
        let bad_tab = r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"ask_partner_async","arguments":{"target_terminal":999,"summary":"s","question":"q"}}}"#;
        let err = handle_rpc(bad_tab, &tabs, None);
        assert_eq!(err.effect, McpEffect::None);
        assert!(err.response.unwrap().get("error").is_some());
    }
}
