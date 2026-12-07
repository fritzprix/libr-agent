/// Helper to inline the listInteractable filter script
pub(super) fn get_filter_script(filter_type: &str, scope: &str) -> String {
    let filter_selector = match filter_type {
        "semantic_input" => "input:not([type=\"hidden\"]):not([disabled]), select:not([disabled]), textarea:not([disabled]), [contenteditable=\"true\"]",
        "all_focusable" => "a, button, input, select, textarea, [tabindex]:not([tabindex=\"-1\"]), [contenteditable]",
        _ => "a[href], button:not([disabled]), [role=\"button\"]:not([disabled]), [onclick], [role=\"link\"]" // default semantic_clickable
    };

    let scope_check = if scope == "viewport" {
        r#"
        const rect = el.getBoundingClientRect();
        if (rect.width === 0 || rect.height === 0) return false;
        const inViewport = (
            rect.top < window.innerHeight &&
            rect.bottom > 0 &&
            rect.left < window.innerWidth &&
            rect.right > 0
        );
        if (!inViewport) return false;
        "#
    } else {
        r#"
         const rect = el.getBoundingClientRect();
         if (rect.width === 0 || rect.height === 0) return false;
         "#
    };

    format!(
        r#"(function() {{
            const selector = "{}";
            const candidates = Array.from(document.querySelectorAll(selector));
            
            function isVisible(el) {{
                const style = window.getComputedStyle(el);
                if (style.display === 'none' || style.visibility === 'hidden' || style.opacity === '0') return false;
                {}
                return true;
            }}

            function escapeAttr(value) {{
                if (typeof CSS !== 'undefined' && CSS.escape) return CSS.escape(value);
                return String(value).replace(/["\\\\]/g, '\\\\$&');
            }}

            function isUnique(sel) {{
                try {{ return document.querySelectorAll(sel).length === 1; }}
                catch (_) {{ return false; }}
            }}

            // Prefer stable, agent-usable CSS: #id → [name] → [name][value] → [type] →
            // aria/placeholder → scoped nth-of-type. Never emit a known-non-unique selector
            // mid-chain (continue searching); keep a best-effort fallback for the end.
            function getUniqueSelector(el) {{
                if (el.id) {{
                    const byId = '#' + escapeAttr(el.id);
                    if (isUnique(byId)) return byId;
                }}

                const tag = el.tagName.toLowerCase();
                const name = el.getAttribute('name');
                const type = el.getAttribute('type');
                const value = el.getAttribute('value');
                let fallback = tag;

                if (name) {{
                    const byName = tag + '[name="' + escapeAttr(name) + '"]';
                    if (isUnique(byName)) return byName;
                    fallback = byName;
                    if (value !== null && value !== '') {{
                        const byNameValue = byName + '[value="' + escapeAttr(value) + '"]';
                        if (isUnique(byNameValue)) return byNameValue;
                        fallback = byNameValue;
                    }}
                }}

                if (type) {{
                    const byType = tag + '[type="' + escapeAttr(type) + '"]';
                    if (isUnique(byType)) return byType;
                }}

                const aria = el.getAttribute('aria-label');
                if (aria) {{
                    if (name) {{
                        const byNameAria = tag + '[name="' + escapeAttr(name) + '"][aria-label="' + escapeAttr(aria) + '"]';
                        if (isUnique(byNameAria)) return byNameAria;
                    }}
                    const byAria = tag + '[aria-label="' + escapeAttr(aria) + '"]';
                    if (isUnique(byAria)) return byAria;
                }}

                const placeholder = el.getAttribute('placeholder');
                if (placeholder) {{
                    if (name) {{
                        const byNamePh = tag + '[name="' + escapeAttr(name) + '"][placeholder="' + escapeAttr(placeholder) + '"]';
                        if (isUnique(byNamePh)) return byNamePh;
                    }}
                    const byPh = tag + '[placeholder="' + escapeAttr(placeholder) + '"]';
                    if (isUnique(byPh)) return byPh;
                }}

                // :nth-of-type counts same-tag siblings (not attribute matches).
                const parent = el.parentElement;
                if (parent) {{
                    const siblings = Array.from(parent.children).filter(
                        (c) => c.tagName === el.tagName
                    );
                    const nth = siblings.indexOf(el) + 1;
                    if (nth > 0) {{
                        let base = tag;
                        if (type) base += '[type="' + escapeAttr(type) + '"]';
                        const relative = base + ':nth-of-type(' + nth + ')';
                        if (parent.id) {{
                            const withParent = '#' + escapeAttr(parent.id) + ' > ' + relative;
                            if (isUnique(withParent)) return withParent;
                        }}
                        const ancestor = el.closest('[id]');
                        if (ancestor && ancestor !== el) {{
                            const scoped = '#' + escapeAttr(ancestor.id) + ' ' + relative;
                            if (isUnique(scoped)) return scoped;
                        }}
                        if (isUnique(relative)) return relative;
                    }}
                }}

                return fallback;
            }}

            const visible = candidates.filter(isVisible).slice(0, 50).map((el, idx) => {{
                return {{
                    index: idx,
                    tag: el.tagName.toLowerCase(),
                    text: (el.textContent || '').trim().substring(0, 50),
                    attributes: {{
                        href: el.getAttribute('href'),
                        type: el.getAttribute('type'),
                        name: el.getAttribute('name'),
                        value: el.getAttribute('value'),
                        placeholder: el.getAttribute('placeholder'),
                        "aria-label": el.getAttribute('aria-label')
                    }},
                    selector: getUniqueSelector(el)
                }};
            }});

            return JSON.stringify(visible);
        }})()"#,
        filter_selector.replace("\"", "\\\""),
        scope_check
    )
}

/// Suggest alternative selectors when element is not found
pub(super) async fn suggest_selectors(
    service: &crate::services::InteractiveBrowserServer,
    session_id: &str,
) -> String {
    let script = r#"(function() {
        const candidates = Array.from(document.querySelectorAll('button, input, a[href], [role="button"]'));
        function isVisible(el) {
            const style = window.getComputedStyle(el);
            return style.display !== 'none' && style.visibility !== 'hidden' && style.opacity !== '0';
        }
        return candidates.filter(isVisible).slice(0, 5).map(el => {
            let id = el.id ? '#' + el.id : '';
            let cls = el.classList.length > 0 ? '.' + el.classList[0] : '';
            let text = (el.innerText || el.value || '').substring(0, 20).replace(/\s+/g, ' ').trim();
            return `${el.tagName.toLowerCase()}${id}${cls} (text: "${text}")`;
        });
    })()"#;
    match service.execute_script(session_id, script).await {
        Ok(json_str) => match serde_json::from_str::<Vec<String>>(&json_str) {
            Ok(suggestions) if !suggestions.is_empty() => {
                format!(
                    "\nDid you mean one of these?\n- {}",
                    suggestions.join("\n- ")
                )
            }
            _ => String::new(),
        },
        Err(_) => String::new(),
    }
}
