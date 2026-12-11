use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use temporalio_sdk::testing::{LocalWorkflowEnvironmentOptions, WorkflowEnvironment};

#[tokio::test(flavor = "multi_thread")]
async fn ctrl_c_stops_the_worker() {
    let port = free_port();
    let mut options = LocalWorkflowEnvironmentOptions::default();
    options.port = Some(port);
    let env = WorkflowEnvironment::start_local(options).await.unwrap();
    let artifacts = std::env::temp_dir().join(format!("factory-worker-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&artifacts);

    let mut worker = Worker(
        Command::new(env!("CARGO_BIN_EXE_ai-software-factory"))
            .arg("factory:worker")
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .env("TEMPORAL_ADDRESS", format!("http://127.0.0.1:{port}"))
            .env("TEMPORAL_TASK_QUEUE", format!("worker-test-{}", std::process::id()))
            .env("FACTORY_TRACKER", "simulation")
            .env("FACTORY_REPOSITORY_PATH", "")
            .env("FACTORY_PULL_REQUESTS", "false")
            .env("FACTORY_AGENTS", "simulation")
            .env("FACTORY_GATES", "simulation")
            .env("FACTORY_ARTIFACTS_PATH", &artifacts)
            .env("OTEL_EXPORTER_OTLP_ENDPOINT", "")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );

    let stdout = BufReader::new(worker.0.stdout.take().unwrap());
    let connected = tokio::task::spawn_blocking(move || {
        stdout
            .lines()
            .map_while(Result::ok)
            .any(|line| line.contains("Ctrl+C encerra o worker"))
    });
    assert!(
        tokio::time::timeout(Duration::from_secs(60), connected)
            .await
            .expect("o worker não conectou em 60 s")
            .unwrap(),
        "o worker terminou antes de conectar"
    );

    let interrupted = Command::new("kill")
        .args(["-INT", &worker.0.id().to_string()])
        .status()
        .unwrap();
    assert!(interrupted.success());

    let started = Instant::now();
    let status = loop {
        if let Some(status) = worker.0.try_wait().unwrap() {
            break status;
        }
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "o worker não saiu 30 s depois do Ctrl+C"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    };

    assert!(status.success(), "{status}");
    let _ = std::fs::remove_dir_all(&artifacts);
    env.shutdown().await.unwrap();
}

/// Kills the worker if the test fails before it exits.
struct Worker(Child);

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}
