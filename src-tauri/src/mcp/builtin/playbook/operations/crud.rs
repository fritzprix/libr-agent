use crate::mcp::builtin::error_guidance::{
    invalid_input_error, missing_param_error, not_found_error, operation_failed_error, ToolGroup,
};
use crate::mcp::types::{MCPContent, MCPResult};
use crate::repositories::PlaybookRepository;
use serde_json::{json, Value};

use super::super::types::{
    serialize_default_target_session_column, serialize_workflow_steps, Playbook, PlaybookStep,
    TargetSessionConfig,
};

use super::pin_session::canonicalize_default_target_session;
use super::{format_playbook_detailed, format_playbook_summary};

pub async fn create_playbook(
    assistant_id: &str,
    args: Value,
    caller_session_id: Option<&str>,
) -> Result<MCPResult, String> {
    let goal = match args.get("goal").and_then(|v| v.as_str()) {
        Some(g) if !g.trim().is_empty() => g,
        Some(_) => {
            return Ok(invalid_input_error(
                "Goal cannot be empty",
                ToolGroup::Playbook,
            ))
        }
        None => return Ok(missing_param_error("goal", ToolGroup::Playbook)),
    };

    let _initial_command = args.get("initialCommand").and_then(|v| v.as_str());

    let workflow = match args.get("workflow") {
        Some(w) if w.as_array().is_some_and(|arr| !arr.is_empty()) => w,
        Some(w) if w.is_array() => {
            return Ok(invalid_input_error(
                "Workflow cannot be empty array",
                ToolGroup::Playbook,
            ))
        }
        Some(_) => {
            return Ok(invalid_input_error(
                "Workflow must be an array of steps",
                ToolGroup::Playbook,
            ))
        }
        None => return Ok(missing_param_error("workflow", ToolGroup::Playbook)),
    };

    let _success_criteria = args.get("successCriteria");

    let default_target_session = match Playbook::parse_default_target_session_arg(&args) {
        Ok(cfg) => cfg,
        Err(e) => {
            return Ok(invalid_input_error(&e, ToolGroup::Playbook));
        }
    };
    let default_target_session = match default_target_session {
        Some(cfg) => match canonicalize_default_target_session(cfg, caller_session_id).await {
            Ok(cfg) => Some(cfg),
            Err(err) => return Ok(err),
        },
        None => None,
    };

    let repo = crate::get_playbook_repository();

    let steps: Vec<PlaybookStep> = match serde_json::from_value(workflow.clone()) {
        Ok(steps) => steps,
        Err(e) => {
            return Ok(invalid_input_error(
                &format!("Invalid workflow format: {}", e),
                ToolGroup::Playbook,
            ))
        }
    };

    let workflow_json = match serialize_workflow_steps(&steps) {
        Ok(json) => json,
        Err(e) => {
            return Ok(invalid_input_error(
                &format!("Invalid workflow format: {}", e),
                ToolGroup::Playbook,
            ))
        }
    };
    let pin_json = match serialize_default_target_session_column(default_target_session.as_ref()) {
        Ok(json) => json,
        Err(e) => {
            return Ok(invalid_input_error(
                &format!("Invalid defaultTargetSession format: {}", e),
                ToolGroup::Playbook,
            ))
        }
    };

    match repo
        .find_duplicate_playbook(assistant_id, goal, &workflow_json, pin_json.as_deref())
        .await
    {
        Ok(Some(existing)) => {
            let playbook = Playbook::from_model(&existing);
            let formatted = format_playbook_summary(&playbook);
            let text_response = format!(
                "An identical playbook already exists; returning the existing playbook instead of creating a duplicate.\nID: {}\nGoal: {}\nSteps: {}\n\n{}\n\nUse 'playbook__selectPlaybook' with ID {} to execute it, or 'playbook__updatePlaybook' to modify it.",
                playbook.id, playbook.goal, playbook.workflow.len(), formatted, playbook.id
            );

            return Ok(MCPResult {
                content: Some(vec![MCPContent::Text {
                    text: text_response,
                }]),
                structured_content: Some(json!({
                    "success": true,
                    "deduplicated": true,
                    "playbook": playbook
                })),
                is_error: Some(false),
            });
        }
        Ok(None) => {}
        Err(e) => {
            return Ok(operation_failed_error(
                "createPlaybook",
                &format!("Failed to check for duplicate playbook: {}", e),
                vec!["Verify database is accessible".to_string()],
                ToolGroup::Playbook,
            ));
        }
    }

    let id = uuid::Uuid::new_v4().to_string();

    let inserted = match repo
        .create_playbook(
            id.clone(),
            assistant_id.to_string(),
            goal.to_string(),
            workflow_json,
            pin_json,
        )
        .await
    {
        Ok(model) => model,
        Err(e) => {
            return Ok(operation_failed_error(
                "createPlaybook",
                &format!("Failed to save playbook to database: {}", e),
                vec![
                    "Verify database is accessible".to_string(),
                    "Check that workflow and success criteria are valid JSON".to_string(),
                ],
                ToolGroup::Playbook,
            ))
        }
    };

    let playbook = Playbook::from_model(&inserted);
    let formatted = format_playbook_summary(&playbook);

    let text_response = format!(
        "Successfully created new playbook.\nID: {}\nGoal: {}\nSteps: {}\n\n{}\n\nThe playbook is now available. Use 'playbook__listPlaybooks' to see all playbooks, or 'playbook__selectPlaybook' with ID {} to execute it.",
        id, playbook.goal, playbook.workflow.len(), formatted, id
    );

    Ok(MCPResult {
        content: Some(vec![MCPContent::Text {
            text: text_response,
        }]),
        structured_content: Some(json!({
            "success": true,
            "playbook": playbook
        })),
        is_error: Some(false),
    })
}

