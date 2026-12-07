use crate::entity::playbook;
use crate::mcp::builtin::error_guidance::ToolGroup;
use crate::mcp::builtin::utils::read_bool_arg;
use crate::mcp::types::{MCPContent, MCPResult};
use crate::repositories::{PaginationParams, PlaybookRepository};
use serde_json::{json, Value};
use std::cmp::Ordering;

use super::super::types::Playbook;
use super::{format_playbook_summary, render_ui};

fn sort_playbook_models(
    models: &mut [playbook::Model],
    sort_by: &str,
    sort_order: &str,
    bookmark_first: bool,
) {
    models.sort_by(|a, b| {
        if bookmark_first && a.is_bookmarked != b.is_bookmarked {
            return b.is_bookmarked.cmp(&a.is_bookmarked);
        }

        let ordering = match sort_by {
            "assistant" => a.assistant_id.cmp(&b.assistant_id),
            _ => a.created_at.cmp(&b.created_at),
        };
        let ordering = if sort_order == "asc" {
            ordering
        } else {
            ordering.reverse()
        };

        if ordering == Ordering::Equal {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.id.cmp(&b.id))
        } else {
            ordering
        }
    });
}

pub async fn list_playbooks(
    assistant_id: &str,
    args: Value,
    render_ui_flag: bool,
) -> Result<MCPResult, String> {
    let bookmark_first = match read_bool_arg(&args, "bookmarkFirst", false, ToolGroup::Playbook) {
        Ok(arg) => arg,
        Err(result) => return Ok(result),
    };

    let result =
        list_playbooks_inner(assistant_id, args, render_ui_flag, bookmark_first.value).await?;
    Ok(bookmark_first.annotate(result))
}

async fn list_playbooks_inner(
    assistant_id: &str,
    args: Value,
    render_ui_flag: bool,
    bookmark_first: bool,
) -> Result<MCPResult, String> {
    let repo = crate::get_playbook_repository();

    let page = args
        .get("page")
        .and_then(|v| v.as_i64())
        .unwrap_or(1)
        .max(1) as u64;
    let page_size = args
        .get("pageSize")
        .and_then(|v| v.as_i64())
        .unwrap_or(10)
        .max(1) as u64;
    let sort_by = args
        .get("sortBy")
        .and_then(|v| v.as_str())
        .unwrap_or("created_at");
    let sort_order = args
        .get("sortOrder")
        .and_then(|v| v.as_str())
        .unwrap_or("desc");

    // Get all playbooks for assistant, then apply stable in-memory sorting/pagination
    let pagination = PaginationParams {
        page: 1,
        page_size: 10000,
    };
    let mut all_playbooks = repo
        .list_playbooks(Some(assistant_id), pagination)
        .await
        .map_err(|e| format!("Failed to list playbooks: {}", e))?
        .items;
    sort_playbook_models(&mut all_playbooks, sort_by, sort_order, bookmark_first);

    let total_items = all_playbooks.len() as u64;
    let offset = (page - 1) * page_size;

    // Manual pagination
    let models: Vec<_> = all_playbooks
        .into_iter()
        .skip(offset as usize)
        .take(page_size as usize)
        .collect();

    let playbooks: Vec<Playbook> = models.iter().map(Playbook::from_model).collect();
    let total_items = total_items as i64;
    let total_pages = if page_size > 0 {
        (total_items as f64 / page_size as f64).ceil() as i64
    } else {
        1
    };

    let formatted_list = if playbooks.is_empty() {
        format!("No playbooks found for assistant {}.", assistant_id)
    } else {
        playbooks
            .iter()
            .enumerate()
            .map(|(i, p)| {
                format!(
                    "{}. {}",
                    (offset as i64) + (i as i64) + 1,
                    format_playbook_summary(p)
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let page_result = json!({
        "page": page,
        "pageSize": page_size,
        "totalItems": total_items,
        "totalPages": total_pages,
        "items": playbooks
    });

    let structured = json!({
        "page": page_result,
        "formattedText": formatted_list
    });

    if render_ui_flag {
        let html = render_ui(
            &playbooks,
            page as i64,
            total_pages,
            total_items,
            page_size as i64,
        )?;
        let tool_name = "getPlaybookPage";

        let action_text = format!("Navigated to page {}", page);

        let text_response = format!(
            "[{}] {}.\nCurrent page: {} of {}\n\nPlaybooks on this page:\n{}\n\nStatus: Agent paused for user interaction (Select/Delete/Navigate buttons available).",
            tool_name, action_text, page, total_pages, formatted_list
        );

        Ok(MCPResult {
            content: Some(vec![
                MCPContent::Text {
                    text: text_response,
                },
                MCPContent::Resource {
                    resource: json!({
                        "uri": format!("ui://playbook/list/{}", assistant_id),
                        "mimeType": "text/html",
                        "text": html
                    }),
                    service_info: crate::mcp::types::ServiceInfo {
                        server_name: "playbook".to_string(),
                        tool_name: tool_name.to_string(),
                        backend_type: "BuiltInRust".to_string(),
                    },
                },
            ]),
            structured_content: Some(structured),
            is_error: Some(false),
        })
    } else {
        let text_response = if playbooks.is_empty() {
            format!(
                "[playbook__listPlaybooks] No playbooks found for assistant {}.",
                assistant_id
            )
        } else {
            format!(
                "[playbook__listPlaybooks] Found {} playbook(s) for assistant {}.\nShowing page {} of {} ({} items on this page):\n\n{}\n\nNote: Use 'playbook__getPlaybook' to view details or 'playbook__selectPlaybook' to execute a playbook.",
                total_items, assistant_id, page, total_pages, playbooks.len(), formatted_list
            )
        };

        Ok(MCPResult {
            content: Some(vec![MCPContent::Text {
                text: text_response,
            }]),
            structured_content: Some(structured),
            is_error: Some(false),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::builtin::utils::result_text;

    #[tokio::test]
    async fn bookmark_first_must_be_a_boolean_or_a_boolean_string() {
        let result = list_playbooks("assistant", json!({ "bookmarkFirst": "maybe" }), false)
            .await
            .unwrap();
        assert_eq!(result.is_error, Some(true));
        assert!(result_text(&result).contains("bookmarkFirst must be a JSON boolean"));
    }
}
