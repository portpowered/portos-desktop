//! The computer-use broker endpoint (architecture plan §10, computer-use
//! contract §1): the user-session broker ([`portos_computer_use::broker`])
//! served on the daemon's IPC.
//!
//! Each accepted connection is identified by an [`Identify`] function from
//! what the transport reports ([`PeerInfo`]); a connection it cannot
//! identify is closed before a byte is read. The broker never trusts what
//! the peer says about itself.
//!
//! Not yet: the production identify function. It needs the OS user and
//! login session of the peer — the named-pipe client token on Windows, the
//! audit session on macOS, the logind session on Linux — and arrives with
//! the installed service (M4). Until then the daemon does not start this
//! endpoint; a foreground daemon in the user's own session runs the backend
//! in-process (architecture plan, "Computer use in CLI modes").

use std::io;
use std::sync::Arc;

use portos_computer_use::broker::{Broker, PeerIdentity};
use portos_config::Home;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::ipc::{self, OnConnection, PeerInfo};

/// Maps what the transport knows about a peer to its broker identity.
pub type Identify = Arc<dyn Fn(&PeerInfo) -> Option<PeerIdentity> + Send + Sync>;

/// Serves `broker` on the home's broker endpoint until `stop` is cancelled.
pub fn serve_broker(home: &Home, broker: Broker, identify: Identify, stop: CancellationToken) -> io::Result<JoinHandle<()>> {
    let conn_stop = stop.clone();
    let on_connection: OnConnection = Arc::new(move |stream, info| {
        let Some(identity) = identify(&info) else {
            tracing::warn!(?info, "broker: refused a peer that could not be identified");
            return;
        };
        let broker = broker.clone();
        let stop = conn_stop.clone();
        tokio::spawn(async move {
            tokio::select! {
                r = broker.serve_connection(stream, identity.clone()) => {
                    if let Err(e) = r {
                        tracing::info!(role = ?identity.role, session = %identity.session, error = %e, "broker: connection refused");
                    }
                }
                () = stop.cancelled() => {}
            }
        });
    });
    ipc::listen(&ipc::broker_endpoint(home), on_connection, stop)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::collections::VecDeque;
    use std::sync::Mutex;

    use portos_computer_use::broker::{Role, attach_worker, register_helper};
    use portos_computer_use::fake::FIXTURE_APP;
    use portos_computer_use::{Engine, FakeBackend, RemoteBackend, Settings, serve_backend};
    use portos_jsonrpc::error_codes;
    use portos_testkit::TestHome;
    use serde_json::json;

    use super::*;

    /// Identifies connections in accept order and records what the
    /// transport reported, standing in for the OS checks (M4).
    #[derive(Clone, Default)]
    struct Script {
        next: Arc<Mutex<VecDeque<Option<PeerIdentity>>>>,
        seen: Arc<Mutex<Vec<PeerInfo>>>,
    }

    impl Script {
        fn new(identities: Vec<Option<PeerIdentity>>) -> Self {
            Self { next: Arc::new(Mutex::new(identities.into())), seen: Arc::default() }
        }

        fn identify(&self) -> Identify {
            let s = self.clone();
            Arc::new(move |info| {
                s.seen.lock().unwrap().push(info.clone());
                s.next.lock().unwrap().pop_front().flatten()
            })
        }
    }

    fn who(role: Role, session: &str) -> PeerIdentity {
        PeerIdentity { role, user: "alice".into(), session: session.into() }
    }

    async fn dial(th: &TestHome) -> ipc::BoxStream {
        ipc::dial(&ipc::broker_endpoint(&th.home)).await.unwrap().expect("broker endpoint is listening")
    }

    #[tokio::test]
    async fn a_fake_backed_round_trip_through_the_daemon_broker_endpoint() {
        let th = TestHome::new();
        let broker = Broker::new();
        let script = Script::new(vec![Some(who(Role::Helper, "s1")), Some(who(Role::Worker, "service"))]);
        let stop = CancellationToken::new();
        let server = serve_broker(&th.home, broker.clone(), script.identify(), stop.clone()).unwrap();

        let fake = FakeBackend::default();
        let (_, link) = register_helper(dial(&th).await, "s1").await.unwrap();
        let (r, w) = tokio::io::split(link);
        serve_backend(fake.clone(), r, w);

        let (_, link) = attach_worker(dial(&th).await, "s1").await.unwrap();
        let (r, w) = tokio::io::split(link);
        let remote = RemoteBackend::connect_streams(r, w).await.unwrap();
        let e = Engine::new(remote.clone(), Settings::from_config(&json!({"backend": "fake", "allowed_apps": [FIXTURE_APP]})));
        let sid = e.computer_use("start-session", &json!({})).await.unwrap()["sessionId"].clone();
        let target = json!({"appId": FIXTURE_APP, "windowId": "win-1"});
        let o = e.computer_use("observe", &json!({"sessionId": sid, "target": target})).await.unwrap();
        let click = json!({"sessionId": sid, "observationId": o["observationId"], "target": target, "position": {"x": 20, "y": 20}});
        assert_eq!(e.computer_use("click", &click).await.unwrap()["status"], "executed");
        assert_eq!(fake.with_state(|s| s.counter), 1, "the click went daemon IPC -> broker -> helper backend");

        let seen = script.seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 2);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let uid = std::fs::metadata(th.home.root()).unwrap().uid();
            assert!(seen.iter().all(|i| i.uid == Some(uid) && i.pid == Some(std::process::id())), "{seen:?}");
        }

        remote.close().await;
        stop.cancel();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn an_unidentified_peer_is_closed_unread() {
        let th = TestHome::new();
        let broker = Broker::new();
        let stop = CancellationToken::new();
        let server = serve_broker(&th.home, broker.clone(), Script::new(vec![None]).identify(), stop.clone()).unwrap();
        let err = register_helper(dial(&th).await, "s1").await.err().unwrap();
        assert_eq!(err.code, error_codes::UNAVAILABLE, "{err:?}");
        assert_eq!(broker.sessions(), []);
        stop.cancel();
        server.await.unwrap();
    }

    #[test]
    fn the_broker_has_its_own_endpoint() {
        let th = TestHome::new();
        assert_ne!(ipc::broker_endpoint(&th.home), ipc::endpoint(&th.home));
    }
}
