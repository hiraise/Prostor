//! The outbound HTTP of automation scripts (AUT-053, plan §4.5): one shared hyper client over
//! rustls — the same transport shape the Gravatar import uses — behind a guard that refuses
//! private networks, per-request timeouts and the response budget. The script-side shape
//! (verbs, headers, auth, bodies, cookies) lives in the sandbox's `ctx.http`; this module
//! speaks already-resolved values: the host in the engine swaps `{$secret: key}` nodes for the
//! unsealed settings before anything reaches here, so a secret never crosses this boundary as
//! text.
//!
//! Redirects are not followed (the 3xx answer with its `Location` is the response the script
//! sees): a public address cannot then lead a call into a private one. The guard checks every
//! address the host's name resolves to before the request leaves; a name that rebinds between
//! the check and the connect is outside what a single-request guard can see.

use std::net::{IpAddr, ToSocketAddrs};
use std::sync::OnceLock;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use serde_json::Value as Json;

/// The verbs a script may use (§4.5): the synchronous set.
const VERBS: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD"];

/// The shared client, registered once: the server at startup (`false`), the tests (`true`,
/// so a local listener can stand in for the world).
static CLIENT: OnceLock<Shared> = OnceLock::new();

/// The default timeout of one request (§4.5); a script may shorten it or lengthen it to the
/// wall clock's three minutes.
pub const TIMEOUT_DEFAULT: Duration = Duration::from_secs(60);
/// The longest timeout a script may ask for: the rule's own wall clock.
pub const TIMEOUT_MAX: Duration = Duration::from_secs(180);

pub struct Shared {
    client: Client<hyper_rustls::HttpsConnector<HttpConnector>, Full<Bytes>>,
    /// Whether private targets are reachable: tests stand a local listener in for the world.
    pub allow_private: bool,
}

/// Registers the shared client. The first registration wins; the server calls it with
/// `false` before anything can run a rule.
pub fn set_shared(allow_private: bool) {
    // A client that cannot be built leaves none registered: rules then answer that this
    // instance reaches no network.
    if let Some(shared) = build(allow_private) {
        let _ = CLIENT.set(shared);
    }
}

/// The registered client, when one is.
pub fn shared() -> Option<&'static Shared> {
    CLIENT.get()
}

fn build(allow_private: bool) -> Option<Shared> {
    let provider = std::sync::Arc::new(rustls::crypto::ring::default_provider());
    let connector = hyper_rustls::HttpsConnectorBuilder::new()
        .with_provider_and_webpki_roots(provider)
        .ok()?
        .https_or_http()
        .enable_http1()
        .build();
    Some(Shared {
        client: Client::builder(TokioExecutor::new()).build(connector),
        allow_private,
    })
}

/// Whether an address is public: everything the plan refuses (loopback, link-local, private,
/// unique-local) plus the addresses that are nobody's to fetch (unspecified, multicast,
/// broadcast, the shared carrier range).
fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            !(v4.is_loopback()
                || v4.is_link_local()
                || v4.is_private()
                || v4.is_unspecified()
                || v4.is_multicast()
                || v4.is_broadcast()
                || v4.octets()[..2] == [100, 64])
        }
        IpAddr::V6(v6) => {
            !(v6.is_loopback()
                || v6.is_unicast_link_local()
                || v6.is_unique_local()
                || v6.is_unspecified()
                || v6.is_multicast())
        }
    }
}

/// One request the host resolved, ready for the wire.
pub struct Call {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Body,
    pub timeout: Duration,
    /// How many response bytes this call may still take.
    pub budget: usize,
}

/// A request body: text with its content type (forms and multipart are rendered to bytes
/// before this; JSON keeps its value for the tests to read).
pub enum Body {
    None,
    Text {
        content_type: String,
        bytes: Vec<u8>,
    },
}

/// The answer of one call: status, headers and the capped bytes.
pub struct Answer {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub bytes: Vec<u8>,
}

