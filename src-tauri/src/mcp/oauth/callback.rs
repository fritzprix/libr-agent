//! Loopback OAuth callback listener: connection handling, request parsing,
//! and the browser-facing response rendering (#3040).

use std::collections::HashMap;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

use super::flow::{AUTH_ERROR_PREFIX_TIMEOUT, ERR_CANCELLED};
use super::validation::constant_time_compare;
use super::DEFAULT_CALLBACK_PORT;

/// Format a provider `error` / `error_description` callback for the UI.
pub(crate) fn provider_callback_error(error: &str, description: Option<&str>) -> String {
    match description.filter(|d| !d.is_empty()) {
        Some(desc) if error == "access_denied" => {
            format!("OAuth provider denied access: {desc}")
        }
        Some(desc) => format!("OAuth provider error ({error}): {desc}"),
        None if error == "access_denied" => "OAuth provider denied access".to_string(),
        None => format!("OAuth provider error ({error})"),
    }
}

#[derive(Debug)]
enum CallbackOutcome {
    Code(String),
    ProviderError(String),
    Ignore,
}

/// Read one loopback callback connection (until the request headers end,
/// bounded at 16 KB), write the browser-facing response, and classify the
/// outcome. The caller races this whole future against cancel and timeout so
/// a silent or half-open connection (a browser preconnect is enough) cannot
/// hide them or keep the port bound (#3040 G2.3).
async fn handle_callback_connection(
    mut stream: tokio::net::TcpStream,
    expected_state: &str,
) -> CallbackOutcome {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut request_bytes: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 2048];
    loop {
        match stream.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                request_bytes.extend_from_slice(&chunk[..n]);
                if request_bytes.windows(4).any(|w| w == b"\r\n\r\n")
                    || request_bytes.len() >= 16_384
                {
                    break;
                }
            }
        }
    }

    let outcome = if request_bytes.is_empty() {
        None
    } else {
        let request = String::from_utf8_lossy(&request_bytes);
        parse_oauth_callback_request(&request, expected_state)
    };

    match outcome {
        Some(CallbackOutcome::Code(code)) => {
            let _ = write_http_html(
                &mut stream,
                200,
                "Authentication Successful",
                "LibrAgent has been authorized successfully. You can now close this browser tab and return to the application.",
                true,
            )
            .await;
            CallbackOutcome::Code(code)
        }
        Some(CallbackOutcome::ProviderError(message)) => {
            let _ =
                write_http_html(&mut stream, 400, "Authorization Failed", &message, false).await;
            CallbackOutcome::ProviderError(message)
        }
        Some(CallbackOutcome::Ignore) | None => {
            log::warn!("OAuth callback ignored (state mismatch or incomplete params)");
            let _ = stream
                .write_all(
                    b"HTTP/1.1 400 Bad Request\r\nContent-Type: text/html\r\nConnection: close\r\n\r\nFailed to authenticate. State mismatch or missing code.",
                )
                .await;
            let _ = stream.flush().await;
            CallbackOutcome::Ignore
        }
    }
}

fn parse_oauth_callback_request(request: &str, expected_state: &str) -> Option<CallbackOutcome> {
    if !request.starts_with("GET ") {
        return None;
    }
    let first_line = request.lines().next().unwrap_or("");
    let parts: Vec<&str> = first_line.split_whitespace().collect();
    if parts.len() < 2 {
        return None;
    }
    let path = parts[1];
    let query_start = path.find('?')?;
    let query = &path[query_start + 1..];
    let params: HashMap<String, String> = url::form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .collect();

    // State must be present and match for every callback outcome, including
    // provider errors: otherwise any local request or web page could end the
    // flow with a chosen message (#3040 G1.3).
    let state = params.get("state")?;
    if !constant_time_compare(state.as_bytes(), expected_state.as_bytes()) {
        return Some(CallbackOutcome::Ignore);
    }

    if let Some(error) = params.get("error") {
        let description = params.get("error_description").map(String::as_str);
        return Some(CallbackOutcome::ProviderError(provider_callback_error(
            error,
            description,
        )));
    }

    let code = params.get("code")?;
    Some(CallbackOutcome::Code(code.clone()))
}

