use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Duration;

use laravel::http::Method;
use laravel::http::client;
use laravel::testing::prelude::*;
use serde::Deserialize;
use serde_json::Value;

use super::{cloud_answer, fixture};
use crate::DomainOptions;
use crate::cloud::{Action, Client};

fn bare() -> Application {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .create()
}

#[laravel::test(app = bare)]
async fn the_create_request_matches_the_specification(_app: Application) {
    let http = client::fake().with(
        "*",
        json!({ "data": { "id": "domain-1", "attributes": { "name": "portal.example.com" } } }),
    );

    let outcome = Client::new("secret")
        .create("env-1", "portal.example.com", DomainOptions::default(), "claim-1")
        .await;

    assert_eq!(outcome.domain().map(|domain| domain.id.as_str()), Some("domain-1"));
    http.assert_sent(|request| {
        request.method() == Method::POST
            && request.url() == "https://cloud.laravel.com/api/environments/env-1/domains"
            && request.has_header("idempotency-key", "claim-1")
            && request.has_header("authorization", "Bearer secret")
            && request.data()
                == json!({
                    "name": "portal.example.com",
                    "www_redirect": null,
                    "wildcard_enabled": false,
                    "allow_downtime": true,
                    "cloudflare_strategy": "none",
                    "verification_method": "real_time",
                })
    });
}

#[laravel::test(app = bare)]
async fn each_option_changes_the_create_request(_app: Application) {
    #[derive(Deserialize)]
    struct File {
        requests: Vec<Case>,
    }
    #[derive(Deserialize)]
    struct Case {
        options: DomainOptions,
        body: Value,
    }
    let Some(file) = fixture::<File>("options.json") else {
        return;
    };

    assert!(!file.requests.is_empty());
    for case in file.requests {
        let http = client::fake();

        Client::new("secret")
            .create("env-1", "portal.example.com", case.options, "claim-1")
            .await;

        assert_eq!(http.sent()[0].data(), case.body, "{:?}", case.options);
    }
}

#[laravel::test(app = bare)]
async fn ids_cannot_change_the_path(_app: Application) {
    let http = client::fake();

    Client::new("secret").delete("../environments/env-1?x").await;

    http.assert_sent(|request| request.url() == "https://cloud.laravel.com/api/domains/..%2Fenvironments%2Fenv-1%3Fx");
}

#[laravel::test(app = bare)]
async fn an_unreadable_response_is_tried_again(_app: Application) {
    for body in [
        "<html></html>",
        "",
        r#"{"message":"ok"}"#,
        r#"{"data":[{"attributes":{}}]}"#,
        "[]",
    ] {
        let _http = client::fake().with("*", body);
        let api = Client::new("secret");

        assert_eq!(api.list("env-1").await.action, Action::Retry, "{body}");
        assert_eq!(
            api.create("env-1", "portal.example.com", DomainOptions::default(), "key")
                .await
                .action,
            Action::Retry,
            "{body}"
        );
    }
}

#[laravel::test(app = bare)]
async fn responses_become_actions(_app: Application) {
    if super::fixture::<Value>("cloud/error-hostname.json").is_none() {
        return;
    }
    let http = client::fake().with(
        "*",
        client::sequence()
            .push(cloud_answer("error-hostname"))
            .push(cloud_answer("error-key-unavailable"))
            .push(client::failed_connection())
            .push(client::response().status(302).header("location", "https://example.com"))
            .push(client::response().status(429).header("retry-after", "900"))
            .push(
                client::response()
                    .status(503)
                    .header("retry-after", "99999999999999999999"),
            ),
    );
    let api = Client::new("secret");

    for (action, retry_after) in [
        (Action::RetryLimited, None),
        (Action::Find, None),
        (Action::Retry, None),
        (Action::Operator, None),
        (Action::Retry, Some(Duration::from_mins(15))),
        (Action::Retry, None),
    ] {
        let outcome = api
            .create("env-1", "portal.example.com", DomainOptions::default(), "key")
            .await;

        assert_eq!((outcome.action, outcome.retry_after), (action, retry_after));
    }
    http.assert_sent_count(6);
}

#[laravel::test(app = bare)]
async fn retry_after_may_be_a_date(app: Application) {
    app.travel_to("2026-01-01T00:00:00Z".parse::<laravel::time::Timestamp>().unwrap());
    let _http = client::fake().with(
        "*",
        client::response()
            .status(503)
            .header("retry-after", "Thu, 01 Jan 2026 00:10:00 GMT"),
    );

    let outcome = Client::new("secret").get("domain-1").await;

    assert_eq!(outcome.retry_after, Some(Duration::from_mins(10)));
}

#[laravel::test(app = bare)]
async fn a_list_can_end_on_page_100(_app: Application) {
    let http = client::fake()
        .with("*page=100", json!({ "data": [] }))
        .with("*", json!({ "data": [], "links": { "next": "more" } }));

    assert_eq!(Client::new("secret").list("env-1").await.action, Action::Ok);
    http.assert_sent_count(100);
}

/// Fakes never follow a redirect, so this sends a real request to a local server.
#[laravel::test(app = bare)]
async fn redirects_are_not_followed(_app: Application) -> laravel::Result<()> {
    let server = TcpListener::bind("127.0.0.1:0")?;
    let url = format!("http://{}", server.local_addr()?);
    let location = format!("{url}/elsewhere");
    std::thread::spawn(move || {
        for connection in server.incoming() {
            let mut connection = connection.expect("a connection");
            let mut request = [0; 1024];
            let length = connection.read(&mut request).expect("a request");
            let response = if request[..length].starts_with(b"GET / ") {
                format!("HTTP/1.1 302 Found\r\nlocation: {location}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
            } else {
                "HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_owned()
            };
            connection.write_all(response.as_bytes()).expect("an open connection");
        }
    });

    let response = Client::new("secret").http.get(format!("{url}/")).await?;

    assert_eq!(response.status(), 302);

    Ok(())
}
