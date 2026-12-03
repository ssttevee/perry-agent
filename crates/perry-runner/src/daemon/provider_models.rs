//! List the models of a custom provider endpoint (WI-139).
//!
//! The `list_provider_models` request does `GET <base_url>/models` from the runner. The
//! workspace container can reach hosts that the browser of the user cannot. The request:
//!
//! - accepts only `http` and `https` URLs without user information, query or fragment;
//! - follows no redirect and uses no proxy from the environment;
//! - waits 10 seconds at most and reads 1 MiB at most;
//! - sends `api_key` as a bearer token only when the server gives one;
//! - reads the OpenAI format: `{"data": [{"id": "..."}]}`.
//!
//! The request can reach private addresses. This is on purpose: a local model server is the
//! main use. The server allows the request only for users who can manage the config files of
//! the workspace. The error texts never contain the key.

use std::time::Duration;

use perry_protocol::RequestId;
use perry_protocol::runner::RunnerToServer;
use reqwest::redirect::Policy;
use serde_json::Value;

use super::OpError;

const CODE: &str = "provider_models_failed";
/// How long the whole request can take.
const TIMEOUT: Duration = Duration::from_secs(10);
/// The largest answer that the runner reads, in bytes.
const MAX_BODY: usize = 1024 * 1024;
/// The largest number of ids that the runner returns.
const MAX_IDS: usize = 2000;

fn fail(message: impl Into<String>) -> OpError {
    OpError::new(CODE, message)
}

/// The URL of the model list: the base URL with `/models` at the end of the path.
fn models_url(base_url: &str) -> Result<reqwest::Url, OpError> {
    let mut url = reqwest::Url::parse(base_url.trim())
        .map_err(|e| fail(format!("the base URL is not valid: {e}")))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(fail("the base URL must start with http:// or https://"));
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err(fail("the base URL has no host"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(fail(
            "the base URL must not contain a user name or password",
        ));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(fail("the base URL must not contain a query or a fragment"));
    }
    let path = format!("{}/models", url.path().trim_end_matches('/'));
    url.set_path(&path);
    Ok(url)
}

/// Get the model ids from the body of the answer.
fn parse_ids(body: &[u8]) -> Result<Vec<String>, OpError> {
    let value: Value =
        serde_json::from_slice(body).map_err(|_| fail("the endpoint did not answer with JSON"))?;
    let data = value
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| fail("the answer has no \"data\" list (the OpenAI model list format)"))?;
    let mut ids: Vec<String> = Vec::new();
    for item in data {
        if let Some(id) = item.get("id").and_then(Value::as_str)
            && !id.is_empty()
            && !ids.iter().any(|seen| seen == id)
        {
            ids.push(id.to_owned());
            if ids.len() >= MAX_IDS {
                break;
            }
        }
    }
    Ok(ids)
}

/// Ask the endpoint for its models.
pub(crate) async fn fetch(base_url: &str, api_key: Option<&str>) -> Result<Vec<String>, OpError> {
    let url = models_url(base_url)?;
    let client = reqwest::Client::builder()
        .redirect(Policy::none())
        .no_proxy()
        .timeout(TIMEOUT)
        .build()
        .map_err(|_| fail("cannot make the HTTP client"))?;
    let mut request = client
        .get(url)
        .header(reqwest::header::ACCEPT, "application/json");
    if let Some(key) = api_key.filter(|k| !k.is_empty()) {
        request = request.bearer_auth(key);
    }
    let mut response = request.send().await.map_err(|e| {
        if e.is_timeout() {
            fail("the endpoint did not answer in 10 seconds")
        } else if e.is_connect() {
            fail("cannot connect to the endpoint")
        } else {
            fail("the request to the endpoint failed")
        }
    })?;
    let status = response.status();
    if status.is_redirection() {
        return Err(fail(format!(
            "the endpoint answered with a redirect ({status}); use the final base URL"
        )));
    }
    if !status.is_success() {
        return Err(fail(format!("the endpoint answered with {status}")));
    }
    let mut body: Vec<u8> = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| fail("cannot read the answer of the endpoint"))?
    {
        if body.len() + chunk.len() > MAX_BODY {
            return Err(fail("the answer of the endpoint is larger than 1 MiB"));
        }
        body.extend_from_slice(&chunk);
    }
    parse_ids(&body)
}

