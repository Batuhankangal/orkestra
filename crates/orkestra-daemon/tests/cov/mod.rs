//! Adım 5a: registry rule (c) calls of the new commands, one file per feature. Each `run`
//! invokes every command of its registry file at least once successfully on the coverage
//! core (`registry_coverage` in daemon.rs). The deeper tests live in `tests/karar_*.rs`.

pub mod advisor;
pub mod agent_tools;
pub mod browser;
pub mod debate;
pub mod guard;
pub mod hands;
pub mod kontrol;
pub mod local;
pub mod media;
pub mod ozellik;
pub mod review;
pub mod room;
pub mod schedule;
pub mod update;
pub mod web;

use orkestra_daemon::Running;
use std::path::Path;

pub async fn run_all(r: &Running, home: &Path) {
    room::run(r, home).await;
    debate::run(r, home).await;
    review::run(r, home).await;
    advisor::run(r, home).await;
    guard::run(r, home).await;
    ozellik::run(r, home).await;
    local::run(r, home).await;
    kontrol::run(r, home).await;
    hands::run(r, home).await;
    browser::run(r, home).await;
    agent_tools::run(r, home).await;
    schedule::run(r, home).await;
    web::run(r, home).await;
    media::run(r, home).await;
    update::run(r, home).await;
}
