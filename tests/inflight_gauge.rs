//! Tests for the `moniof_http_inflight_requests` gauge.
//!
//! The Prometheus registry is process-global, so this lives in its own test binary.
//! Both tests measure a *delta* rather than an absolute value, and the failing one
//! is `#[ignore]`d — so under plain `cargo test` and under `cargo test -- --ignored`
//! exactly one of them runs, and they never observe each other's requests.

use actix_web::body::to_bytes;
use actix_web::{test, web, App, Error, HttpResponse};
use moniof::MoniOF;

/// Scrape `/metrics` and read a single gauge value.
async fn gauge(name: &str) -> f64 {
    let resp = moniof::prom::metrics_handler().await;
    let body = to_bytes(resp.into_body()).await.expect("metrics body");
    let text = String::from_utf8(body.to_vec()).expect("utf8 metrics");

    text.lines()
        .find(|l| !l.starts_with('#') && l.split_whitespace().next() == Some(name))
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| panic!("gauge `{name}` not found in:\n{text}"))
}

const INFLIGHT: &str = "moniof_http_inflight_requests";

#[actix_web::test]
async fn inflight_returns_to_baseline_after_a_successful_request() {
    let app = test::init_service(
        App::new()
            .wrap(MoniOF::new())
            .route("/ok", web::get().to(|| async { HttpResponse::Ok().finish() })),
    )
    .await;

    let before = gauge(INFLIGHT).await;
    let res = test::call_service(&app, test::TestRequest::get().uri("/ok").to_request()).await;
    assert!(res.status().is_success());
    let after = gauge(INFLIGHT).await;

    assert_eq!(after, before, "a completed request must decrement the gauge");
}

/// BUG: the inflight gauge leaks on the error path.
///
/// `services/http.rs:82` calls `prom::inc_inflight()`, but `dec_inflight()` sits at
/// line 99 — *after* the `?` on line 96. When the inner service returns `Err`, the
/// `?` propagates immediately and the decrement never runs. `observe_request` is
/// skipped too, so failing requests vanish from `moniof_http_requests_total`.
///
/// In production the gauge ratchets upward forever, one tick per failed request,
/// and any alert or autoscaler keyed on it silently rots.
///
/// Fix: hold the counter in a guard whose `Drop` decrements, so it fires on both
/// the success and the error path.
#[actix_web::test]
#[ignore = "known bug: dec_inflight() is skipped when the handler returns Err"]
async fn inflight_returns_to_baseline_after_a_failed_request() {
    let app = test::init_service(App::new().wrap(MoniOF::new()).route(
        "/boom",
        web::get().to(|| async {
            Err::<HttpResponse, Error>(actix_web::error::ErrorInternalServerError("boom"))
        }),
    ))
    .await;

    let before = gauge(INFLIGHT).await;
    let res = test::try_call_service(&app, test::TestRequest::get().uri("/boom").to_request()).await;
    assert!(res.is_err(), "handler must propagate an Err through the middleware");
    let after = gauge(INFLIGHT).await;

    assert_eq!(after, before, "a failed request must still decrement the gauge");
}