fn require_playbook_id(args: &Value) -> Result<&str, MCPResult> {
    match args.get("id").and_then(|v| v.as_str()) {
        Some(id) if !id.trim().is_empty() => Ok(id),
        Some(_) => Err(invalid_input_error(
            "Playbook ID cannot be empty",
            ToolGroup::Playbook,
        )),
        None => Err(missing_param_error("id", ToolGroup::Playbook)),
    }
}

pub async fn get_playbook(assistant_id: &str, args: Value) -> Result<MCPResult, String> {
    let repo = crate::get_playbook_repository();

    let id = match require_playbook_id(&args) {
        Ok(id) => id,
        Err(result) => return Ok(result),
    };

    let model = match repo.get_playbook(id, assistant_id).await {
        Ok(model) => model,
        Err(e) => {
            return Ok(operation_failed_error(
                "getPlaybook",
                &format!("Database query failed: {}", e),
                vec!["Verify database is accessible".to_string()],
                ToolGroup::Playbook,
            ))
        }
    };

    match model {
        Some(model) => {
            let playbook = Playbook::from_model(&model);
            let formatted = format_playbook_detailed(&playbook);

            let text_response = format!(
                "[get_playbook] Retrieved playbook details for ID: {}\n\n{}\n\nNote: Use 'playbook__selectPlaybook' to execute this playbook, or 'playbook__updatePlaybook' to modify it.",
                id, formatted
            );

            Ok(MCPResult {
                content: Some(vec![MCPContent::Text {
                    text: text_response,
                }]),
                structured_content: Some(json!({ "playbook": playbook })),
                is_error: Some(false),
            })
        }
        None => Ok(not_found_error("playbook", id, ToolGroup::Playbook)),
    }
}

pub async fn select_playbook(assistant_id: &str, args: Value) -> Result<MCPResult, String> {
    let repo = crate::get_playbook_repository();

    let id = match require_playbook_id(&args) {
        Ok(id) => id,
        Err(result) => return Ok(result),
    };

    let model = match repo.get_playbook(id, assistant_id).await {
        Ok(model) => model,
        Err(e) => {
            return Ok(operation_failed_error(
                "selectPlaybook",
                &format!("Database query failed: {}", e),
                vec!["Verify database is accessible".to_string()],
                ToolGroup::Playbook,
            ))
        }
    };

    match model {
        Some(model) => {
            let playbook = Playbook::from_model(&model);
            let details = format_playbook_detailed(&playbook);
            let prompt = format!(
                "[select_playbook] Playbook \"{}\" (ID: {}) has been selected for execution.\n\nPlaybook Details:\n---\n{}\n---\n\nInstructions:\n1. Review the workflow steps and success criteria above\n2. Establish todos based on the workflow steps\n3. Begin executing the tasks according to the defined steps\n4. Track progress and verify against success criteria\n\nYou may now proceed with execution.",
                playbook.goal, playbook.id, details
            );

            Ok(MCPResult {
                content: Some(vec![MCPContent::Text { text: prompt }]),
                structured_content: Some(json!({ "playbook": playbook })),
                is_error: Some(false),
            })
        }
        None => Ok(not_found_error("playbook", id, ToolGroup::Playbook)),
    }
}