/// Checks a request against the guard and the verb set, resolving the host when it is a name:
/// every address it names must be public unless the client allows private targets (tests).
pub fn guard(method: &str, url_text: &str, allow_private: bool) -> Result<(), String> {
    let verb = method.trim().to_ascii_uppercase();
    if !VERBS.contains(&verb.as_str()) {
        return Err(format!(
            "{method} is not one of the verbs: {VERBS:?} (lower case is fine)"
        ));
    }
    let url = url::Url::parse(url_text.trim())
        .map_err(|error| format!("the address is not a URL: {error}"))?;
    match url.scheme() {
        "http" | "https" => {}
        other => return Err(format!("only http and https, not {other}")),
    }
    if url.username() != "" || url.password().is_some() {
        return Err("the address carries no login: use auth instead".to_owned());
    }
    let host = url
        .host_str()
        .ok_or_else(|| "the address names no host".to_owned())?
        .to_owned();
    let port = url.port_or_known_default().unwrap_or(80);
    if allow_private {
        return Ok(());
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        if !public(ip) {
            return Err(format!(
                "{host} is a private address: the script API reaches the public network only"
            ));
        }
        return Ok(());
    }
    let resolved = (host.as_str(), port)
        .to_socket_addrs()
        .map_err(|error| format!("the address does not resolve: {error}"))?
        .map(|addr| addr.ip())
        .collect::<Vec<_>>();
    if resolved.is_empty() {
        return Err(format!("{host} resolves to no address"));
    }
    if resolved.iter().any(|ip| !public(*ip)) {
        return Err(format!(
            "{host} resolves to a private address: the script API reaches the public network only"
        ));
    }
    Ok(())
}

/// Runs one call: the timeout wraps connect, request and body together; the body is capped at
/// the budget the host still holds, and crossing it fails the call (§4.5's 1 MB of response
/// per execution).
pub async fn call(shared: &Shared, call: Call) -> Result<Answer, String> {
    let method = http::Method::from_bytes(call.method.as_bytes())
        .map_err(|error| format!("the verb is not one: {error}"))?;
    let mut request = http::Request::builder()
        .method(method)
        .uri(call.url.as_str());
    for (name, value) in &call.headers {
        request = request.header(name.as_str(), value.as_str());
    }
    let body = match call.body {
        Body::None => Full::new(Bytes::new()),
        Body::Text {
            content_type,
            bytes,
        } => {
            request = request.header(http::header::CONTENT_TYPE, content_type.as_str());
            Full::new(Bytes::from(bytes))
        }
    };
    let request = request
        .body(body)
        .map_err(|error| format!("the request cannot be built: {error}"))?;
    let work = async {
        let response = shared
            .client
            .request(request)
            .await
            .map_err(|error| format!("the request failed: {error}"))?;
        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .map(|(name, value)| {
                (
                    name.as_str().to_owned(),
                    value.to_str().unwrap_or_default().to_owned(),
                )
            })
            .collect();
        if response.status().is_redirection() {
            // No body to speak of on a 3xx the client does not follow; keep the budget whole.
            return Ok(Answer {
                status,
                headers,
                bytes: Vec::new(),
            });
        }
        let collected = http_body_util::Limited::new(response.into_body(), call.budget.max(1))
            .collect()
            .await
            .map_err(|_| "the response passes the response budget of this execution".to_owned())?;
        Ok(Answer {
            status,
            headers,
            bytes: collected.to_bytes().to_vec(),
        })
    };
    tokio::time::timeout(call.timeout, work)
        .await
        .map_err(|_| format!("no answer within {} s", call.timeout.as_secs_f64()))?
}

