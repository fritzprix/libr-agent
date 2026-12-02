//! Session search query normalization, LIKE escaping, and SeaORM condition builder.

use sea_orm::sea_query::Expr;
use sea_orm::Condition;

fn normalize_session_search_query(search: Option<&str>) -> Option<String> {
    search
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.to_lowercase())
}

/// Escape `!`, `%`, and `_` so LIKE matches them literally (`!` is the ESCAPE char).
fn escape_like_pattern(query: &str) -> String {
    query
        .replace('!', "!!")
        .replace('%', "!%")
        .replace('_', "!_")
}

pub(super) fn session_search_condition(search: Option<&str>) -> Option<Condition> {
    let query = normalize_session_search_query(search)?;
    let pattern = format!("%{}%", escape_like_pattern(&query));

    Some(
        Condition::any()
            .add(Expr::cust_with_values(
                "LOWER(IFNULL(name, '')) LIKE ? ESCAPE '!'",
                [sea_orm::Value::from(pattern.clone())],
            ))
            .add(Expr::cust_with_values(
                "LOWER(id) LIKE ? ESCAPE '!'",
                [sea_orm::Value::from(pattern.clone())],
            ))
            .add(Expr::cust_with_values(
                "assistant_id IN (SELECT id FROM assistants WHERE LOWER(name) LIKE ? ESCAPE '!' OR LOWER(config) LIKE ? ESCAPE '!')",
                [
                    sea_orm::Value::from(pattern.clone()),
                    sea_orm::Value::from(pattern),
                ],
            )),
    )
}