pub async fn delete_playbook(assistant_id: &str, args: Value) -> Result<MCPResult, String> {
    let repo = crate::get_playbook_repository();

    let id = match require_playbook_id(&args) {
        Ok(id) => id,
        Err(result) => return Ok(result),
    };

    let delete_result = repo.delete_playbook(id, assistant_id).await;

    match delete_result {
        Ok(_) => Ok(MCPResult {
            content: Some(vec![MCPContent::Text {
                text: format!("Playbook '{}' deleted", id),
            }]),
            structured_content: Some(json!({ "success": true, "id": id })),
            is_error: Some(false),
        }),
        Err(e) => Ok(operation_failed_error(
            "deletePlaybook",
            &e.to_string(),
            vec![
                "Verify database is accessible".to_string(),
                "Check Playbook ID validity".to_string(),
            ],
            ToolGroup::Playbook,
        )),
    }
}

pub async fn update_playbook(
    assistant_id: &str,
    args: Value,
    caller_session_id: Option<&str>,
) -> Result<MCPResult, String> {
    let repo = crate::get_playbook_repository();

    let id = match require_playbook_id(&args) {
        Ok(id) => id,
        Err(result) => return Ok(result),
    };

    let playbook_obj = match args.get("playbook") {
        Some(obj) if obj.is_object() => obj,
        Some(_) => {
            return Ok(invalid_input_error(
                "Playbook parameter must be an object",
                ToolGroup::Playbook,
            ))
        }
        None => return Ok(missing_param_error("playbook", ToolGroup::Playbook)),
    };

    // Fetch existing to merge
    let existing_model = match repo.get_playbook(id, assistant_id).await {
        Ok(Some(model)) => model,
        Ok(None) => return Ok(not_found_error("playbook", id, ToolGroup::Playbook)),
        Err(e) => {
            return Ok(operation_failed_error(
                "updatePlaybook",
                &format!("Database query failed: {}", e),
                vec!["Verify database is accessible".to_string()],
                ToolGroup::Playbook,
            ))
        }
    };

    let mut existing = Playbook::from_model(&existing_model);

    // Update fields if present
    if let Some(g) = playbook_obj.get("goal").and_then(|v| v.as_str()) {
        if g.trim().is_empty() {
            return Ok(invalid_input_error(
                "Goal cannot be empty",
                ToolGroup::Playbook,
            ));
        }
        existing.goal = g.to_string();
    }
    if let Some(c) = playbook_obj.get("initialCommand").and_then(|v| v.as_str()) {
        existing.initial_command = Some(c.to_string());
    }
    if let Some(w) = playbook_obj.get("workflow") {
        existing.workflow = match serde_json::from_value(w.clone()) {
            Ok(wf) => wf,
            Err(e) => {
                return Ok(invalid_input_error(
                    &format!("Invalid workflow format: {}", e),
                    ToolGroup::Playbook,
                ))
            }
        };
    }
    if let Some(s) = playbook_obj.get("successCriteria") {
        existing.success_criteria = match serde_json::from_value(s.clone()) {
            Ok(sc) => sc,
            Err(e) => {
                return Ok(invalid_input_error(
                    &format!("Invalid success criteria format: {}", e),
                    ToolGroup::Playbook,
                ))
            }
        };
    }
    if playbook_obj
        .as_object()
        .is_some_and(|obj| obj.contains_key("defaultTargetSession"))
    {
        match playbook_obj.get("defaultTargetSession") {
            Some(v) if v.is_null() => {
                existing.default_target_session = None;
            }
            Some(v) => match serde_json::from_value::<TargetSessionConfig>(v.clone()) {
                Ok(cfg) => {
                    match canonicalize_default_target_session(cfg, caller_session_id).await {
                        Ok(cfg) => {
                            existing.default_target_session = Some(cfg);
                        }
                        Err(err) => return Ok(err),
                    }
                }
                Err(e) => {
                    return Ok(invalid_input_error(
                        &format!("Invalid defaultTargetSession configuration: {}", e),
                        ToolGroup::Playbook,
                    ))
                }
            },
            None => {}
        }
    }

    let workflow_json = match serialize_workflow_steps(&existing.workflow) {
        Ok(json) => json,
        Err(e) => {
            return Ok(operation_failed_error(
                "updatePlaybook",
                &format!("Failed to serialize workflow: {}", e),
                vec!["Verify workflow structure is valid".to_string()],
                ToolGroup::Playbook,
            ))
        }
    };
    let pin_json =
        match serialize_default_target_session_column(existing.default_target_session.as_ref()) {
            Ok(json) => json,
            Err(e) => {
                return Ok(operation_failed_error(
                    "updatePlaybook",
                    &format!("Failed to serialize defaultTargetSession: {}", e),
                    vec!["Verify defaultTargetSession structure is valid".to_string()],
                    ToolGroup::Playbook,
                ))
            }
        };

    // Execute update via repository
    let updated_model = match repo
        .update_playbook(
            id,
            assistant_id,
            Some(existing.goal.clone()),
            Some(workflow_json),
            Some(pin_json),
            None,
        )
        .await
    {
        Ok(model) => model,
        Err(e) => {
            return Ok(operation_failed_error(
                "updatePlaybook",
                &format!("Database update failed: {}", e),
                vec!["Verify database is accessible".to_string()],
                ToolGroup::Playbook,
            ))
        }
    };

    let existing = Playbook::from_model(&updated_model);
    let formatted = format_playbook_summary(&existing);
    let text_response = format!(
        "Successfully updated playbook ID: {}\n\nUpdated Details:\n{}\n\nThe playbook has been modified. Changes are immediately available.",
        id, formatted
    );

    Ok(MCPResult {
        content: Some(vec![MCPContent::Text {
            text: text_response,
        }]),
        structured_content: Some(json!({
            "success": true,
            "playbook": existing
        })),
        is_error: Some(false),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::playbook::Entity as PlaybookEntity;
    use crate::mcp::builtin::utils::result_text;
    use crate::repositories::SqlitePlaybookRepository;
    use sea_orm::ConnectionTrait;

    fn sample_args(goal: &str) -> Value {
        json!({
            "goal": goal,
            "workflow": [{
                "stepId": "s1",
                "description": "Deploy",
                "action": { "toolName": "shell__exec", "purpose": "run deploy" },
                "outputVariable": "deployResult"
            }]
        })
    }

    async fn with_playbook_repo<F, Fut>(f: F)
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = ()>,
    {
        let _guard = crate::state::lock_test_global_state().await;
        crate::state::reset_state();

        let db = sea_orm::Database::connect("sqlite::memory:")
            .await
            .expect("connect in-memory db");
        let schema = sea_orm::Schema::new(db.get_database_backend());
        let stmt = schema.create_table_from_entity(PlaybookEntity);
        db.execute(db.get_database_backend().build(&stmt))
            .await
            .expect("create playbooks table");
        crate::state::set_playbook_repository(SqlitePlaybookRepository::new(db));

        f().await;
        crate::state::reset_state();
    }

    #[tokio::test]
    async fn create_playbook_returns_deduplicated_existing_id() {
        with_playbook_repo(|| async {
            let args = sample_args("Deploy app");
            let first = create_playbook("asst-1", args.clone(), None)
                .await
                .expect("first create");
            assert_eq!(first.is_error, Some(false));
            let first_id = first
                .structured_content
                .as_ref()
                .and_then(|v| v.get("playbook"))
                .and_then(|p| p.get("id"))
                .and_then(|id| id.as_str())
                .expect("first playbook id")
                .to_string();

            let second = create_playbook("asst-1", args, None)
                .await
                .expect("duplicate create");
            assert_eq!(second.is_error, Some(false));
            assert!(result_text(&second).contains("already exists"));
            let structured = second
                .structured_content
                .as_ref()
                .expect("structured content");
            assert_eq!(structured.get("deduplicated"), Some(&json!(true)));
            assert_eq!(
                structured
                    .get("playbook")
                    .and_then(|p| p.get("id"))
                    .and_then(|id| id.as_str()),
                Some(first_id.as_str())
            );

            let count = crate::get_playbook_repository()
                .count_playbooks("asst-1")
                .await
                .expect("count");
            assert_eq!(count, 1);
        })
        .await;
    }

    #[tokio::test]
    async fn create_playbook_inserts_when_goal_differs() {
        with_playbook_repo(|| async {
            let first = create_playbook("asst-1", sample_args("Deploy app"), None)
                .await
                .expect("first create");
            assert_eq!(first.is_error, Some(false));

            let second = create_playbook("asst-1", sample_args("Rollback app"), None)
                .await
                .expect("distinct create");
            assert_eq!(second.is_error, Some(false));
            assert_ne!(
                second
                    .structured_content
                    .as_ref()
                    .and_then(|v| v.get("deduplicated")),
                Some(&json!(true))
            );

            let count = crate::get_playbook_repository()
                .count_playbooks("asst-1")
                .await
                .expect("count");
            assert_eq!(count, 2);
        })
        .await;
    }
}
