//! Policy tests (contract §5): the production engine with the fake backend,
//! run in-process and again across the helper protocol (`remote.rs`), so a
//! backend behind the user-session helper behaves exactly like a local one.

mod in_process {
    use serde_json::{Value, json};

    use crate::fake::{FIXTURE_APP, OTHER_APP};
    use crate::*;

    type TestBackend = FakeBackend;

    async fn backend(fake: FakeBackend) -> TestBackend {
        fake
    }

    include!("tests/engine_suite.rs");
}

mod over_helper_protocol {
    use serde_json::{Value, json};

    use crate::fake::{FIXTURE_APP, OTHER_APP};
    use crate::*;

    type TestBackend = RemoteBackend;

    async fn backend(fake: FakeBackend) -> TestBackend {
        let (worker_end, helper_end) = tokio::io::duplex(1024 * 1024);
        let (hr, hw) = tokio::io::split(helper_end);
        serve_backend(fake, hr, hw);
        let (wr, ww) = tokio::io::split(worker_end);
        RemoteBackend::connect_streams(wr, ww).await.unwrap()
    }

    include!("tests/engine_suite.rs");
}

mod helper_protocol {
    use std::sync::Arc;

    use portos_jsonrpc::{BoxFuture, Handler, Peer, RpcError};
    use serde_json::{Value, json};

    use crate::backend::{BackendErrorKind, Button, Input, Rect, ValidatedAction, WindowRef};
    use crate::remote::helper_limits;
    use crate::*;

    fn pipe() -> ((impl tokio::io::AsyncRead, impl tokio::io::AsyncWrite), (impl tokio::io::AsyncRead, impl tokio::io::AsyncWrite)) {
        let (a, b) = tokio::io::duplex(1024 * 1024);
        (tokio::io::split(a), tokio::io::split(b))
    }

    #[tokio::test]
    async fn types_round_trip_through_json() {
        let window = WindowRef { window_id: "w".into(), app_id: "a".into(), title: "t".into(), epoch: 7 };
        for input in [
            Input::Click { x: 1, y: 2, button: Button::Right, count: 2 },
            Input::ElementAction { element_id: "e".into(), action: "press".into() },
            Input::TypeText("hi".into()),
            Input::PressKeys(vec!["ctrl".into(), "a".into()]),
        ] {
            let action = ValidatedAction { window: window.clone(), input };
            let v = serde_json::to_value(&action).unwrap();
            assert_eq!(serde_json::from_value::<ValidatedAction>(v).unwrap(), action);
        }
        let v = serde_json::to_value(Input::Click { x: 1, y: 2, button: Button::Left, count: 1 }).unwrap();
        assert_eq!(v, json!({"type": "click", "args": {"x": 1, "y": 2, "button": "left", "count": 1}}));
        let v = serde_json::to_value(Input::TypeText("hi".into())).unwrap();
        assert_eq!(v, json!({"type": "type-text", "args": "hi"}));
        assert!(Rect { x: 0, y: 0, width: 2, height: 2 }.contains(1, 1));
    }

    #[tokio::test]
    async fn backend_errors_keep_their_kind() {
        let ((hr, hw), (wr, ww)) = pipe();
        serve_backend(FakeBackend::default(), hr, hw);
        let remote = RemoteBackend::connect_streams(wr, ww).await.unwrap();
        assert_eq!(remote.capabilities().kind, "fake");
        let err = remote.windows("no-such-app").await.unwrap_err();
        assert_eq!(err.kind, BackendErrorKind::NotFound, "{err:?}");
        let png = remote.observe("win-1").await.unwrap().png;
        assert!(png.starts_with(&[0x89, b'P', b'N', b'G']), "image bytes survive base64");
    }

    /// A helper that hangs up on every request after the handshake.
    struct HangUp;
    impl Handler for HangUp {
        fn request(&self, peer: Peer, method: String, _params: Value) -> BoxFuture<Result<Value, RpcError>> {
            Box::pin(async move {
                if method == "backend/hello" {
                    return Ok(json!({"protocolVersion": 1, "capabilities": FakeBackend::default().capabilities()}));
                }
                peer.close().await;
                std::future::pending().await
            })
        }
    }

    #[tokio::test]
    async fn a_lost_helper_is_outcome_unknown_for_input() {
        let ((hr, hw), (wr, ww)) = pipe();
        Peer::spawn(hr, hw, "helper", Arc::new(HangUp), helper_limits());
        let remote = RemoteBackend::connect_streams(wr, ww).await.unwrap();
        let window = WindowRef { window_id: "w".into(), app_id: "a".into(), title: "t".into(), epoch: 1 };
        let err = remote.act(ValidatedAction { window, input: Input::TypeText("x".into()) }).await.unwrap_err();
        // Failed maps to OUTCOME_UNKNOWN in the engine: the input may have been applied.
        assert_eq!(err.kind, BackendErrorKind::Failed, "{err:?}");
    }

    /// A helper from a different protocol generation.
    struct Future2;
    impl Handler for Future2 {
        fn request(&self, _peer: Peer, _method: String, _params: Value) -> BoxFuture<Result<Value, RpcError>> {
            Box::pin(async { Ok(json!({"protocolVersion": 2, "capabilities": {}})) })
        }
    }

    #[tokio::test]
    async fn a_helper_protocol_mismatch_is_refused() {
        let ((hr, hw), (wr, ww)) = pipe();
        Peer::spawn(hr, hw, "helper", Arc::new(Future2), helper_limits());
        let err = RemoteBackend::connect_streams(wr, ww).await.err().unwrap();
        assert_eq!(err.kind, BackendErrorKind::Unsupported);
        assert!(err.message.contains("protocol"), "{}", err.message);
    }
}
