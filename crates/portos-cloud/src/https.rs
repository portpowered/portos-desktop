//! The real [`Http`]: reqwest over rustls, trusting the OS certificate
//! store. No redirects are followed: a DPoP proof is bound to the URL it
//! was made for, and the token service does not redirect.

use std::time::Duration;

use portos_jsonrpc::RpcError;

use crate::{Http, HttpReply};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// HTTPS to the token service.
#[derive(Clone, Debug)]
pub struct HttpsClient {
    client: reqwest::Client,
}

impl HttpsClient {
    pub fn new() -> Result<Self, RpcError> {
        let client = reqwest::Client::builder()
            .user_agent(concat!("portos/", env!("CARGO_PKG_VERSION")))
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|e| RpcError::internal(format!("cannot set up HTTPS: {e}")))?;
        Ok(Self { client })
    }
}

impl Http for HttpsClient {
    async fn post_form(&self, url: &str, form: &[(&str, &str)], dpop: Option<&str>) -> Result<HttpReply, String> {
        let mut request = self.client.post(url).form(form);
        if let Some(proof) = dpop {
            request = request.header("DPoP", proof);
        }
        let response = request.send().await.map_err(|e| describe(&e))?;
        let status = response.status().as_u16();
        let body = response.bytes().await.map_err(|e| describe(&e))?.to_vec();
        Ok(HttpReply { status, body })
    }

    async fn post_json(&self, url: &str, body: &serde_json::Value, bearer: &str, idempotency_key: &str) -> Result<HttpReply, String> {
        let response = self
            .client
            .post(url)
            .bearer_auth(bearer)
            .header("Idempotency-Key", idempotency_key)
            .header("Content-Type", "application/json")
            .body(serde_json::to_vec(body).map_err(|e| e.to_string())?)
            .send()
            .await
            .map_err(|e| describe(&e))?;
        let status = response.status().as_u16();
        let body = response.bytes().await.map_err(|e| describe(&e))?.to_vec();
        Ok(HttpReply { status, body })
    }
}

/// The error and its causes on one line (reqwest's own message is terse).
fn describe(e: &reqwest::Error) -> String {
    let mut text = e.to_string();
    let mut source = std::error::Error::source(e);
    while let Some(s) = source {
        text.push_str(": ");
        text.push_str(&s.to_string());
        source = s.source();
    }
    text
}
