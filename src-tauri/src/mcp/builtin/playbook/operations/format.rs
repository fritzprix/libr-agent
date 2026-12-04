use handlebars::Handlebars;
use serde_json::{json, Value};

use super::super::templates::PLAYBOOK_LIST_TEMPLATE;
use super::super::types::{Playbook, TargetSessionMode};

pub fn format_playbook_summary(p: &Playbook) -> String {
    let created = chrono::DateTime::from_timestamp_millis(p.created_at)
        .map(|dt| dt.to_string())
        .unwrap_or_else(|| "unknown".to_string());
    let pin = match &p.default_target_session {
        Some(target) if target.mode == TargetSessionMode::Pin => {
            let storage = target.pinned_session_id().unwrap_or("(missing)");
            format!(" pin:{storage}")
        }
        Some(_) => " pin:self".to_string(),
        None => String::new(),
    };
    format!(
        "id:{} goal:\"{}\" initial:\"{}\" steps:{} createdAt:{}{}",
        p.id,
        p.goal,
        p.initial_command.as_deref().unwrap_or(""),
        p.workflow.len(),
        created,
        pin
    )
}

pub fn render_ui(
    playbooks: &[Playbook],
    page: i64,
    total_pages: i64,
    total_items: i64,
    page_size: i64,
) -> Result<String, String> {
    let mut handlebars = Handlebars::new();
    handlebars.register_escape_fn(handlebars::html_escape);

    let view_models: Vec<Value> = playbooks
        .iter()
        .map(|p| {
            json!({
                "id": p.id,
                "goal": p.goal,
                "step_count": p.workflow.len(),
                "created_at_fmt": chrono::DateTime::from_timestamp_millis(p.created_at)
                    .map(|dt| dt.format("%Y-%m-%d %H:%M").to_string())
                    .unwrap_or_default(),
                "is_bookmarked": p.is_bookmarked,
            })
        })
        .collect();

    let data = json!({
        "playbooks": view_models,
        "hasPlaybooks": !playbooks.is_empty(),
        "page": page,
        "totalPages": total_pages,
        "totalItems": total_items,
        "pageSize": page_size,
        "prevDisabled": if page <= 1 { "disabled" } else { "" },
        "nextDisabled": if page >= total_pages { "disabled" } else { "" }
    });

    handlebars
        .render_template(PLAYBOOK_LIST_TEMPLATE, &data)
        .map_err(|e| format!("Failed to render UI: {}", e))
}

pub fn format_playbook_detailed(p: &Playbook) -> String {
    let mut lines = Vec::new();
    lines.push(format!("ID: {}", p.id));
    lines.push(format!("Goal: {}", p.goal));
    if let Some(cmd) = &p.initial_command {
        lines.push(format!("Initial Command: {}", cmd));
    }
    lines.push(format!("Steps: {}", p.workflow.len()));

    if let Some(target) = &p.default_target_session {
        match target.mode {
            TargetSessionMode::Pin => {
                let session_id = target.pinned_session_id().unwrap_or("(missing)");
                lines.push(format!("Start Launch Target: pin → session {}", session_id));
            }
            TargetSessionMode::Self_ => {
                lines.push("Start Launch Target: self (new session on Start)".to_string());
            }
        }
    }

    if !p.workflow.is_empty() {
        lines.push("\n--- Workflow ---".to_string());
        for (i, step) in p.workflow.iter().enumerate() {
            lines.push(format!(
                "{}. Step ID: {}",
                i + 1,
                step.step_id.as_deref().unwrap_or("N/A")
            ));
            lines.push(format!("   Description: {}", step.description));
            lines.push(format!(
                "   Tool: {} (Purpose: {})",
                step.action.tool_name, step.action.purpose
            ));
            if let Some(req) = &step.required_data {
                lines.push(format!("   Required Data: {}", req.join(", ")));
            }
            lines.push(format!("   Output Variable: {}", step.output_variable));
        }
    }

    if let Some(sc) = &p.success_criteria {
        lines.push("\n--- Success Criteria ---".to_string());
        lines.push(format!("Description: {}", sc.description));
        if let Some(arts) = &sc.required_artifacts {
            lines.push(format!("Required Artifacts: {}", arts.join(", ")));
        }
    }

    lines.join("\n")
}
