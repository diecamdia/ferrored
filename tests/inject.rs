//! Repetición del nodo `inject`: intervalo y programación tipo cron.
//!
//! El cron sigue el reloj del sistema, así que estos tests van en tiempo real
//! con una programación por segundos.

mod common;

use std::time::Duration;

use common::{deploy, next};
use ferrored::variant;
use serde_json::json;
use tokio::time::{Instant, timeout};

#[tokio::test]
async fn cron_fires_on_schedule() {
    let (rt, mut rx) = deploy(json!([
        {"id": "in", "type": "inject", "crontab": "* * * * * *", "repeat": "",
         "props": [{"p": "payload"}], "payload": "tic", "payloadType": "str", "wires": [["out"]]},
        {"id": "out", "type": "sink", "wires": []}
    ]));

    let first = timeout(Duration::from_secs(3), next(&mut rx)).await.expect("no hubo disparo");
    assert_eq!(first.1.get("payload"), Some(&variant!("tic")));
    let started = Instant::now();
    timeout(Duration::from_secs(3), next(&mut rx)).await.expect("no hubo segundo disparo");
    let gap = started.elapsed();
    assert!(gap > Duration::from_millis(700) && gap < Duration::from_millis(1500), "{gap:?}");
    rt.shutdown().await;
}

#[tokio::test]
async fn once_goes_before_the_cron() {
    let (rt, mut rx) = deploy(json!([
        {"id": "in", "type": "inject", "crontab": "*/2 * * * * *", "once": true, "onceDelay": 0.05,
         "props": [{"p": "payload"}], "payload": "", "payloadType": "date", "wires": [["out"]]},
        {"id": "out", "type": "sink", "wires": []}
    ]));
    let started = Instant::now();
    timeout(Duration::from_secs(1), next(&mut rx)).await.expect("no hubo disparo inicial");
    assert!(started.elapsed() < Duration::from_millis(500));
    timeout(Duration::from_secs(3), next(&mut rx)).await.expect("no hubo disparo del cron");
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn the_interval_wins_over_the_crontab() {
    let (rt, mut rx) = deploy(json!([
        {"id": "in", "type": "inject", "repeat": "5", "crontab": "0 0 1 1 *",
         "props": [{"p": "payload"}], "payload": "x", "payloadType": "str", "wires": [["out"]]},
        {"id": "out", "type": "sink", "wires": []}
    ]));
    let started = Instant::now();
    next(&mut rx).await;
    assert_eq!(started.elapsed(), Duration::from_secs(5));
    rt.shutdown().await;
}