/// The handler of the request.
pub(crate) async fn list(
    id: RequestId,
    base_url: String,
    api_key: Option<String>,
) -> Result<RunnerToServer, OpError> {
    let model_ids = fetch(&base_url, api_key.as_deref()).await?;
    Ok(RunnerToServer::ListProviderModelsResult { id, model_ids })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// A one-shot HTTP server. It keeps the request text and sends `reply` (a full response).
    async fn serve(reply: Vec<u8>) -> (String, Arc<Mutex<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(String::new()));
        let keep = seen.clone();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 8192];
            let n = socket.read(&mut buf).await.unwrap();
            *keep.lock().unwrap() = String::from_utf8_lossy(&buf[..n]).into_owned();
            let _ = socket.write_all(&reply).await;
            let _ = socket.shutdown().await;
        });
        (format!("http://{addr}/v1"), seen)
    }

    fn ok(body: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()
    }

    #[test]
    fn the_url_gets_models_at_the_end_of_the_path() {
        let url = |s| models_url(s).unwrap().to_string();
        assert_eq!(
            url("http://llm.example.org/v1"),
            "http://llm.example.org/v1/models"
        );
        assert_eq!(
            url("http://llm.example.org/v1/"),
            "http://llm.example.org/v1/models"
        );
        assert_eq!(
            url("https://llm.example.org"),
            "https://llm.example.org/models"
        );
        for bad in [
            "ftp://llm.example.org",
            "llm.example.org/v1",
            "http://user:pw@llm.example.org/v1",
            "http://llm.example.org/v1?x=1",
            "http://llm.example.org/v1#top",
            "",
        ] {
            assert!(models_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_ids_are_unique_and_keep_the_order() {
        let body = br#"{"data":[{"id":"b"},{"id":"a"},{"id":"b"},{"x":1},{"id":""}]}"#;
        assert_eq!(parse_ids(body).unwrap(), ["b", "a"]);
        assert!(parse_ids(b"[]").is_err());
        assert!(parse_ids(b"not json").is_err());
    }

    #[tokio::test]
    async fn it_lists_the_models_without_a_key() {
        let (base, seen) = serve(ok(r#"{"data":[{"id":"m1"},{"id":"m2"}]}"#)).await;
        assert_eq!(fetch(&base, None).await.unwrap(), ["m1", "m2"]);
        let request = seen.lock().unwrap().to_lowercase();
        assert!(request.starts_with("get /v1/models "), "{request}");
        assert!(!request.contains("authorization"), "{request}");
    }

    #[tokio::test]
    async fn it_sends_the_key_as_a_bearer_token_when_it_is_given() {
        let (base, seen) = serve(ok(r#"{"data":[{"id":"m1"}]}"#)).await;
        fetch(&base, Some("sk-test")).await.unwrap();
        assert!(seen.lock().unwrap().contains("sk-test"));
    }

    #[tokio::test]
    async fn it_does_not_follow_a_redirect() {
        let reply = b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/\r\nContent-Length: 0\r\n\
            Connection: close\r\n\r\n"
            .to_vec();
        let (base, _) = serve(reply).await;
        let err = fetch(&base, None).await.unwrap_err();
        assert_eq!(err.code, CODE);
        assert!(err.message.contains("redirect"), "{}", err.message);
    }

    #[tokio::test]
    async fn it_reports_an_error_status_without_the_key() {
        let reply =
            b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec();
        let (base, _) = serve(reply).await;
        let err = fetch(&base, Some("sk-secret")).await.unwrap_err();
        assert!(err.message.contains("401"), "{}", err.message);
        assert!(!err.message.contains("sk-secret"));
    }

    #[tokio::test]
    async fn it_rejects_an_answer_that_is_too_large() {
        let big = format!(r#"{{"data":[{{"id":"{}"}}]}}"#, "x".repeat(MAX_BODY + 10));
        let (base, _) = serve(ok(&big)).await;
        let err = fetch(&base, None).await.unwrap_err();
        assert!(err.message.contains("1 MiB"), "{}", err.message);
    }

    #[tokio::test]
    async fn it_rejects_an_answer_that_is_not_a_model_list() {
        let (base, _) = serve(ok(r#"{"object":"list"}"#)).await;
        assert!(fetch(&base, None).await.is_err());
    }

    #[tokio::test]
    async fn it_reports_a_closed_port() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let err = fetch(&format!("http://{addr}"), None).await.unwrap_err();
        assert_eq!(err.code, CODE);
    }
}