/// Renders the script's body choice to bytes with its content type. `form` takes string
/// values; `multipart` parts carry either a string `value` or a `file` of `{name, contentType,
/// base64}` (§4.5).
pub fn render(body: &Json) -> Result<Option<(String, Vec<u8>)>, String> {
    let Some(object) = body.as_object() else {
        return Ok(None);
    };
    if let Some(value) = object.get("json") {
        let text = serde_json::to_string(value)
            .map_err(|error| format!("the body cannot be written: {error}"))?;
        return Ok(Some(("application/json".to_owned(), text.into_bytes())));
    }
    if let Some(form) = object.get("form").and_then(Json::as_object) {
        let mut pairs = Vec::new();
        for (name, value) in form {
            pairs.push(form_pair(name, value_text(value)?));
        }
        return Ok(Some((
            "application/x-www-form-urlencoded".to_owned(),
            pairs.join("&").into_bytes(),
        )));
    }
    if let Some(parts) = object.get("multipart").and_then(Json::as_array) {
        let boundary = format!(
            "prostor-{:x}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|since| since.as_nanos())
                .unwrap_or(0)
        );
        let mut body = Vec::new();
        for part in parts {
            let name = part
                .get("name")
                .and_then(Json::as_str)
                .ok_or("a multipart part needs a name")?;
            if let Some(value) = part.get("value") {
                body.extend_from_slice(
                    format!(
                        "--{boundary}\r\ncontent-disposition: form-data; name=\"{name}\"\r\n\r\n"
                    )
                    .as_bytes(),
                );
                body.extend_from_slice(value_text(value)?.as_bytes());
                body.extend_from_slice(b"\r\n");
            } else if let Some(file) = part.get("file").and_then(Json::as_object) {
                let file_name = file.get("name").and_then(Json::as_str).unwrap_or("file");
                let content_type = file
                    .get("contentType")
                    .and_then(Json::as_str)
                    .unwrap_or("application/octet-stream");
                let base64 = file
                    .get("base64")
                    .and_then(Json::as_str)
                    .ok_or("a multipart file needs base64")?;
                let bytes = BASE64
                    .decode(base64)
                    .map_err(|error| format!("the multipart file is not base64: {error}"))?;
                body.extend_from_slice(
                    format!(
                        "--{boundary}\r\ncontent-disposition: form-data; name=\"{name}\"; \
                         filename=\"{file_name}\"\r\ncontent-type: {content_type}\r\n\r\n"
                    )
                    .as_bytes(),
                );
                body.extend_from_slice(&bytes);
                body.extend_from_slice(b"\r\n");
            } else {
                return Err("a multipart part carries a value or a file".to_owned());
            }
        }
        body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        return Ok(Some((
            format!("multipart/form-data; boundary={boundary}"),
            body,
        )));
    }
    if let Some(text) = object.get("text").and_then(Json::as_str) {
        return Ok(Some(("text/plain".to_owned(), text.as_bytes().to_vec())));
    }
    Ok(None)
}

/// One value a form field or a query name carries: text; numbers and booleans written as they
/// print. A `{$secret}` node is resolved before this — reaching it here is a bug.
fn value_text(value: &Json) -> Result<String, String> {
    match value {
        Json::String(text) => Ok(text.clone()),
        Json::Number(number) => Ok(number.to_string()),
        Json::Bool(flag) => Ok(flag.to_string()),
        other => Err(format!(
            "a form value is a string, a number or a boolean, not {other}"
        )),
    }
}

fn form_pair(name: &str, value: String) -> String {
    let mut pair = url::form_urlencoded::Serializer::new(String::new());
    pair.append_pair(name, &value);
    pair.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_guard_refuses_every_private_shape() {
        for refused in [
            "http://127.0.0.1/x",
            "http://localhost/x",
            "http://10.0.0.1/x",
            "http://172.16.1.1/x",
            "http://192.168.1.1/x",
            "http://169.254.169.254/latest/meta-data",
            "http://[::1]/x",
            "http://[fe80::1]/x",
            "http://[fc00::1]/x",
            "http://0.0.0.0/x",
            "ftp://example.com/x",
            "http://user:pass@example.com/x",
        ] {
            assert!(guard("GET", refused, false).is_err(), "{refused} passed");
        }
        assert!(guard("GET", "http://8.8.8.8/x", false).is_ok());
        assert!(guard("get", "https://example.com/x", false).is_ok());
        assert!(guard("TRACE", "https://example.com/x", false).is_err());
        // The tests' client reaches a local listener.
        assert!(guard("GET", "http://127.0.0.1:9/x", true).is_ok());
    }

    #[test]
    fn bodies_render_to_their_content_types() {
        let (kind, body) = render(&serde_json::json!({ "json": { "a": 1 } }))
            .unwrap()
            .unwrap();
        assert_eq!(kind, "application/json");
        assert_eq!(body, b"{\"a\":1}");
        let (kind, body) = render(&serde_json::json!({ "form": { "a": "b c", "d": 1 } }))
            .unwrap()
            .unwrap();
        assert_eq!(kind, "application/x-www-form-urlencoded");
        assert_eq!(body, b"a=b+c&d=1");
        let (kind, _) = render(&serde_json::json!({ "text": "hello" }))
            .unwrap()
            .unwrap();
        assert_eq!(kind, "text/plain");
        assert!(render(&serde_json::json!({})).unwrap().is_none());
    }
}