/// Escapes untrusted text before it is embedded in the loopback callback page
/// (#3040 G1.2: `error` / `error_description` come from the callback URL).
fn html_escape_text(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn render_oauth_html_page(title: &str, body: &str, success: bool) -> String {
    let color = if success { "#2ea043" } else { "#f85149" };
    let title = html_escape_text(title);
    let body = html_escape_text(body);
    format!(
        "<html><head><title>LibrAgent - {title}</title>\
         <style>body{{font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,sans-serif;text-align:center;padding-top:100px;background:#0d1117;color:#c9d1d9;}}\
         .card{{background:#161b22;padding:40px;border-radius:12px;border:1px solid #30363d;display:inline-block;max-width:400px;}}\
         h1{{color:{color};margin-top:0;}}p{{color:#8b949e;line-height:1.5;}}</style></head>\
         <body><div class='card'><h1>{title}</h1><p>{body}</p></div></body></html>"
    )
}

async fn write_http_html(
    stream: &mut tokio::net::TcpStream,
    status: u16,
    title: &str,
    body: &str,
    success: bool,
) -> Result<(), std::io::Error> {
    use tokio::io::AsyncWriteExt;
    let status_text = if status == 200 { "OK" } else { "Bad Request" };
    let html = render_oauth_html_page(title, body, success);
    let response = format!(
        "HTTP/1.1 {status} {status_text}\r\n\
         Content-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         Connection: close\r\n\r\n\
         {html}",
        html.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.flush().await
}

/// Parses port from a redirect URI string.
/// E.g. "http://localhost:14207/callback" -> 14207
/// Defaults to DEFAULT_CALLBACK_PORT if parsing fails.
fn parse_port_from_uri(uri_str: &str) -> u16 {
    if let Ok(u) = url::Url::parse(uri_str) {
        u.port().unwrap_or(DEFAULT_CALLBACK_PORT)
    } else {
        DEFAULT_CALLBACK_PORT
    }
}

/// Starts a temporary localhost listener to wait for the OAuth authorization code.
///
/// Ends on a valid code, a provider `error` callback, cancel, or
/// [`OAUTH_CALLBACK_TIMEOUT`](super::OAUTH_CALLBACK_TIMEOUT) (#3040).
pub(super) async fn wait_for_callback(
    redirect_uri: &str,
    expected_state: &str,
    cancel: CancellationToken,
    timeout: Duration,
) -> Result<String, String> {
    use tokio::net::TcpListener;

    // Security validation: redirect_uri must be whitelisted
    let parsed_uri =
        url::Url::parse(redirect_uri).map_err(|e| format!("Invalid redirect URI: {e}"))?;

    let host = parsed_uri.host_str().unwrap_or("");
    if host != "localhost" && host != "127.0.0.1" {
        return Err(
            "Security violation: redirect_uri host must be localhost or 127.0.0.1".to_string(),
        );
    }

    if parsed_uri.scheme() != "http" {
        return Err("Security violation: redirect_uri scheme must be http".to_string());
    }

    if parsed_uri.path() != "/callback" {
        return Err("Security violation: redirect_uri path must be /callback".to_string());
    }

    let port = parse_port_from_uri(redirect_uri);
    log::info!("Starting temporary OAuth callback listener on port {port}");

    let listener = TcpListener::bind(format!("127.0.0.1:{}", port))
        .await
        .map_err(|e| format!("Failed to bind OAuth listener to port {port}: {e}"))?;

    let timeout_sleep = tokio::time::sleep(timeout);
    tokio::pin!(timeout_sleep);

    // Connections accepted but not yet read. They live inside this wait,
    // so cancel or timeout drops them together with the listener — a
    // silent connection (a browser preconnect is enough) can never hold
    // the wait hostage or keep the port bound (#3040 G3.2).
    let mut pending: futures::stream::FuturesUnordered<_> =
        futures::stream::FuturesUnordered::new();

    loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                return Err(ERR_CANCELLED.to_string());
            }
            _ = &mut timeout_sleep => {
                return Err(format!(
                    "{}OAuth authorization timed out after {} minutes",
                    AUTH_ERROR_PREFIX_TIMEOUT,
                    timeout.as_secs() / 60
                ));
            }
            Some(outcome) = futures::stream::StreamExt::next(&mut pending),
                if !pending.is_empty() =>
            {
                match outcome {
                    CallbackOutcome::Code(code) => return Ok(code),
                    CallbackOutcome::ProviderError(message) => {
                        return Err(message);
                    }
                    // State mismatch or junk request: respond already
                    // sent; keep listening.
                    CallbackOutcome::Ignore => {}
                }
            }
            accept_res = listener.accept() => {
                match accept_res {
                    Ok((stream, _)) => {
                        // Reading one connection never blocks accepting
                        // the next (#3040 G3.2); each read is raced
                        // against cancel and timeout through this same
                        // select (#3040 G2.3).
                        pending.push(handle_callback_connection(stream, expected_state));
                    }
                    Err(e) => {
                        log::error!("Error accepting connection in OAuth callback listener: {e}");
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::oauth::flow::{
        begin_oauth_flow, cancel_oauth_flow, end_oauth_flow, flow_test_lock,
    };

    #[tokio::test]
    async fn test_wait_for_callback_redirect_uri_whitelist() {
        let cancel = CancellationToken::new();
        let timeout = Duration::from_secs(1);

        // Invalid host
        let res = wait_for_callback(
            "http://malicious.example.com/callback",
            "state",
            cancel.clone(),
            timeout,
        )
        .await;
        assert!(res.is_err());
        assert!(res
            .unwrap_err()
            .contains("Security violation: redirect_uri host"));

        // Invalid scheme
        let res = wait_for_callback(
            "https://localhost/callback",
            "state",
            cancel.clone(),
            timeout,
        )
        .await;
        assert!(res.is_err());
        assert!(res
            .unwrap_err()
            .contains("Security violation: redirect_uri scheme"));

        // Invalid path
        let res = wait_for_callback("http://localhost/badpath", "state", cancel, timeout).await;
        assert!(res.is_err());
        assert!(res
            .unwrap_err()
            .contains("Security violation: redirect_uri path"));
    }

    #[test]
    fn provider_callback_error_formats_access_denied_and_other_errors() {
        assert_eq!(
            provider_callback_error("access_denied", Some("user said no")),
            "OAuth provider denied access: user said no"
        );
        assert_eq!(
            provider_callback_error("access_denied", None),
            "OAuth provider denied access"
        );
        assert_eq!(
            provider_callback_error("server_error", Some("down")),
            "OAuth provider error (server_error): down"
        );
    }

    #[test]
    fn parse_oauth_callback_request_reads_code_and_provider_error() {
        let ok = parse_oauth_callback_request("GET /callback?code=abc&state=s1 HTTP/1.1\r\n", "s1");
        assert!(matches!(ok, Some(CallbackOutcome::Code(code)) if code == "abc"));

        let denied = parse_oauth_callback_request(
            "GET /callback?error=access_denied&error_description=Nope&state=s1 HTTP/1.1\r\n",
            "s1",
        );
        match denied {
            Some(CallbackOutcome::ProviderError(msg)) => {
                assert!(msg.contains("denied"));
                assert!(msg.contains("Nope"));
            }
            other => panic!("expected provider error, got {other:?}"),
        }

        let mismatch =
            parse_oauth_callback_request("GET /callback?code=abc&state=wrong HTTP/1.1\r\n", "s1");
        assert!(matches!(mismatch, Some(CallbackOutcome::Ignore)));
    }

    #[test]
    fn parse_rejects_error_callbacks_without_matching_state() {
        // Missing state: not our flow, ignore entirely (#3040 G1.3).
        let no_state = parse_oauth_callback_request(
            "GET /callback?error=access_denied&error_description=Nope HTTP/1.1\r\n",
            "s1",
        );
        assert!(no_state.is_none());

        // Wrong state: same — a random local request cannot end the flow.
        let wrong_state = parse_oauth_callback_request(
            "GET /callback?error=access_denied&state=evil HTTP/1.1\r\n",
            "s1",
        );
        assert!(matches!(wrong_state, Some(CallbackOutcome::Ignore)));
    }

    #[test]
    fn render_oauth_html_page_escapes_untrusted_callback_text() {
        // #3040 G1.2: error_description from the callback URL must not reach
        // the page as raw HTML.
        let msg = provider_callback_error(
            "access_denied",
            Some("<script>alert(1)</script> & \"quoted\""),
        );
        let page = render_oauth_html_page("Authorization Failed", &msg, false);
        assert!(!page.contains("<script>"), "{page}");
        assert!(page.contains("&lt;script&gt;"), "{page}");
        assert!(page.contains("&quot;quoted&quot;"), "{page}");
    }

    #[tokio::test]
    async fn cancel_oauth_flow_stops_the_wait() {
        let _guard = flow_test_lock().lock().await;
        let cancel = begin_oauth_flow("srv-cancel").await.expect("begin");
        // Bind an ephemeral port so this does not fight the default app port.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("ephemeral");
        let port = listener.local_addr().expect("addr").port();
        drop(listener);
        let uri = format!("http://127.0.0.1:{port}/callback");
        let wait = tokio::spawn({
            let cancel = cancel.clone();
            async move { wait_for_callback(&uri, "state", cancel, Duration::from_secs(30)).await }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        cancel_oauth_flow("srv-cancel").await.expect("cancel");
        let err = wait.await.expect("join").expect_err("cancelled");
        assert_eq!(err, ERR_CANCELLED);
        end_oauth_flow("srv-cancel").await;
    }

    #[tokio::test]
    async fn wait_for_callback_returns_provider_deny_immediately() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("ephemeral");
        let port = listener.local_addr().expect("addr").port();
        drop(listener);
        let uri = format!("http://127.0.0.1:{port}/callback");
        let cancel = CancellationToken::new();
        let wait = tokio::spawn({
            let cancel = cancel.clone();
            let uri = uri.clone();
            async move { wait_for_callback(&uri, "state-x", cancel, Duration::from_secs(30)).await }
        });
        tokio::time::sleep(Duration::from_millis(80)).await;
        let mut stream = tokio::net::TcpStream::connect(format!("127.0.0.1:{port}"))
            .await
            .expect("connect");
        use tokio::io::AsyncWriteExt;
        stream
            .write_all(
                b"GET /callback?error=access_denied&error_description=Nope&state=state-x HTTP/1.1\r\nHost: localhost\r\n\r\n",
            )
            .await
            .expect("write");
        let err = wait.await.expect("join").expect_err("provider deny");
        assert!(err.contains("denied"), "{err}");
        assert!(err.contains("Nope"), "{err}");
    }

    /// A connection that connects and sends nothing (browser preconnect) must
    /// not hide cancel or the timeout (#3040 G2.3).
    #[tokio::test]
    async fn wait_for_callback_lets_cancel_and_timeout_pass_silent_connections() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("ephemeral");
        let port = listener.local_addr().expect("addr").port();
        drop(listener);
        let uri = format!("http://127.0.0.1:{port}/callback");

        // 1. Cancel must win while the first connection stays silent.
        let cancel = CancellationToken::new();
        let wait = tokio::spawn({
            let cancel = cancel.clone();
            let uri = uri.clone();
            async move { wait_for_callback(&uri, "state", cancel, Duration::from_secs(30)).await }
        });
        tokio::time::sleep(Duration::from_millis(80)).await;
        let _silent = tokio::net::TcpStream::connect(format!("127.0.0.1:{port}"))
            .await
            .expect("silent connect");
        tokio::time::sleep(Duration::from_millis(80)).await;
        cancel.cancel();
        let err = tokio::time::timeout(Duration::from_secs(2), wait)
            .await
            .expect("cancel must be observed while a connection is silent")
            .expect("join")
            .expect_err("cancelled");
        assert_eq!(err, ERR_CANCELLED);

        // 2. Timeout must win on a fresh listener with only a silent connection.
        let listener2 = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("ephemeral");
        let port2 = listener2.local_addr().expect("addr").port();
        drop(listener2);
        let uri2 = format!("http://127.0.0.1:{port2}/callback");
        let wait2 = tokio::spawn(async move {
            wait_for_callback(
                &uri2,
                "state",
                CancellationToken::new(),
                Duration::from_millis(150),
            )
            .await
        });
        tokio::time::sleep(Duration::from_millis(40)).await;
        let _silent2 = tokio::net::TcpStream::connect(format!("127.0.0.1:{port2}"))
            .await
            .expect("silent connect");
        let err = tokio::time::timeout(Duration::from_secs(2), wait2)
            .await
            .expect("timeout must fire while a connection is silent")
            .expect("join")
            .expect_err("timed out");
        assert!(err.starts_with(AUTH_ERROR_PREFIX_TIMEOUT), "{err}");
    }

    /// A silent connection accepted first (browser preconnect) must not
    /// delay a valid callback that arrives on a later connection: the
    /// listener keeps accepting while earlier connections are being read
    /// (#3040 G3.2).
    #[tokio::test]
    async fn wait_for_callback_reads_valid_callback_behind_silent_connection() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("ephemeral");
        let port = listener.local_addr().expect("addr").port();
        drop(listener);
        let uri = format!("http://127.0.0.1:{port}/callback");
        let wait = tokio::spawn(async move {
            wait_for_callback(
                &uri,
                "state-ok",
                CancellationToken::new(),
                Duration::from_secs(30),
            )
            .await
        });
        tokio::time::sleep(Duration::from_millis(80)).await;

        // First connection stays silent and is never closed.
        let _silent = tokio::net::TcpStream::connect(format!("127.0.0.1:{port}"))
            .await
            .expect("silent connect");
        tokio::time::sleep(Duration::from_millis(50)).await;

        // The real callback arrives on a second connection and must be read
        // without waiting for the silent peer.
        let mut stream = tokio::net::TcpStream::connect(format!("127.0.0.1:{port}"))
            .await
            .expect("callback connect");
        use tokio::io::AsyncWriteExt;
        stream
            .write_all(
                b"GET /callback?code=real-code&state=state-ok HTTP/1.1\r\nHost: localhost\r\n\r\n",
            )
            .await
            .expect("write");

        let code = tokio::time::timeout(Duration::from_secs(2), wait)
            .await
            .expect("valid callback must be read while another connection is silent")
            .expect("join")
            .expect("callback code");
        assert_eq!(code, "real-code");
    }

    #[tokio::test]
    async fn wait_for_callback_times_out() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("ephemeral");
        let port = listener.local_addr().expect("addr").port();
        drop(listener);
        let uri = format!("http://127.0.0.1:{port}/callback");
        let err = wait_for_callback(
            &uri,
            "state",
            CancellationToken::new(),
            Duration::from_millis(80),
        )
        .await
        .expect_err("timeout");
        assert!(err.starts_with(AUTH_ERROR_PREFIX_TIMEOUT), "{err}");
        assert!(err.contains("timed out"), "{err}");
    }

    #[tokio::test]
    async fn wait_for_callback_returns_other_provider_error_immediately() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("ephemeral");
        let port = listener.local_addr().expect("addr").port();
        drop(listener);
        let uri = format!("http://127.0.0.1:{port}/callback");
        let cancel = CancellationToken::new();
        let wait = tokio::spawn({
            let cancel = cancel.clone();
            let uri = uri.clone();
            async move { wait_for_callback(&uri, "state-y", cancel, Duration::from_secs(30)).await }
        });
        tokio::time::sleep(Duration::from_millis(80)).await;
        let mut stream = tokio::net::TcpStream::connect(format!("127.0.0.1:{port}"))
            .await
            .expect("connect");
        use tokio::io::AsyncWriteExt;
        stream
            .write_all(
                b"GET /callback?error=server_error&error_description=down&state=state-y HTTP/1.1\r\nHost: localhost\r\n\r\n",
            )
            .await
            .expect("write");
        let err = wait.await.expect("join").expect_err("provider error");
        assert!(err.contains("server_error"), "{err}");
        assert!(err.contains("down"), "{err}");
    }
}
