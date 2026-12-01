use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkflowStepKind {
    ShellCommand { command: String },
    AgentTurn { prompt: String, model: Option<String> },
    ApprovalGate { title: String, choices: Vec<String> },
    SyncEnvironments,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowStep {
    pub id: String,
    pub name: String,
    pub kind: WorkflowStepKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowDefinition {
    pub id: String,
    pub name: String,
    pub version: u32,
    pub steps: Vec<WorkflowStep>,
    pub concurrency_limit: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkflowRunStatus {
    Pending,
    Running,
    WaitingForApproval {
        step_id: String,
        title: String,
        choices: Vec<String>,
    },
    Completed,
    Failed { error: String },
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowStepCheckpoint {
    pub step_id: String,
    pub output: String,
    pub completed_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowRun {
    pub id: String,
    pub workflow_id: String,
    pub version: u32,
    pub status: WorkflowRunStatus,
    pub completed_steps: Vec<WorkflowStepCheckpoint>,
    pub current_step_index: usize,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl WorkflowRun {
    pub fn is_step_completed(&self, step_id: &str) -> bool {
        self.completed_steps.iter().any(|cp| cp.step_id == step_id)
    }

    pub fn checkpoint_for(&self, step_id: &str) -> Option<&WorkflowStepCheckpoint> {
        self.completed_steps.iter().find(|cp| cp.step_id == step_id)
    }
}

/// Durable, checkpointed multi-stage workflow engine.
pub struct WorkflowEngine;

impl WorkflowEngine {
    pub fn start_run(def: &WorkflowDefinition) -> WorkflowRun {
        let now = Utc::now();
        WorkflowRun {
            id: format!("wfrun-{}", Uuid::new_v4()),
            workflow_id: def.id.clone(),
            version: def.version,
            status: WorkflowRunStatus::Pending,
            completed_steps: Vec::new(),
            current_step_index: 0,
            created_at: now,
            updated_at: now,
        }
    }

    pub fn advance_step<'a>(
        def: &WorkflowDefinition,
        run: &'a mut WorkflowRun,
        mut executor: impl FnMut(&WorkflowStep) -> Result<String, String>,
    ) -> &'a WorkflowRunStatus {
        match run.status {
            WorkflowRunStatus::Pending | WorkflowRunStatus::Running => {}
            WorkflowRunStatus::WaitingForApproval { .. }
            | WorkflowRunStatus::Completed
            | WorkflowRunStatus::Failed { .. }
            | WorkflowRunStatus::Cancelled => {
                return &run.status;
            }
        }

        run.status = WorkflowRunStatus::Running;
        run.updated_at = Utc::now();

        for (idx, step) in def.steps.iter().enumerate() {
            if run.is_step_completed(&step.id) {
                run.current_step_index = idx + 1;
                continue;
            }

            run.current_step_index = idx;

            if let WorkflowStepKind::ApprovalGate { title, choices } = &step.kind {
                run.status = WorkflowRunStatus::WaitingForApproval {
                    step_id: step.id.clone(),
                    title: title.clone(),
                    choices: choices.clone(),
                };
                run.updated_at = Utc::now();
                return &run.status;
            }

            match executor(step) {
                Ok(output) => {
                    let now = Utc::now();
                    run.completed_steps.push(WorkflowStepCheckpoint {
                        step_id: step.id.clone(),
                        output,
                        completed_at: now,
                    });
                    run.current_step_index = idx + 1;
                    run.updated_at = now;
                }
                Err(error) => {
                    run.status = WorkflowRunStatus::Failed { error };
                    run.updated_at = Utc::now();
                    return &run.status;
                }
            }
        }

        run.current_step_index = def.steps.len();
        run.status = WorkflowRunStatus::Completed;
        run.updated_at = Utc::now();
        &run.status
    }

    pub fn submit_approval(
        run: &mut WorkflowRun,
        choice: impl Into<String>,
    ) -> Result<(), String> {
        let choice = choice.into();
        let (step_id, choices) = match &run.status {
            WorkflowRunStatus::WaitingForApproval {
                step_id, choices, ..
            } => (step_id.clone(), choices.clone()),
            other => {
                return Err(format!(
                    "workflow run is not waiting for approval (status: {other:?})"
                ));
            }
        };

        if !choices.is_empty() && !choices.iter().any(|c| c == &choice) {
            return Err(format!(
                "invalid approval choice '{choice}'; expected one of: {}",
                choices.join(", ")
            ));
        }

        let now = Utc::now();
        run.completed_steps.push(WorkflowStepCheckpoint {
            step_id,
            output: choice,
            completed_at: now,
        });
        run.current_step_index += 1;
        run.status = WorkflowRunStatus::Running;
        run.updated_at = now;
        Ok(())
    }

    pub fn cancel_run(run: &mut WorkflowRun) {
        if !matches!(run.status, WorkflowRunStatus::Completed) {
            run.status = WorkflowRunStatus::Cancelled;
            run.updated_at = Utc::now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_workflow() -> WorkflowDefinition {
        WorkflowDefinition {
            id: "wf-deploy".into(),
            name: "Build, Approve & Deploy".into(),
            version: 2,
            concurrency_limit: 1,
            steps: vec![
                WorkflowStep {
                    id: "step-build".into(),
                    name: "Run tests".into(),
                    kind: WorkflowStepKind::ShellCommand {
                        command: "cargo test".into(),
                    },
                },
                WorkflowStep {
                    id: "step-approve".into(),
                    name: "Deploy sign-off".into(),
                    kind: WorkflowStepKind::ApprovalGate {
                        title: "Approve production release?".into(),
                        choices: vec!["Approve".into(), "Reject".into()],
                    },
                },
                WorkflowStep {
                    id: "step-agent".into(),
                    name: "Summarize release notes".into(),
                    kind: WorkflowStepKind::AgentTurn {
                        prompt: "Generate concise release summary".into(),
                        model: Some("claude-sonnet".into()),
                    },
                },
                WorkflowStep {
                    id: "step-sync".into(),
                    name: "Sync remote nodes".into(),
                    kind: WorkflowStepKind::SyncEnvironments,
                },
            ],
        }
    }

    #[test]
    fn durable_workflow_pauses_at_approval_and_skips_checkpointed_steps_on_resume() {
        let def = sample_workflow();
        let mut run = WorkflowEngine::start_run(&def);
        assert_eq!(run.status, WorkflowRunStatus::Pending);
        assert_eq!(run.workflow_id, "wf-deploy");
        assert_eq!(run.version, 2);

        let mut executed_before_pause = Vec::new();
        let status = WorkflowEngine::advance_step(&def, &mut run, |step| {
            executed_before_pause.push(step.id.clone());
            Ok(format!("ok:{}", step.id))
        });

        assert_eq!(executed_before_pause, vec!["step-build"]);
        assert_eq!(
            *status,
            WorkflowRunStatus::WaitingForApproval {
                step_id: "step-approve".into(),
                title: "Approve production release?".into(),
                choices: vec!["Approve".into(), "Reject".into()],
            }
        );
        assert_eq!(run.completed_steps.len(), 1);
        assert_eq!(run.completed_steps[0].step_id, "step-build");
        assert_eq!(run.completed_steps[0].output, "ok:step-build");

        // Calling advance_step while waiting for approval is a no-op.
        let mut called_while_waiting = false;
        let status = WorkflowEngine::advance_step(&def, &mut run, |_| {
            called_while_waiting = true;
            Ok(String::new())
        });
        assert!(!called_while_waiting);
        assert!(matches!(
            status,
            WorkflowRunStatus::WaitingForApproval { .. }
        ));

        // Simulate crash/restart persistence round-trip and stale current_step_index.
        let persisted = serde_json::to_string(&run).unwrap();
        let mut resumed: WorkflowRun = serde_json::from_str(&persisted).unwrap();
        resumed.current_step_index = 0;

        // Invalid choice is rejected without modifying status.
        assert!(WorkflowEngine::submit_approval(&mut resumed, "Maybe").is_err());
        assert!(matches!(
            resumed.status,
            WorkflowRunStatus::WaitingForApproval { .. }
        ));

        // Valid approval checkpoints human decision and transitions to Running.
        WorkflowEngine::submit_approval(&mut resumed, "Approve").unwrap();
        assert_eq!(resumed.status, WorkflowRunStatus::Running);
        assert_eq!(
            resumed
                .checkpoint_for("step-approve")
                .map(|c| c.output.as_str()),
            Some("Approve")
        );

        // Resuming MUST skip step-build and step-approve, executing only remaining steps.
        let mut executed_after_resume = Vec::new();
        let final_status = WorkflowEngine::advance_step(&def, &mut resumed, |step| {
            executed_after_resume.push(step.id.clone());
            Ok(format!("done:{}", step.id))
        });

        assert_eq!(*final_status, WorkflowRunStatus::Completed);
        assert_eq!(executed_after_resume, vec!["step-agent", "step-sync"]);
        assert_eq!(resumed.completed_steps.len(), 4);
        assert_eq!(resumed.current_step_index, 4);
    }

    #[test]
    fn workflow_failure_preserves_prior_checkpoints() {
        let def = sample_workflow();
        let mut run = WorkflowEngine::start_run(&def);

        let status = WorkflowEngine::advance_step(&def, &mut run, |step| {
            if step.id == "step-build" {
                Err("exit code 101".into())
            } else {
                Ok("ok".into())
            }
        });

        assert_eq!(
            *status,
            WorkflowRunStatus::Failed {
                error: "exit code 101".into()
            }
        );
        assert!(run.completed_steps.is_empty());
        assert!(WorkflowEngine::submit_approval(&mut run, "Approve").is_err());
    }

    #[test]
    fn cancel_run_prevents_further_execution() {
        let def = sample_workflow();
        let mut run = WorkflowEngine::start_run(&def);

        WorkflowEngine::advance_step(&def, &mut run, |step| Ok(format!("ran:{}", step.id)));
        assert!(matches!(
            run.status,
            WorkflowRunStatus::WaitingForApproval { .. }
        ));

        WorkflowEngine::cancel_run(&mut run);
        assert_eq!(run.status, WorkflowRunStatus::Cancelled);

        let mut called = false;
        let status = WorkflowEngine::advance_step(&def, &mut run, |_| {
            called = true;
            Ok(String::new())
        });
        assert!(!called);
        assert_eq!(*status, WorkflowRunStatus::Cancelled);
    }
}
