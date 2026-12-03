//! Mock light plugin worker for process and end-to-end tests. Never shipped.

#[tokio::main(flavor = "current_thread")]
async fn main() {
    portos_plugin_sdk::run_stdio(portos_testkit::MockLight::default(), "0.1.0").await;
}
