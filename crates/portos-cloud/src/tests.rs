#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex as StdMutex};

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD as B64URL};
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use tokio::time::Instant;

use super::*;

const AUTH: &str = "https://auth.test";
const RESOURCE: &str = "https://api.test";

fn endpoints() -> Endpoints {
    Endpoints { auth_base: format!("{AUTH}/"), resource: RESOURCE.to_owned() }
}

/// A scripted Port OS token service. It checks every request the way the
/// real one does and records what it would reject in `violations`.
struct State {
    requests: Vec<(String, BTreeMap<String, String>)>,
    violations: Vec<String>,
    jtis: HashSet<String>,
    device_jkt: Option<String>,
    /// Errors the device-code poll gets, in order, before `after_script`.
    poll_script: VecDeque<&'static str>,
    after_script: &'static str,
    refresh_token: String,
    expires_in: u64,
    issued: u32,
    refreshes: u32,
    revoked: bool,
    offline: bool,
}

struct TokenService(StdMutex<State>);
type Svc = Arc<TokenService>;

fn service(poll_script: &[&'static str]) -> Svc {
    Arc::new(TokenService(StdMutex::new(State {
        requests: Vec::new(),
        violations: Vec::new(),
        jtis: HashSet::new(),
        device_jkt: None,
        poll_script: poll_script.iter().copied().collect(),
        after_script: "ok",
        refresh_token: String::new(),
        expires_in: 3600,
        issued: 0,
        refreshes: 0,
        revoked: false,
        offline: false,
    })))
}

impl TokenService {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }

    /// Verifies a DPoP proof for `url` and returns its key thumbprint.
    fn verify(s: &mut State, proof: &str, url: &str) -> Result<String, String> {
        let parts: Vec<&str> = proof.split('.').collect();
        let [h, c, sig] = parts[..] else { return Err("not a compact JWS".into()) };
        let header: Value = serde_json::from_slice(&B64URL.decode(h).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        let claims: Value = serde_json::from_slice(&B64URL.decode(c).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        if header["typ"] != "dpop+jwt" || header["alg"] != "EdDSA" || header["jwk"]["kty"] != "OKP" || header["jwk"]["crv"] != "Ed25519" {
            return Err(format!("bad header {header}"));
        }
        let x = header["jwk"]["x"].as_str().ok_or("no x")?;
        let key: [u8; 32] = B64URL.decode(x).ok().and_then(|b| b.try_into().ok()).ok_or("bad x")?;
        let signature: [u8; 64] = B64URL.decode(sig).ok().and_then(|b| b.try_into().ok()).ok_or("bad signature encoding")?;
        VerifyingKey::from_bytes(&key)
            .map_err(|e| e.to_string())?
            .verify(format!("{h}.{c}").as_bytes(), &Signature::from_bytes(&signature))
            .map_err(|_| "signature does not verify".to_owned())?;
        if claims["htm"] != "POST" || claims["htu"] != url {
            return Err(format!("htm/htu {} {} for {url}", claims["htm"], claims["htu"]));
        }
        let jti = claims["jti"].as_str().ok_or("no jti")?.to_owned();
        if jti.len() < 16 || !s.jtis.insert(jti) {
            return Err("jti reused or too short".into());
        }
        let iat = claims["iat"].as_u64().ok_or("no iat")?;
        if iat.abs_diff(unix_now()) > 60 {
            return Err("iat not current".into());
        }
        let jkt = thumbprint_of(x);
        if claims["jkt"] != jkt.as_str() {
            return Err("jkt is not the key's thumbprint".into());
        }
        Ok(jkt)
    }

    fn handle(&self, url: &str, form: &[(&str, &str)], dpop: Option<&str>) -> Result<HttpReply, String> {
        let mut s = self.state();
        if s.offline {
            return Err("connection refused".into());
        }
        let form: BTreeMap<String, String> = form.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        s.requests.push((url.to_owned(), form.clone()));
        let jkt = match dpop.map(|p| Self::verify(&mut s, p, url)) {
            Some(Ok(jkt)) => jkt,
            Some(Err(e)) => return Ok(s.violation(format!("{url}: {e}"))),
            None => return Ok(s.violation(format!("{url}: no DPoP proof"))),
        };
        if form.get("client_id").map(String::as_str) != Some(CLIENT_ID) || form.get("resource").map(String::as_str) != Some(RESOURCE) {
            return Ok(s.violation(format!("{url}: client_id/resource {form:?}")));
        }
        if url == format!("{AUTH}/auth/device-authorization") {
            if form.get("scope").map(String::as_str) != Some("endpoint:read endpoint:write message:read message:send") {
                return Ok(s.violation(format!("scope {:?}", form.get("scope"))));
            }
            let pubkey = STANDARD.decode(form.get("device_pubkey").map_or("", String::as_str)).unwrap_or_default();
            if thumbprint_of(&B64URL.encode(&pubkey)) != jkt {
                return Ok(s.violation("device_pubkey is not the DPoP key".into()));
            }
            s.device_jkt = Some(jkt);
            return Ok(reply(
                200,
                &json!({"device_code": "dc-1", "user_code": "WXYZ-1234", "verification_uri": "https://portos.test/device",
                        "expires_in": 600, "interval": 5}),
            ));
        }
        if url != format!("{AUTH}/auth/token") {
            return Ok(reply(404, &json!({"error": "not_found"})));
        }
        if s.device_jkt.as_deref() != Some(jkt.as_str()) {
            return Ok(s.violation("token request with a key other than the authorized one".into()));
        }
        match form.get("grant_type").map(String::as_str) {
            Some(DEVICE_CODE_GRANT) => {
                if form.get("device_code").map(String::as_str) != Some("dc-1") {
                    return Ok(s.violation("wrong device code".into()));
                }
                let next = s.poll_script.pop_front().unwrap_or(s.after_script);
                if next == "ok" { Ok(s.issue()) } else { Ok(reply(400, &json!({"error": next}))) }
            }
            Some("refresh_token") => {
                s.refreshes += 1;
                if s.revoked || form.get("refresh_token") != Some(&s.refresh_token) {
                    return Ok(reply(400, &json!({"error": "invalid_grant", "error_description": "refresh token is not valid"})));
                }
                Ok(s.issue())
            }
            other => Ok(s.violation(format!("grant_type {other:?}"))),
        }
    }
}

impl State {
    fn violation(&mut self, v: String) -> HttpReply {
        self.violations.push(v);
        reply(400, &json!({"error": "invalid_request"}))
    }

    fn issue(&mut self) -> HttpReply {
        self.issued += 1;
        self.refresh_token = format!("rt-{}", self.issued);
        reply(
            200,
            &json!({"access_token": format!("at-{}", self.issued), "refresh_token": self.refresh_token, "token_type": "Bearer",
                    "expires_in": self.expires_in, "scope": SCOPES.join(" ")}),
        )
    }
}

fn reply(status: u16, body: &Value) -> HttpReply {
    HttpReply { status, body: body.to_string().into_bytes() }
}

impl Http for Svc {
    fn post_form(&self, url: &str, form: &[(&str, &str)], dpop: Option<&str>) -> impl Future<Output = Result<HttpReply, String>> + Send {
        let result = self.handle(url, form, dpop);
        async move {
            // Let other callers run between request and reply.
            tokio::task::yield_now().await;
            result
        }
    }
}

struct Fixture {
    svc: Svc,
    _dir: tempfile::TempDir,
    home: portos_config::Home,
}

impl Fixture {
    fn new(poll_script: &[&'static str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = portos_config::Home::new(dir.path());
        Self { svc: service(poll_script), _dir: dir, home }
    }

    fn tokens(&self) -> Tokens<Svc, FileGrantStore> {
        Tokens::open(self.svc.clone(), endpoints(), FileGrantStore::new(&self.home)).unwrap()
    }

    fn stored(&self) -> Option<Grant> {
        FileGrantStore::new(&self.home).load().unwrap()
    }

    fn assert_no_violations(&self) {
        let v = &self.svc.state().violations;
        assert!(v.is_empty(), "the token service would reject: {v:?}");
    }
}

fn reason(e: &RpcError) -> (&str, &str) {
    (e.kind().unwrap_or(""), e.data.as_ref().and_then(|d| d["reason"].as_str()).unwrap_or(""))
}

async fn linked(f: &Fixture) -> Tokens<Svc, FileGrantStore> {
    let tokens = f.tokens();
    tokens.link(|_| {}).await.unwrap();
    tokens
}

#[tokio::test(start_paused = true)]
async fn f10_link_runs_the_device_code_flow_with_dpop_and_stores_the_grant() {
    let f = Fixture::new(&["authorization_pending", "slow_down", "authorization_pending"]);
    let tokens = f.tokens();
    assert!(!tokens.is_linked().await);
    let started = Instant::now();
    let mut shown = None;
    tokens.link(|auth| shown = Some((auth.user_code.clone(), auth.verification_uri.clone()))).await.unwrap();

    assert_eq!(shown.unwrap(), ("WXYZ-1234".to_owned(), "https://portos.test/device".to_owned()));
    f.assert_no_violations();
    // Polls at 0, 5 (pending), 15 (slow_down: +5) and 25 s.
    assert_eq!(started.elapsed(), Duration::from_secs(25));
    let requests = f.svc.state().requests.clone();
    assert_eq!(requests.len(), 5, "{requests:?}");
    assert!(requests[1..].iter().all(|(_, form)| form["grant_type"] == DEVICE_CODE_GRANT));

    // The grant survives a restart, bound to the key that was authorized.
    let reopened = f.tokens();
    assert!(reopened.is_linked().await);
    assert_eq!(reopened.access_token().await.unwrap(), "at-1");
    assert_eq!(f.stored().unwrap().refresh_token.as_deref(), Some("rt-1"));
    let status = reopened.status().await;
    assert_eq!(status["linked"], true);
    assert!(!status.to_string().contains("at-1") && !status.to_string().contains("rt-1"), "{status}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(f.home.private_dir().join("cloud/grant.json")).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "the grant file is private");
    }
}

#[tokio::test(start_paused = true)]
async fn f10_a_declined_or_expired_link_stores_nothing() {
    let f = Fixture::new(&["authorization_pending", "access_denied"]);
    let e = f.tokens().link(|_| {}).await.unwrap_err();
    assert_eq!(reason(&e), ("DENIED", "LINK_DENIED"));
    assert!(f.stored().is_none());

    let f = Fixture::new(&["expired_token"]);
    assert_eq!(reason(&f.tokens().link(|_| {}).await.unwrap_err()), ("TIMEOUT", "LINK_EXPIRED"));

    // A code that is never approved stops polling when it expires (600 s).
    let f = Fixture::new(&[]);
    f.svc.state().after_script = "authorization_pending";
    let started = Instant::now();
    assert_eq!(reason(&f.tokens().link(|_| {}).await.unwrap_err()), ("TIMEOUT", "LINK_EXPIRED"));
    assert!(started.elapsed() <= Duration::from_secs(600), "{:?}", started.elapsed());
    assert!(f.stored().is_none());
    f.assert_no_violations();
}

#[tokio::test(start_paused = true)]
async fn f10_an_unreachable_cloud_is_a_typed_error() {
    let f = Fixture::new(&[]);
    f.svc.state().offline = true;
    let e = f.tokens().link(|_| panic!("no code without a reply")).await.unwrap_err();
    assert_eq!(reason(&e), ("UNAVAILABLE", "CLOUD_UNREACHABLE"));
    assert!(f.stored().is_none());
}

#[tokio::test(start_paused = true)]
async fn f14_concurrent_401s_refresh_once() {
    let f = Fixture::new(&[]);
    let tokens = Arc::new(linked(&f).await);
    let mut set = tokio::task::JoinSet::new();
    for _ in 0..20 {
        let t = tokens.clone();
        set.spawn(async move { t.refresh_after_unauthorized("at-1").await });
    }
    while let Some(r) = set.join_next().await {
        assert_eq!(r.unwrap().unwrap(), "at-2");
    }
    assert_eq!(f.svc.state().refreshes, 1, "one refresh owner");
    assert_eq!(f.stored().unwrap().refresh_token.as_deref(), Some("rt-2"), "the rotation is persisted");
    f.assert_no_violations();
}

#[tokio::test(start_paused = true)]
async fn f14_a_token_about_to_expire_is_refreshed_before_use() {
    let f = Fixture::new(&[]);
    f.svc.state().expires_in = 30;
    let tokens = linked(&f).await;
    f.svc.state().expires_in = 3600;
    assert_eq!(tokens.access_token().await.unwrap(), "at-2");
    assert_eq!(tokens.access_token().await.unwrap(), "at-2");
    assert_eq!(f.svc.state().refreshes, 1);
    f.assert_no_violations();
}

#[tokio::test(start_paused = true)]
async fn f14_a_failed_refresh_keeps_the_grant_and_a_revoked_one_is_cleared() {
    let f = Fixture::new(&[]);
    let tokens = linked(&f).await;

    f.svc.state().offline = true;
    assert_eq!(reason(&tokens.refresh_after_unauthorized("at-1").await.unwrap_err()), ("UNAVAILABLE", "CLOUD_UNREACHABLE"));
    assert!(tokens.is_linked().await && f.stored().is_some(), "a network failure is not a revocation");
    f.svc.state().offline = false;
    assert_eq!(tokens.refresh_after_unauthorized("at-1").await.unwrap(), "at-2");

    f.svc.state().revoked = true;
    assert_eq!(reason(&tokens.refresh_after_unauthorized("at-2").await.unwrap_err()), ("DENIED", "GRANT_REVOKED"));
    assert!(!tokens.is_linked().await);
    assert!(f.stored().is_none(), "the revoked grant is removed");
    assert_eq!(reason(&tokens.access_token().await.unwrap_err()), ("NOT_FOUND", "NOT_LINKED"));
    f.assert_no_violations();
}

#[tokio::test(start_paused = true)]
async fn unlink_forgets_the_grant() {
    let f = Fixture::new(&[]);
    let tokens = linked(&f).await;
    assert!(tokens.unlink().await.unwrap());
    assert!(f.stored().is_none());
    assert!(!tokens.unlink().await.unwrap());
    assert_eq!(tokens.status().await["linked"], false);
}

#[test]
fn secrets_stay_out_of_debug_output() {
    let key = DpopKey::from_seed([7; 32]);
    let reply = TokenReply {
        access_token: "secret-at".into(),
        refresh_token: Some("secret-rt".into()),
        token_type: None,
        expires_in: 60,
        scope: None,
    };
    let grant = Grant::new(&reply, &key, 0);
    let auth = DeviceAuthorization {
        device_code: "secret-dc".into(),
        user_code: "U".into(),
        verification_uri: "v".into(),
        verification_uri_complete: None,
        expires_in: 1,
        interval: 1,
    };
    let text = format!("{grant:?} {auth:?} {key:?}");
    for secret in ["secret-at", "secret-rt", "secret-dc", &STANDARD.encode([7u8; 32])] {
        assert!(!text.contains(secret), "{text}");
    }
}

/// RFC 8037 appendix A.3: the thumbprint of the example Ed25519 key.
#[test]
fn the_thumbprint_matches_rfc_8037() {
    assert_eq!(thumbprint_of("11qYAYKxCrfVS_7TyWQHOg7hcvPapiMlrwIaaPcHURo"), "kPrK_qmxVWaYVA9wwBF6Iuo3vVzz7TxHCTwXBygrS4k");
}
