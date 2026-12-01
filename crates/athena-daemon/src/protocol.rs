use athena_core::{ApprovalDecision, PermissionMode, Project, Thread};
use athena_store::{StoredAutomation, StoredEnvironment};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Runtime capabilities advertised by the headless Athena ADE daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonCapabilities {
    pub version: String,
    pub mcp_enabled: bool,
    pub checkpoints_enabled: bool,
    pub acp_enabled: bool,
    pub host_name: String,
}

/// Response returned by `GET /api/health`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthResponse {
    pub status: String,
    pub capabilities: DaemonCapabilities,
}

/// Full point-in-time snapshot of daemon-managed state returned by `GET /api/snapshot`
/// and `DaemonRequest::GetSnapshot`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DaemonSnapshot {
    pub capabilities: DaemonCapabilities,
    pub projects: Vec<Project>,
    pub threads: Vec<Thread>,
    pub environments: Vec<StoredEnvironment>,
    pub automations: Vec<StoredAutomation>,
    pub recovery_report_summary: String,
}

/// Typed RPC requests accepted by `POST /api/rpc` and over `/ws`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DaemonRequest {
    GetSnapshot,
    ListThreads {
        #[serde(default)]
        project_id: Option<String>,
    },
    GetThreadItems {
        thread_id: String,
    },
    CreateThread {
        project_id: String,
        title: String,
        #[serde(default)]
        create_worktree: bool,
        #[serde(default)]
        base_branch: Option<String>,
        #[serde(default)]
        permission_mode: Option<PermissionMode>,
    },
    SendTurn {
        thread_id: String,
        prompt: String,
        #[serde(default)]
        permission_mode: Option<PermissionMode>,
        #[serde(default)]
        use_live_cli: bool,
    },
    SteerTurn {
        thread_id: String,
        prompt: String,
    },
    CancelTurn {
        thread_id: String,
    },
    ResolveApproval {
        request_id: String,
        decision: ApprovalDecision,
    },
    ListCheckpoints {
        thread_id: String,
    },
    RollbackCheckpoint {
        thread_id: String,
        git_ref: String,
    },
}

/// Envelope returned by `POST /api/rpc` (and in reply to WebSocket `DaemonRequest` frames).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DaemonRpcResponse {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl DaemonRpcResponse {
    pub fn ok(data: Value) -> Self {
        Self {
            ok: true,
            data: Some(data),
            error: None,
        }
    }

    pub fn err(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            data: None,
            error: Some(message.into()),
        }
    }
}

/// Real-time events broadcast over `/ws` to all connected subscribers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DaemonEvent {
    TurnStarted {
        thread_id: String,
        model: String,
    },
    TextDelta {
        thread_id: String,
        delta: String,
    },
    ToolCall {
        thread_id: String,
        name: String,
        summary: String,
    },
    ApprovalRequested {
        thread_id: String,
        request_id: String,
        tool_name: String,
        summary: String,
        options: Vec<String>,
    },
    CheckpointCaptured {
        thread_id: String,
        git_ref: String,
        files_changed: Vec<String>,
    },
    TurnCompleted {
        thread_id: String,
        full_text: String,
    },
    TurnError {
        thread_id: String,
        error: String,
    },
    UsageLimit {
        thread_id: String,
        reset_at: Option<String>,
        message: String,
    },
    SubagentUpdated {
        subagent_id: String,
        status: String,
    },
    AutomationFired {
        automation_id: String,
        name: String,
        status: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_and_event_serde_roundtrip() {
        let req = DaemonRequest::CreateThread {
            project_id: "proj-1".into(),
            title: "Build daemon".into(),
            create_worktree: true,
            base_branch: Some("main".into()),
            permission_mode: Some(PermissionMode::AutoAcceptEdits),
        };
        let encoded = serde_json::to_string(&req).unwrap();
        assert!(encoded.contains("\"type\":\"create_thread\""));
        let decoded: DaemonRequest = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, req);

        let ev = DaemonEvent::CheckpointCaptured {
            thread_id: "t-1".into(),
            git_ref: "refs/athena/checkpoints/t-1/post-1".into(),
            files_changed: vec!["src/lib.rs".into()],
        };
        let ev_json = serde_json::to_string(&ev).unwrap();
        assert!(ev_json.contains("\"type\":\"checkpoint_captured\""));
        let ev_dec: DaemonEvent = serde_json::from_str(&ev_json).unwrap();
        assert_eq!(ev_dec, ev);

        let limit_ev = DaemonEvent::UsageLimit {
            thread_id: "t-1".into(),
            reset_at: Some("2026-12-01T23:00:00Z".into()),
            message: "Rate limit exceeded".into(),
        };
        let limit_json = serde_json::to_string(&limit_ev).unwrap();
        assert!(limit_json.contains("\"type\":\"usage_limit\""));
        let limit_dec: DaemonEvent = serde_json::from_str(&limit_json).unwrap();
        assert_eq!(limit_dec, limit_ev);

        let sub_ev = DaemonEvent::SubagentUpdated {
            subagent_id: "sub-42".into(),
            status: "Completed".into(),
        };
        let sub_json = serde_json::to_string(&sub_ev).unwrap();
        assert!(sub_json.contains("\"type\":\"subagent_updated\""));
        let sub_dec: DaemonEvent = serde_json::from_str(&sub_json).unwrap();
        assert_eq!(sub_dec, sub_ev);
    }
}
