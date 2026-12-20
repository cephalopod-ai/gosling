use axum::{
    extract::{ConnectInfo, DefaultBodyLimit, Query, State},
    http::{header, HeaderValue, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;
use tokio::sync::RwLock;
use tokio_util::task::AbortOnDropHandle;
use uuid::Uuid;

const GUEST_HTML_TTL_SECS: u64 = 300;
const GUEST_HTML_MAX_ENTRIES: usize = 64;
const GUEST_HTML_MAX_BYTES: usize = 16 * 1024 * 1024;
const MCP_APP_PROXY_HTML: &str = include_str!("templates/mcp_app_proxy.html");

type GuestHtmlStore = Arc<RwLock<HashMap<String, GuestHtmlEntry>>>;

/// The proxy GET cannot authenticate the URL fragment. Authenticate the
/// server-computed policy instead, so GETs never allocate or evict state.
/// Only authenticated POSTs can consume a token or enter the replay cache.
struct ProxyTokens {
    key: [u8; 32],
    started: Instant,
    consumed: RwLock<HashMap<blake3::Hash, u64>>,
}

impl ProxyTokens {
    fn new() -> Self {
        Self {
            key: rand::random(),
            started: Instant::now(),
            consumed: RwLock::new(HashMap::new()),
        }
    }

    fn issue(&self, nonce: &str, csp: &str) -> String {
        let payload = format!("{}:{nonce}:{csp}", self.started.elapsed().as_secs());
        let tag = blake3::keyed_hash(&self.key, payload.as_bytes());
        format!("{tag}.{}", URL_SAFE_NO_PAD.encode(payload))
    }

    async fn consume(&self, token: &str) -> Option<String> {
        let (tag, payload) = token.split_once('.')?;
        let tag = blake3::Hash::from_hex(tag).ok()?;
        let payload = URL_SAFE_NO_PAD.decode(payload).ok()?;
        if blake3::keyed_hash(&self.key, &payload) != tag {
            return None;
        }

        let payload = std::str::from_utf8(&payload).ok()?;
        let (issued, policy) = payload.split_once(':')?;
        let issued = issued.parse::<u64>().ok()?;
        let (_, csp) = policy.split_once(':')?;

        let mut consumed = self.consumed.write().await;
        let now = self.started.elapsed().as_secs();
        let live = |issued| now.saturating_sub(issued) < GUEST_HTML_TTL_SECS;
        if !live(issued) {
            return None;
        }
        consumed.retain(|_, issued| live(*issued));
        // Keep the full replay window even at capacity. Evicting a live entry
        // would make its token valid again.
        const MAX_CONSUMED_TOKENS: usize = 4096;
        if consumed.len() >= MAX_CONSUMED_TOKENS || consumed.insert(tag, issued).is_some() {
            return None;
        }
        Some(csp.to_string())
    }
}

struct GuestServer {
    base_url: String,
    _task: AbortOnDropHandle<()>,
}

#[derive(Clone)]
struct GuestHtmlEntry {
    html: String,
    csp: String,
    created: Instant,
}

#[derive(Deserialize)]
struct ProxyQuery {
    connect_domains: Option<String>,
    resource_domains: Option<String>,
    frame_domains: Option<String>,
    base_uri_domains: Option<String>,
    script_domains: Option<String>,
}

#[derive(Deserialize)]
struct GuestQuery {
    nonce: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoreGuestBody {
    secret: String,
    html: String,
    /// Single-use token binding this page to its server-computed guest CSP.
    proxy_token: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StoreGuestResponse {
    nonce: String,
    guest_url: String,
}

#[derive(Clone)]
struct AppState {
    secret_key: String,
    guest_store: GuestHtmlStore,
    guest: Arc<GuestServer>,
    tokens: Arc<ProxyTokens>,
}

#[derive(Clone)]
struct GuestState {
    guest_store: GuestHtmlStore,
}

fn normalize_csp_source(source: &str) -> Option<String> {
    let source = source.trim();
    if source.is_empty()
        || source
            .chars()
            .any(|c| c.is_ascii_whitespace() || matches!(c, ';' | ',' | '"' | '\''))
    {
        return None;
    }

    if let Some((scheme, rest)) = source.split_once("://") {
        let scheme = scheme.to_ascii_lowercase();
        if !matches!(scheme.as_str(), "http" | "https" | "ws" | "wss") {
            return None;
        }

        let authority = rest.split(['/', '?', '#']).next()?;
        if !is_valid_csp_host_source(authority) {
            return None;
        }

        return Some(format!("{scheme}://{}", authority.to_ascii_lowercase()));
    }

    if is_valid_csp_host_source(source) {
        return Some(source.to_ascii_lowercase());
    }

    None
}

fn is_valid_csp_host_source(source: &str) -> bool {
    if source.is_empty() || source == "*" || source.contains('@') {
        return false;
    }

    let (host, port) = split_host_and_port(source);
    if host.is_empty() {
        return false;
    }
    if port.is_some_and(|port| port.is_empty() || port.parse::<u16>().is_err()) {
        return false;
    }

    let host = host.strip_prefix("*.").unwrap_or(host);
    if host.eq_ignore_ascii_case("localhost")
        || host.parse::<std::net::Ipv4Addr>().is_ok()
        || host.parse::<std::net::Ipv6Addr>().is_ok()
    {
        return true;
    }

    !host.is_empty()
        && host.contains('.')
        && host
            .split('.')
            .all(|label| is_valid_dns_label(label) && label != "*")
}

fn split_host_and_port(source: &str) -> (&str, Option<&str>) {
    if let Some(remainder) = source.strip_prefix('[') {
        if let Some((host, tail)) = remainder.split_once(']') {
            let port = tail.strip_prefix(':');
            return (host, port);
        }
    }

    match source.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') => (host, Some(port)),
        _ => (source, None),
    }
}

fn is_valid_dns_label(label: &str) -> bool {
    !label.is_empty()
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

fn peer_addr_is_loopback(peer_addr: &SocketAddr) -> bool {
    peer_addr.ip().is_loopback()
}

fn parse_domains(domains: Option<&String>) -> Vec<String> {
    domains
        .map(|domains| {
            domains
                .split(',')
                .filter_map(normalize_csp_source)
                .collect()
        })
        .unwrap_or_default()
}

// Only the guest needs the app's declared domains. Keep its frame on the
// dedicated listener even if an app tries to navigate to a declared domain.
fn build_proxy_csp(guest_origin: &str, script_nonce: &str) -> String {
    format!(
        "default-src 'none'; script-src 'nonce-{script_nonce}'; style-src 'unsafe-inline'; \
         connect-src 'self'; frame-src {guest_origin}; form-action 'none'; base-uri 'none'"
    )
}

fn build_guest_csp(
    connect_domains: &[String],
    resource_domains: &[String],
    frame_domains: &[String],
    base_uri_domains: &[String],
    script_domains: &[String],
) -> String {
    let resources = if resource_domains.is_empty() {
        String::new()
    } else {
        format!(" {}", resource_domains.join(" "))
    };

    let scripts = if script_domains.is_empty() {
        String::new()
    } else {
        format!(" {}", script_domains.join(" "))
    };

    let connections = if connect_domains.is_empty() {
        String::new()
    } else {
        format!(" {}", connect_domains.join(" "))
    };

    let frame_src = if frame_domains.is_empty() {
        "frame-src 'self'".to_string()
    } else {
        format!("frame-src 'self' {}", frame_domains.join(" "))
    };

    let base_uris = if base_uri_domains.is_empty() {
        String::new()
    } else {
        format!(" {}", base_uri_domains.join(" "))
    };

    format!(
        "default-src 'none'; \
         script-src 'self' 'unsafe-inline'{resources}{scripts}; \
         script-src-elem 'self' 'unsafe-inline'{resources}{scripts}; \
         style-src 'self' 'unsafe-inline'{resources}; \
         style-src-elem 'self' 'unsafe-inline'{resources}; \
         connect-src 'self'{connections}; \
         img-src 'self' data: blob:{resources}; \
         font-src 'self'{resources}; \
         media-src 'self' data: blob:{resources}; \
         {frame_src}; \
         object-src 'none'; \
         form-action 'none'; \
         base-uri 'self'{base_uris}"
    )
}

async fn mcp_app_proxy(
    State(state): State<AppState>,
    ConnectInfo(peer_addr): ConnectInfo<SocketAddr>,
    Query(params): Query<ProxyQuery>,
) -> Response {
    if !peer_addr_is_loopback(&peer_addr) {
        return (
            StatusCode::BAD_REQUEST,
            "MCP app proxy is only available to loopback clients",
        )
            .into_response();
    }

    let script_nonce = Uuid::new_v4().simple().to_string();

    let connect_domains = parse_domains(params.connect_domains.as_ref());
    let resource_domains = parse_domains(params.resource_domains.as_ref());
    let frame_domains = parse_domains(params.frame_domains.as_ref());
    let base_uri_domains = parse_domains(params.base_uri_domains.as_ref());
    let script_domains = parse_domains(params.script_domains.as_ref());

    let outer_csp = build_proxy_csp(&state.guest.base_url, &script_nonce);

    // The guest runs the app's own markup and has no server-issued nonce.
    // Bind its declared domains to the server-issued token. (SEC-GOS-002)
    let guest_csp = build_guest_csp(
        &connect_domains,
        &resource_domains,
        &frame_domains,
        &base_uri_domains,
        &script_domains,
    );

    let proxy_token = state.tokens.issue(&script_nonce, &guest_csp);

    let html = MCP_APP_PROXY_HTML
        .replace("{{OUTER_CSP}}", &outer_csp)
        .replace("{{GUEST_ORIGIN}}", &state.guest.base_url)
        .replace("{{SCRIPT_NONCE}}", &script_nonce)
        .replace("{{PROXY_TOKEN}}", &proxy_token);

    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (
                header::HeaderName::from_static("referrer-policy"),
                "no-referrer",
            ),
        ],
        Html(html),
    )
        .into_response()
}

async fn store_guest_html(
    State(state): State<AppState>,
    ConnectInfo(peer_addr): ConnectInfo<SocketAddr>,
    Json(body): Json<StoreGuestBody>,
) -> Response {
    // `!=` on a secret short-circuits at the first differing byte, so the
    // comparison time leaks a prefix match. The constant-time helper the ACP
    // transport already uses applies here too. (SEC-GOS-008)
    if !crate::acp::transport::auth::token_matches(Some(&body.secret), &state.secret_key) {
        return (StatusCode::UNAUTHORIZED, "Unauthorized").into_response();
    }
    if !peer_addr_is_loopback(&peer_addr) {
        return (
            StatusCode::BAD_REQUEST,
            "MCP app guest storage is only available to loopback clients",
        )
            .into_response();
    }

    let Some(csp) = state.tokens.consume(&body.proxy_token).await else {
        return (
            StatusCode::BAD_REQUEST,
            "Unknown or expired proxy token; re-render the MCP app proxy page",
        )
            .into_response();
    };

    let nonce = Uuid::new_v4().to_string();
    let guest_url = format!("{}/mcp-app-guest?nonce={}", state.guest.base_url, nonce);

    {
        let mut store = state.guest_store.write().await;
        let cutoff = Instant::now() - Duration::from_secs(GUEST_HTML_TTL_SECS);
        store.retain(|_, entry| entry.created > cutoff);

        if store.len() >= GUEST_HTML_MAX_ENTRIES {
            if let Some(oldest_key) = store
                .iter()
                .min_by_key(|(_, entry)| entry.created)
                .map(|(key, _)| key.clone())
            {
                store.remove(&oldest_key);
            }
        }

        store.insert(
            nonce.clone(),
            GuestHtmlEntry {
                html: body.html,
                csp,
                created: Instant::now(),
            },
        );
    }

    (
        StatusCode::OK,
        Json(StoreGuestResponse { nonce, guest_url }),
    )
        .into_response()
}

async fn serve_guest_html(
    State(state): State<GuestState>,
    Query(params): Query<GuestQuery>,
) -> Response {
    let entry = {
        let mut store = state.guest_store.write().await;
        let cutoff = Instant::now() - Duration::from_secs(GUEST_HTML_TTL_SECS);
        store.retain(|_, entry| entry.created > cutoff);
        store.remove(&params.nonce)
    };

    match entry {
        Some(entry) => {
            let mut response = Html(entry.html).into_response();
            let headers = response.headers_mut();
            headers.insert(
                header::HeaderName::from_static("referrer-policy"),
                "strict-origin".parse().unwrap(),
            );
            if !entry.csp.is_empty() {
                match HeaderValue::from_str(&entry.csp) {
                    Ok(csp) => {
                        headers.insert(header::CONTENT_SECURITY_POLICY, csp);
                    }
                    Err(_) => return (StatusCode::BAD_REQUEST, "Invalid CSP").into_response(),
                }
            }
            response
        }
        None => (StatusCode::NOT_FOUND, "Guest content not found").into_response(),
    }
}

/// Serve the guest iframe from its **own** loopback listener, on a port of its
/// own.
///
/// This is a security invariant, not a tidiness choice, and it is what makes
/// SECN-GSL-001 non-exploitable on this path. The proxy page holds the backend
/// secret in its URL fragment and renders the guest iframe with
/// `sandbox="allow-scripts allow-same-origin ..."`. `allow-same-origin`
/// preserves *the guest's own* origin — and because the guest is served from a
/// different port, that is a different origin from the proxy page. Same-origin
/// policy therefore stops the untrusted MCP app from reading
/// `window.parent.location` and lifting the secret. The guest only ever
/// receives an unguessable nonce.
///
/// **Do not merge these routes into the main ACP router.** Serving
/// `/mcp-app-guest` from the same origin as `/mcp-app-proxy` while the guest
/// keeps `allow-same-origin` re-creates the real vulnerability: untrusted app
/// HTML would then run same-origin with the page holding the secret, and a
/// single `parent.location.hash` read would take it. If these ever must share
/// an origin, drop `allow-same-origin` from the guest sandbox first — that is
/// the trade `crates/gosling-server` makes, which is why its variant can
/// safely serve the guest from the main router and even fall back to `srcdoc`.
fn spawn_guest_server(guest_store: GuestHtmlStore) -> GuestServer {
    let listener =
        std::net::TcpListener::bind(("127.0.0.1", 0)).expect("failed to bind MCP app guest server");
    let addr = listener
        .local_addr()
        .expect("failed to read MCP app guest server address");
    listener
        .set_nonblocking(true)
        .expect("failed to configure MCP app guest server");
    let listener = tokio::net::TcpListener::from_std(listener)
        .expect("failed to create MCP app guest listener");

    let app = Router::new()
        .route("/mcp-app-guest", get(serve_guest_html))
        .with_state(GuestState { guest_store });

    let task = tokio::spawn(async move {
        if let Err(error) = axum::serve(listener, app).await {
            tracing::error!(%error, "MCP app guest server stopped");
        }
    });

    GuestServer {
        base_url: format!("http://{addr}"),
        _task: AbortOnDropHandle::new(task),
    }
}

pub(crate) fn routes(secret_key: String) -> Router {
    let guest_store = Arc::new(RwLock::new(HashMap::new()));
    let guest = Arc::new(spawn_guest_server(guest_store.clone()));
    let state = AppState {
        secret_key,
        guest_store,
        guest,
        tokens: Arc::new(ProxyTokens::new()),
    };

    Router::new()
        .route("/mcp-app-proxy", get(mcp_app_proxy))
        .route(
            "/mcp-app-guest",
            post(store_guest_html).layer(DefaultBodyLimit::max(GUEST_HTML_MAX_BYTES)),
        )
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::{
        build_guest_csp, build_proxy_csp, normalize_csp_source, parse_domains,
        peer_addr_is_loopback, spawn_guest_server, GuestHtmlStore,
    };
    use std::collections::HashMap;
    use std::net::SocketAddr;
    use std::sync::Arc;
    use tokio::sync::RwLock;

    // The guest CSP used to be posted back by the proxy page, which read its
    // own <meta> policy and rewrote nonces to 'unsafe-inline' before sending
    // it — so the frame the policy bounds supplied the policy. It is now
    // derived server-side from the declared domains. (SEC-GOS-002)
    // The guest sandbox carries `allow-forms`, so without a CSP rule an MCP
    // app could submit a form to an origin it never declared, carrying
    // whatever the page holds. Ported from upstream goose `34adc70f1`
    // (PR #10985), which neither gosling variant had.
    // SECN-GSL-001 is non-exploitable on this path only because the guest runs
    // on its own origin while the proxy page holds the secret. That is a
    // property of the runtime wiring, so pin it: if someone later serves the
    // guest from the main router, this fails instead of silently handing
    // untrusted app HTML same-origin access to the secret-bearing page.
    #[tokio::test]
    async fn the_guest_is_served_from_its_own_loopback_origin() {
        let store: GuestHtmlStore = Arc::new(RwLock::new(HashMap::new()));
        let guest = Arc::new(spawn_guest_server(store));

        let url = url::Url::parse(&guest.base_url).expect("guest base url must parse");
        assert_eq!(url.scheme(), "http");
        assert_eq!(
            url.host_str(),
            Some("127.0.0.1"),
            "the guest server must stay on loopback"
        );
        let port = url.port().expect("guest server must bind its own port");
        assert_ne!(port, 0, "guest server must have a concrete bound port");

        // A second guest server takes a different port, confirming each is an
        // independent listener rather than a shared origin.
        let other: GuestHtmlStore = Arc::new(RwLock::new(HashMap::new()));
        let other = spawn_guest_server(other);
        let other_url = url::Url::parse(&other.base_url).unwrap();
        assert_ne!(
            port,
            other_url.port().unwrap(),
            "each guest server must own its origin"
        );
        let owner = guest.clone();
        drop(guest);
        assert!(std::net::TcpListener::bind(("127.0.0.1", port)).is_err());
        drop(owner);
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while std::net::TcpListener::bind(("127.0.0.1", port)).is_err() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the last router owner must release the listener");
    }

    #[tokio::test]
    async fn wrong_guest_secret_does_not_spend_the_policy_or_store_html() {
        let guest_store: GuestHtmlStore = Arc::default();
        let state = super::AppState {
            secret_key: "test-secret".to_string(),
            guest: Arc::new(spawn_guest_server(guest_store.clone())),
            guest_store,
            tokens: Arc::new(super::ProxyTokens::new()),
        };
        let token = state.tokens.issue("first", "default-src 'none'");
        for secret in ["", "test-secreX", "test-secret"] {
            let response = super::store_guest_html(
                super::State(state.clone()),
                super::ConnectInfo("127.0.0.1:5000".parse().unwrap()),
                super::Json(super::StoreGuestBody {
                    secret: secret.to_string(),
                    html: "App".to_string(),
                    proxy_token: token.clone(),
                }),
            )
            .await;
            if secret == state.secret_key {
                assert_eq!(response.status(), super::StatusCode::OK);
                assert_eq!(state.guest_store.read().await.len(), 1);
            } else {
                assert_eq!(response.status(), super::StatusCode::UNAUTHORIZED);
                assert!(state.guest_store.read().await.is_empty());
            }
        }
    }

    #[tokio::test]
    async fn untrusted_proxy_renders_cannot_evict_or_change_a_pending_policy() {
        let mut tokens = super::ProxyTokens::new();
        let policy = "connect-src https://fixture.invalid";
        let first = tokens.issue("first", policy);
        let other = tokens.issue("second", "connect-src 'none'");
        for _ in 0..=super::GUEST_HTML_MAX_ENTRIES {
            tokens.issue("untrusted", "default-src 'none'");
        }
        let (tag, _) = first.split_once('.').unwrap();
        let (_, other_policy) = other.split_once('.').unwrap();
        assert!(tokens
            .consume(&format!("{tag}.{other_policy}"))
            .await
            .is_none());
        assert!(tokens.consumed.read().await.is_empty());
        assert_eq!(tokens.consume(&first).await.as_deref(), Some(policy));
        assert!(tokens.consume(&first).await.is_none());
        tokens.started -= std::time::Duration::from_secs(super::GUEST_HTML_TTL_SECS);
        assert!(tokens.consume(&other).await.is_none());
    }

    #[test]
    fn the_policy_blocks_form_submission_to_undeclared_origins() {
        let csp = build_guest_csp(
            &parse_domains(Some(&"https://api.example.com".to_string())),
            &[],
            &[],
            &[],
            &[],
        );
        assert!(
            csp.contains("form-action 'none'"),
            "declared connect domains must not become form targets: {csp}"
        );
    }

    #[test]
    fn guest_csp_is_derived_from_declared_domains_not_supplied() {
        let connect = parse_domains(Some(&"https://api.example.com".to_string()));
        let guest_csp = build_guest_csp(&connect, &[], &[], &[], &[]);

        assert!(guest_csp.starts_with("default-src 'none'"));
        assert!(guest_csp.contains("https://api.example.com"));
        assert!(guest_csp.contains("object-src 'none'"));
    }

    #[test]
    fn an_undeclared_domain_never_reaches_the_guest_policy() {
        let guest_csp = build_guest_csp(
            &parse_domains(Some(&"https://declared.example".to_string())),
            &[],
            &[],
            &[],
            &[],
        );
        assert!(guest_csp.contains("https://declared.example"));
        assert!(
            !guest_csp.contains("https://attacker.example"),
            "only declared domains may appear in the guest policy"
        );
    }

    #[test]
    fn the_guest_policy_allows_inline_where_the_outer_page_pins_a_nonce() {
        let outer = build_proxy_csp("http://127.0.0.1:1", "abc");
        let guest = build_guest_csp(&[], &[], &[], &[], &[]);
        assert!(outer.contains("'nonce-abc'"));
        assert!(outer.contains("script-src 'nonce-abc';"));
        assert!(outer.contains("frame-src http://127.0.0.1:1;"));
        assert!(!outer.contains("frame-src 'self'"));
        assert!(guest.contains("'unsafe-inline'"));
    }

    #[test]
    fn normalizes_url_sources_to_origins() {
        assert_eq!(
            normalize_csp_source("https://cdn.example.com/assets/app.js"),
            Some("https://cdn.example.com".to_string())
        );
        assert_eq!(
            normalize_csp_source("wss://api.example.com/socket"),
            Some("wss://api.example.com".to_string())
        );
    }

    #[test]
    fn accepts_wildcard_and_host_sources() {
        assert_eq!(
            normalize_csp_source("https://*.cloudflare.com"),
            Some("https://*.cloudflare.com".to_string())
        );
        assert_eq!(
            normalize_csp_source("cdn.example.com"),
            Some("cdn.example.com".to_string())
        );
        assert_eq!(
            normalize_csp_source("localhost:3000"),
            Some("localhost:3000".to_string())
        );
    }

    #[test]
    fn rejects_unsafe_csp_sources() {
        assert_eq!(normalize_csp_source("*"), None);
        assert_eq!(normalize_csp_source("'unsafe-inline'"), None);
        assert_eq!(normalize_csp_source("javascript:alert(1)"), None);
        assert_eq!(normalize_csp_source("https://example.com;"), None);
        assert_eq!(normalize_csp_source("https://user@example.com"), None);
    }

    #[test]
    fn parse_domains_filters_invalid_sources() {
        let domains =
            "https://cdn.example.com/app.js, https://*.cloudflare.com, *, cdn.example.com"
                .to_string();

        assert_eq!(
            parse_domains(Some(&domains)),
            vec![
                "https://cdn.example.com".to_string(),
                "https://*.cloudflare.com".to_string(),
                "cdn.example.com".to_string(),
            ]
        );
    }

    #[test]
    fn detects_loopback_peer_addresses() {
        assert!(peer_addr_is_loopback(
            &"127.0.0.1:12345".parse::<SocketAddr>().unwrap()
        ));
        assert!(peer_addr_is_loopback(
            &"[::1]:12345".parse::<SocketAddr>().unwrap()
        ));
        assert!(!peer_addr_is_loopback(
            &"192.168.1.10:12345".parse::<SocketAddr>().unwrap()
        ));
    }
}
